//! `==`, `!=`, `<`, `<=`, `>` and `>=` between an int and a float are exact on
//! Rust AOT, C AOT and the JIT: the int is never rounded to `f64`. The VMs are
//! covered by `conformance_int_float_eq.rs` and `conformance_int_float_ord.rs`
//! in `crates/crush-lang-sdk/tests`.

use std::cmp::Ordering::{self, Equal, Greater, Less};
use std::path::Path;
use std::process::{Command, Stdio};

use crush_aot::AotCompiler;
use crush_vm::fastvm::FastYield;
use crush_vm::value::RuntimeValue;

const DEFS: &str = "
fn eq(a: any, b: any) { return a == b; }
fn ne(a: any, b: any) { return a != b; }
fn lt(a: any, b: any) { return a < b; }
fn le(a: any, b: any) { return a <= b; }
fn gt(a: any, b: any) { return a > b; }
fn ge(a: any, b: any) { return a >= b; }
";

/// (int, float expression, whether they are equal)
const CASES: &[(&str, &str, bool)] = &[
    ("2", "2.0", true),
    ("2", "2.5", false),
    ("0", "0.0 * (0.0 - 1.0)", true),
    ("9007199254740992", "9007199254740992.0", true),
    ("9007199254740993", "9007199254740992.0", false),
    ("9223372036854775807", "9223372036854775808.0", false),
    (
        "(0 - 9223372036854775807) - 1",
        "0.0 - 9223372036854775808.0",
        true,
    ),
    ("0", "1e308 * 10.0 - 1e308 * 10.0", false),
    ("9223372036854775807", "1e308 * 10.0", false),
];

const NAN: &str = "1e308 * 10.0 - 1e308 * 10.0";

/// (int, float expression, how the int orders against the float)
const ORD_CASES: &[(&str, &str, Option<Ordering>)] = &[
    ("9007199254740993", "9007199254740992.0", Some(Greater)),
    ("9007199254740992", "9007199254740992.0", Some(Equal)),
    ("9223372036854775807", "9223372036854775808.0", Some(Less)),
    (
        "(0 - 9223372036854775807) - 1",
        "0.0 - 9223372036854775808.0",
        Some(Equal),
    ),
    ("3", "3.5", Some(Less)),
    ("0 - 3", "0.0 - 3.5", Some(Greater)),
    ("0 - 3", "0.0 - 2.5", Some(Less)),
    ("0", "0.0 * (0.0 - 1.0)", Some(Equal)),
    ("0", NAN, None),
    ("9223372036854775807", "1e308 * 10.0", Some(Less)),
    ("0", "1e308 * (0.0 - 10.0)", Some(Greater)),
    ("9223372036854775807", "1e300", Some(Less)),
];

/// The four ordering calls on `(i, f)` and on `(f, i)`, with what each must
/// give when the int orders against the float as `ord`.
fn ordered(i: &str, f: &str, ord: Option<Ordering>) -> Vec<(String, bool)> {
    let mut calls = Vec::new();
    for (a, b, ord) in [(i, f, ord), (f, i, ord.map(Ordering::reverse))] {
        for (name, test) in [
            ("lt", Ordering::is_lt as fn(Ordering) -> bool),
            ("le", Ordering::is_le),
            ("gt", Ordering::is_gt),
            ("ge", Ordering::is_ge),
        ] {
            calls.push((format!("{name}({a}, {b})"), ord.is_some_and(test)));
        }
    }
    calls
}

/// One program printing every comparison in both operand orders for every case,
/// and the output it must give.
fn program() -> (String, String) {
    let mut body = String::new();
    let mut want = String::new();
    for &(i, f, equal) in CASES {
        for (call, value) in [
            (format!("eq({i}, {f})"), equal),
            (format!("eq({f}, {i})"), equal),
            (format!("ne({i}, {f})"), !equal),
            (format!("ne({f}, {i})"), !equal),
        ] {
            body.push_str(&format!("io.print({call});\n"));
            want.push_str(&format!("{value}\n"));
        }
    }
    for &(i, f, ord) in ORD_CASES {
        for (call, value) in ordered(i, f, ord) {
            body.push_str(&format!("io.print({call});\n"));
            want.push_str(&format!("{value}\n"));
        }
    }
    (format!("{DEFS}fn main() {{\n{body}return 0;\n}}\n"), want)
}

/// Program stdout without the result line `crush-aot-runner` prints last.
fn aot_stdout(so: &Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_crush-aot-runner"))
        .arg(so)
        .stdin(Stdio::null())
        .output()
        .expect("spawn crush-aot-runner");
    assert!(
        out.status.success(),
        "runner failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).expect("utf-8");
    let body = text.trim_end_matches('\n');
    match body.rfind('\n') {
        Some(i) => format!("{}\n", &body[..i]),
        None => String::new(),
    }
}

#[test]
fn rust_aot() {
    let (source, want) = program();
    let program = crush_frontend::compile_crush_source(&source).expect("frontend");
    let so = AotCompiler::new()
        .compile_casm(&program, "int_float_eq_rust")
        .expect("rust backend");
    assert_eq!(aot_stdout(&so), want);
}

#[test]
fn c_aot() {
    if Command::new("gcc").arg("--version").output().is_err() {
        eprintln!("gcc not found: C AOT not run");
        return;
    }
    let (source, want) = program();
    let program = crush_frontend::compile_crush_source(&source).expect("frontend");
    let so = AotCompiler::new()
        .compile_c(&program, "int_float_eq_c", "gcc")
        .expect("c backend");
    assert_eq!(aot_stdout(&so), want);
}

/// JIT ints are 48-bit, so only operands in that range reach compiled code.
#[test]
fn jit() {
    let engine = crush_jit::JitEngine::new().expect("jit");
    for (i, f, equal) in [
        ("2", "2.0", true),
        ("2", "2.5", false),
        ("140737488355327", "140737488355327.0", true),
        ("140737488355327", "9007199254740992.0", false),
    ] {
        for (call, want) in [
            (format!("eq({i}, {f})"), equal),
            (format!("eq({f}, {i})"), equal),
            (format!("ne({i}, {f})"), !equal),
        ] {
            let source = format!("{DEFS}fn main() {{ return {call}; }}");
            let program = crush_frontend::compile_crush_source(&source).expect("frontend");
            let lowered = crush_vm::fastvm::lower_program(&program).expect("lower");
            match engine.run(&lowered) {
                Ok(FastYield::Finished(Some(RuntimeValue::Bool(got)))) => {
                    assert_eq!(got, want, "{source}")
                }
                other => panic!("{source}: {other:?}"),
            }
        }
    }
    for (i, f, ord) in [
        ("3", "3.5", Some(Less)),
        ("0 - 3", "0.0 - 3.5", Some(Greater)),
        ("2", "2.0", Some(Equal)),
        ("0", NAN, None),
        ("140737488355327", "9007199254740992.0", Some(Less)),
        ("140737488355327", "140737488355326.5", Some(Greater)),
    ] {
        for (call, want) in ordered(i, f, ord) {
            let source = format!("{DEFS}fn main() {{ return {call}; }}");
            let program = crush_frontend::compile_crush_source(&source).expect("frontend");
            let lowered = crush_vm::fastvm::lower_program(&program).expect("lower");
            match engine.run(&lowered) {
                Ok(FastYield::Finished(Some(RuntimeValue::Bool(got)))) => {
                    assert_eq!(got, want, "{source}")
                }
                other => panic!("{source}: {other:?}"),
            }
        }
    }
    assert!(engine.compilation_count() > 0, "nothing was compiled");
}
