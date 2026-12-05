//! CRUSH-zorro-26: the AOT backends meet the VM's array-index and comparison
//! contracts — exact or loud, never silently wrong.
//!
//! - Every array-index read/write that the VM rejects (out-of-range, non-Int
//!   index, non-array receiver) must be loud on AOT Rust and AOT C **with the
//!   VM's own error text** (module the backend's `crush(aot):` prefix).
//! - Negative indices still wrap (`-1` is the last element), matching the VM.
//! - The comparison operators agree across the VM, AOT Rust and AOT C for an
//!   int/float/str/bool/null matrix.
//!
//! The JS corpus harness (`js_parity.rs`) pins the corpus-level consequence:
//! `misc_undefined` is loud there now, not silently wrong.

use crush_aot::AotCompiler;
use crush_lang_js::{JsFrontend, JsLowering};
use std::process::Command;

/// Compile JS source → CASM (the swc lowering, like the corpus harness).
fn compile_js(source: &str) -> casm::Program {
    let frontend = JsFrontend::with_lowering("js", JsLowering::Swc);
    let (_, cast) = crush_walker_core::frontend_pipeline(&frontend, source)
        .map_err(|e| format!("walker: {e:#}"))
        .expect("walker");
    crush_frontend::compiler::Compiler::new()
        .compile(cast)
        .map_err(|e| format!("CAST→CASM: {e:#}"))
        .expect("compile")
}

/// The VM verdict: Ok(stdout) or Err(first error line).
fn vm_run(casm: &casm::Program) -> Result<String, String> {
    let vm = crush_lang_sdk::compile::casm_to_vm(casm).map_err(|e| format!("casm_to_vm: {e:#}"))?;
    let quotas = crush_vm::Quotas { max_steps: 10_000_000, ..Default::default() };
    let caps = crush_lang_sdk::HostCapsBuilder::new().stdlib(true).build();
    match crush_vm::run_with_caps(&vm, &quotas, Some(&caps)) {
        Ok(r) => Ok(r.output),
        Err(e) => Err(format!("{e:#}").lines().next().unwrap_or("").to_string()),
    }
}

/// AOT verdict: Ok(stdout minus the runner's trailing result line) or
/// Err(first stderr line).
fn aot_run(backend: &str, casm: &casm::Program, name: &str) -> Result<String, String> {
    let aot = AotCompiler::new();
    let so = if backend == "rust" {
        aot.compile_casm(casm, &format!("z26c_{name}_rust"))
    } else {
        aot.compile_c(casm, &format!("z26c_{name}_c"), "gcc")
    }
    .map_err(|e| format!("aot({backend}): {e:#}"))?;
    let out = Command::new(env!("CARGO_BIN_EXE_crush-aot-runner"))
        .arg(&so)
        .output()
        .expect("spawn runner");
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(err.trim().lines().next().unwrap_or("").to_string());
    }
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let body = text.trim_end_matches('\n');
    Ok(match body.rfind('\n') {
        Some(i) => format!("{}\n", &body[..i]),
        None => String::new(),
    })
}

/// `(probe name, source)`. Each is loud on the VM; the assertion is that both
/// AOT backends are loud too, **with the VM's error text** in their message.
const LOUD_CASES: &[(&str, &str)] = &[
    ("oob_read", "console.log([1][5]);\n"),
    ("neg_wrap_ok_is_not_a_case", "console.log([1][-1]);\n"),
    ("oob_read_str", "console.log(('ab')[5]);\n"),
    ("non_int_index", "console.log([1]['x']);\n"),
    ("oob_set", "let a = [1];\na[5] = 2;\nconsole.log(len(a));\n"),
    ("int_recv", "let x = 5\nconsole.log(x[0]);\n"),
    ("null_recv", "let x = null\nconsole.log(x[0]);\n"),
];

#[test]
fn aot_index_errors_match_the_vm() {
    for (name, source) in LOUD_CASES {
        let casm = compile_js(source);
        let vm = vm_run(&casm);
        for backend in ["rust", "c"] {
            let aot = aot_run(backend, &casm, name);
            match (&vm, &aot) {
                // Both loud: the AOT message must contain the VM's message
                // (the backends prefix theirs with `crush(aot):`/`crush(aotc):`).
                (Err(vm_msg), Err(aot_msg)) => {
                    let aot_body = aot_msg
                        .split_once(": ")
                        .map(|(_, rest)| rest.to_string())
                        .unwrap_or_else(|| aot_msg.clone());
                    assert!(
                        aot_body.contains(vm_msg.as_str()) || vm_msg.contains(&aot_body),
                        "{backend}/{name}: AOT error text diverges from the VM's\n  vm : {vm_msg}\n  aot: {aot_msg}"
                    );
                }
                // `neg_wrap_ok_is_not_a_case` is the negative-wrap control: the
                // VM allows it, so AOT must too.
                (Ok(vm_out), Ok(aot_out)) => {
                    assert_eq!(
                        aot_out, vm_out,
                        "{backend}/{name}: AOT and VM disagree on a case the VM allows"
                    );
                }
                (Ok(vm_out), Err(aot_msg)) => panic!(
                    "{backend}/{name}: the VM allows this ({vm_out:?}) but AOT is loud: {aot_msg}"
                ),
                (Err(vm_msg), Ok(aot_out)) => panic!(
                    "{backend}/{name}: the VM rejects this ({vm_msg}) but AOT ran silently: {aot_out:?}"
                ),
            }
        }
    }
}

/// The comparison matrix: for every (op, left, right) the VM, AOT Rust and
/// AOT C must agree — same printed verdict, or both loud.
const MATRIX_VALUES: &[&str] = &["1", "2.0", "'x'", "true", "null"];
const MATRIX_OPS: &[&str] = &["==", "!=", "<", "<=", ">", ">="];

#[test]
fn comparison_matrix_agrees_across_the_backends() {
    let mut checked = 0usize;
    for left in MATRIX_VALUES {
        for right in MATRIX_VALUES {
            for op in MATRIX_OPS {
                let source = format!("console.log({left} {op} {right});\n");
                let casm = compile_js(&source);
                let vm = vm_run(&casm);
                let rust = aot_run("rust", &casm, "matrix");
                let c = aot_run("c", &casm, "matrix");
                // The VM and AOT Rust must agree (same printed verdict, or
                // both loud — some mixed-type orderings error on the VM; AOT
                // must not be silent where the VM is loud, nor loud where the
                // VM prints).
                match (&vm, &rust) {
                    (Ok(v), Ok(r)) => {
                        assert_eq!(v, r, "vm vs AOT rust: {left} {op} {right}");
                    }
                    (Err(_), Err(_)) => {}
                    other => panic!("vm vs AOT rust diverge on {left} {op} {right}: {other:?}"),
                }
                match (&rust, &c) {
                    (Ok(r), Ok(c)) => {
                        assert_eq!(r, c, "AOT rust vs AOT c: {left} {op} {right}");
                    }
                    (Err(_), Err(_)) => {}
                    other => panic!("AOT rust vs AOT c diverge on {left} {op} {right}: {other:?}"),
                }
                checked += 1;
            }
        }
    }
    assert!(checked >= 100, "matrix shrank: {checked}");
}

/// The corpus program that motivated the ticket: loud on the VM, and — since
/// the fix — loud on both AOT backends with the VM's error, never the old
/// silent `null null null`.
#[test]
fn misc_undefined_is_loud_on_both_backends() {
    let source = "let u;\nconsole.log(u, [1][5], ({}).x);\n";
    let casm = compile_js(source);
    let vm = vm_run(&casm);
    assert!(vm.is_err(), "the VM rejects this program, got {vm:?}");
    for backend in ["rust", "c"] {
        let aot = aot_run(backend, &casm, "misc_undefined");
        let msg = aot.err().unwrap_or_else(|| panic!("{backend}: not loud"));
        assert!(
            msg.contains("array index out of range"),
            "{backend}: expected the VM's bounds error, got: {msg}"
        );
    }
}


