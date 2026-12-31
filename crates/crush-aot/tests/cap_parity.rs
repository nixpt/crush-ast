//! #473: AOT refuses an undeclared capability the way CVM1 does.
//!
//! The arm table below covers every `cap_call` arm of both backends; the test
//! reads the two code generators and fails when an arm has no entry.

use std::collections::BTreeSet;
use std::process::Command;
use std::sync::Arc;

use crush_aot::{AotCompiler, codegen, codegen_c};
use crush_vm::fastvm::{FastVM, FastYield, Hal};
use crush_vm::{Quotas, VmError};

#[derive(Debug)]
struct NoHal;
impl Hal for NoHal {}

fn on_fastvm(program: &casm::Program) -> String {
    let lowered = crush_vm::fastvm::lower_program(program).expect("lower");
    let print = Arc::new(crush_vm::io_print::PrintCap::new());
    let caps: Vec<Arc<dyn crush_vm::fastvm::Capability>> = vec![print.clone()];
    match FastVM::new(lowered, caps, Arc::new(NoHal)).run(1_000_000) {
        FastYield::Finished(_) => print.output(),
        other => panic!("FastVM: {other:?}"),
    }
}

/// `(capability, argc)`.
const ARMS: &[(&str, usize)] = &[
    ("append", 2),
    ("push", 2),
    ("arr.push", 2),
    ("array.push", 2),
    ("pop", 1),
    ("arr_get", 2),
    ("has_key", 2),
    ("map_get", 3),
    ("arr_set", 3),
    ("make_range", 1),
    ("io.read", 0),
    ("io.read_line", 0),
    ("conv.chr", 1),
    ("str.chr", 1),
    ("conv.ord", 1),
    ("str.ord", 1),
    ("str.byte_len", 1),
    ("io.print", 1),
    ("print", 1),
    ("io.eprint", 1),
    ("io.write", 1),
    ("io.flush", 0),
    ("py.print", 1),
    ("py.print_sep_end", 3),
    ("math.truediv", 2),
    ("js.div", 2),
    ("js.add", 2),
    ("js.truthy", 1),
    ("js.loose_eq", 2),
    ("js.strict_eq", 2),
    ("js.format", 1),
    ("js.length", 1),
    ("rust.debug", 2),
    ("conv.text", 2),
    ("seq.slice", 4),
    ("math.power", 2),
    ("math.floordiv", 2),
    ("math.floormod", 2),
    // Shared method kernels (`method_support::NAMES`).
    ("str.to_lower", 1),
    ("str.to_upper", 1),
    ("str.trim", 1),
    ("str.replace", 3),
    ("str.contains", 2),
    ("str.starts_with", 2),
    ("str.ends_with", 2),
    ("rust.str.starts_with", 2),
    ("rust.str.ends_with", 2),
    ("rust.num", 3),
    ("math.abs", 1),
    ("math.sqrt", 1),
    ("math.floor", 1),
    ("math.ceil", 1),
    ("math.round", 1),
    ("math.pow", 2),
];

/// The string literals of each `"a" | "b" [if ..] =>` arm in `source`'s
/// `match cap_name` block.
fn arms_in(source: &str) -> BTreeSet<String> {
    let block = source
        .split_once("match cap_name {")
        .and_then(|(_, rest)| rest.split_once("_ => unsupported"))
        .expect("cap_call match block")
        .0;
    let mut names = BTreeSet::new();
    for line in block.lines() {
        let Some((pattern, _)) = line.trim().split_once("=>") else {
            continue;
        };
        let pattern = pattern.split(" if ").next().unwrap();
        let literals: Option<Vec<&str>> = pattern
            .split('|')
            .map(|p| p.trim().strip_prefix('"')?.strip_suffix('"'))
            .collect();
        let is_name = |n: &&str| {
            n.chars()
                .all(|c| c.is_ascii_lowercase() || c == '_' || c == '.')
        };
        if let Some(literals) = literals.filter(|l| l.iter().all(is_name)) {
            names.extend(literals.into_iter().map(String::from));
        }
    }
    names
}

fn quoted_names(source: &str) -> BTreeSet<String> {
    let block = source
        .split_once("const NAMES: &[&str] = &[")
        .and_then(|(_, rest)| rest.split_once("];"))
        .expect("method_support::NAMES")
        .0;
    block
        .split('"')
        .skip(1)
        .step_by(2)
        .map(String::from)
        .collect()
}

#[test]
fn every_arm_has_an_entry() {
    let table: BTreeSet<String> = ARMS.iter().map(|(n, _)| n.to_string()).collect();
    let mut arms = arms_in(include_str!("../src/codegen.rs"));
    arms.extend(arms_in(include_str!("../src/codegen_c.rs")));
    arms.extend(quoted_names(include_str!("../src/method_support.rs")));
    assert_eq!(arms, table);
}

/// `main` pushes `argc` integers, calls `cap` and returns the result.
fn call(cap: &str, argc: usize, declared: bool) -> casm::Program {
    let instr = |op: &str, args: serde_json::Value| casm::Instruction {
        op: op.into(),
        args,
        lang: None,
        meta: None,
    };
    let mut body: Vec<_> = (0..argc)
        .map(|_| instr("push_int", serde_json::json!({"value": 1})))
        .collect();
    body.push(instr(
        "cap_call",
        serde_json::json!({"name": cap, "argc": argc}),
    ));
    body.push(instr("ret", serde_json::json!({})));
    let mut program = casm::Program::default();
    program.functions.insert(
        "main".into(),
        casm::Function {
            params: vec![],
            locals: vec![],
            type_hints: Default::default(),
            body,
        },
    );
    if declared {
        program.manifest.permissions = vec![cap.to_string()];
    }
    program
}

/// CVM1 bytecode holding exactly the CASM manifest's permissions (`casm_to_vm`
/// on its own also grants every capability the code calls).
fn vm_program(program: &casm::Program) -> crush_vm::Program {
    let mut vm = crush_lang_sdk::compile::casm_to_vm(program).expect("assemble");
    vm.manifest.permissions = program.manifest.permissions.clone();
    vm
}

#[test]
fn undeclared_is_refused_on_both_backends_and_the_scheduler() {
    for &(cap, argc) in ARMS {
        let program = call(cap, argc, false);
        let want =
            format!("cap_call '{cap}' (fn main, instruction {argc}): capability not declared");
        for (backend, result) in [
            ("Rust", codegen::gen_rust_source(&program)),
            ("C", codegen_c::gen_c_source(&program)),
        ] {
            let err = result
                .expect_err(&format!("{backend} compiled undeclared {cap}"))
                .to_string();
            assert!(err.contains(&want), "{backend} {cap}: {err}");
        }
        match crush_vm::run(&vm_program(&program), &Quotas::default()) {
            Err(VmError::CapNotDeclared(name)) => assert_eq!(name, cap),
            other => panic!("scheduler, undeclared {cap}: {other:?}"),
        }
    }
}

#[test]
fn declared_passes_the_manifest_check() {
    for &(cap, argc) in ARMS {
        let program = call(cap, argc, true);
        for result in [
            codegen::gen_rust_source(&program),
            codegen_c::gen_c_source(&program),
        ] {
            // A backend may still lack the capability (C has no rust.debug).
            if let Err(e) = result {
                assert!(!e.to_string().contains("not declared"), "{cap}: {e}");
            }
        }
    }
}

/// Builtins the frontend lowers to `cap_call` itself are in the manifest.
#[test]
fn compiled_builtins_are_declared() {
    let source = r#"fn main() {
        let xs = [1, 2, 3];
        arr_set(xs, 0, 9);
        let m = {"a": 1};
        io.print(arr_get(xs, 0), has_key(m, "a"), map_get(m, "a", 0), make_range(2));
    }"#;
    let program = crush_frontend::compile_crush_source(source).expect("compile");
    assert_eq!(program.undeclared_cap_calls(), Vec::<String>::new());
    codegen::gen_rust_source(&program).expect("Rust");
    codegen_c::gen_c_source(&program).expect("C");
}

const SAMPLE: &str = r#"fn main() {
    io.print(str.ord("a"));
    io.print(conv.ord(conv.chr(233)));
    io.print("done");
}"#;

/// The runner's stdout without its trailing result line.
fn run_native(so: &std::path::Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_crush-aot-runner"))
        .arg(so)
        .output()
        .expect("spawn runner");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    let body = text.trim_end_matches('\n');
    match body.rfind('\n') {
        Some(i) => format!("{}\n", &body[..i]),
        None => String::new(),
    }
}

#[test]
fn declared_sample_prints_the_same_on_the_vms_and_aot() {
    const WANT: &str = "97\n233\ndone\n";
    let program = crush_frontend::compile_crush_source(SAMPLE).expect("compile");
    let vm = vm_program(&program);
    let quotas = Quotas::default();
    assert_eq!(crush_vm::run(&vm, &quotas).expect("scheduler").output, WANT);
    // FastVM's capabilities come from the host, and `crush-vm` has one only for
    // `io.print`, so `str.ord` and `conv.*` have no FastVM run to compare with.
    let print = crush_frontend::compile_crush_source(r#"fn main() { io.print("done"); }"#)
        .expect("compile");
    assert_eq!(on_fastvm(&print), "done\n");

    let aot = AotCompiler::new();
    let so = aot.compile_casm(&program, "cap_parity_r").expect("Rust");
    assert_eq!(run_native(&so), WANT);
    if Command::new("cc").arg("--version").output().is_err() {
        eprintln!("skipping the AOT C half of cap_parity: no `cc` found");
        return;
    }
    let so = aot.compile_c(&program, "cap_parity_c", "cc").expect("C");
    assert_eq!(run_native(&so), WANT);
}
