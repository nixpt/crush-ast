//! GitHub issue #710: `m[k]` on a map literal failed on FastVM (`got: record`)
//! and read as `null` on the JIT. An object literal is a map on every engine.
//!
//! Engines: scheduler VM, PortableVm, FastVM, and the (experimental) JIT.

use crush_vm::fastvm::{FastYield, lower_program};
use crush_vm::value::RuntimeValue;
use crush_vm::{PortableVm, Quotas};

fn compile(source: &str) -> (casm::Program, crush_vm::Program) {
    let casm = crush_frontend::compile_crush_source(source)
        .unwrap_or_else(|e| panic!("compile failed: {e:#}\n{source}"));
    let prog = crush_lang_sdk::compile::casm_to_vm(&casm)
        .unwrap_or_else(|e| panic!("casm_to_vm failed: {e:#}\n{source}"));
    (casm, prog)
}

fn fast_int(yielded: FastYield) -> Result<i64, String> {
    match yielded {
        FastYield::Finished(Some(RuntimeValue::Int(i))) => Ok(i),
        FastYield::Error(e) => Err(e.to_string()),
        other => panic!("unexpected result: {other:?}"),
    }
}

/// The result of `expr` after `body` on each engine: scheduler, PortableVm,
/// FastVM, JIT. The CVM1 engines print it; FastVM and the JIT return it.
fn run_all(body: &str, expr: &str) -> [Result<i64, String>; 4] {
    let (_, prog) = compile(&format!("fn main() {{ {body}\n print({expr}) }}"));
    let printed = |out: String| {
        out.trim()
            .parse::<i64>()
            .unwrap_or_else(|e| panic!("{e}: {out:?}\n{body}"))
    };
    let scheduler = crush_vm::run(&prog, &Quotas::default())
        .map(|r| printed(r.output))
        .map_err(|e| e.to_string());
    let portable = PortableVm::new(prog)
        .run()
        .map(|r| printed(r.output))
        .map_err(|e| e.to_string());
    let (casm, _) = compile(&format!("fn main() {{ {body}\n return {expr} }}"));
    let fast = crush_vm::run_fastvm(&casm)
        .map_err(|e| e.to_string())
        .and_then(fast_int);
    let lowered = lower_program(&casm).unwrap_or_else(|e| panic!("lower failed: {e}\n{body}"));
    let jit = crush_jit::JitEngine::new()
        .expect("JIT engine")
        .run(&lowered)
        .map_err(|e| e.to_string())
        .and_then(fast_int);
    [scheduler, portable, fast, jit]
}

const ENGINES: [&str; 4] = ["scheduler", "portable", "fastvm", "jit"];

fn assert_all(body: &str, expr: &str, want: i64) {
    for (engine, got) in ENGINES.iter().zip(run_all(body, expr)) {
        assert_eq!(got, Ok(want), "{engine}: {body} -> {expr}");
    }
}

/// Every engine stops at the fault and reports it: `cvm` is the message of the
/// scheduler and PortableVm, `fast` of FastVM; the JIT reports its type-error
/// flag. A division by zero follows `expr`, so an engine that ran on past the
/// fault would report that instead.
fn assert_all_fail(body: &str, expr: &str, cvm: &str, fast: &str) {
    let body = format!("{body}\n let v = {expr}\n let zero = 0\n let after = 1 / zero");
    let want = [cvm, cvm, fast, "JIT execution error (flag=1)"];
    for ((engine, got), want) in ENGINES.iter().zip(run_all(&body, "0")).zip(want) {
        assert!(
            got.as_ref().is_err_and(|e| e.contains(want)),
            "{engine}: wanted {want:?}, got {got:?}: {body}"
        );
    }
}

#[test]
fn map_literal_index_read() {
    assert_all(r#"let m = {"a": 1}"#, r#"m["a"]"#, 1);
    assert_all(r#"let m = {"a": 1} let k = "a""#, "m[k]", 1);
}

#[test]
fn map_literal_index_write() {
    assert_all(
        r#"let m = {"a": 1} m["a"] = 5 m["b"] = 7"#,
        r#"m["a"] * 10 + m["b"]"#,
        57,
    );
}

#[test]
fn map_literal_fields() {
    assert_all(
        r#"let m = {"a": 1} m.b = 2 m["c"] = 3"#,
        r#"m.a * 100 + m["b"] * 10 + m.c"#,
        123,
    );
}

#[test]
fn map_literal_iterates_and_compares() {
    assert_all(
        r#"let m = {"a": 1, "b": 2} let t = 0 for k in m { t = t * 10 + m[k] }"#,
        "t",
        12,
    );
}

#[test]
fn bad_reads_and_writes_fail_everywhere() {
    let m = r#"let m = {"a": 1}"#;
    let absent = "expected present map key";
    assert_all_fail(m, r#"m["zz"]"#, absent, absent);
    let key = "expected string key, got int";
    assert_all_fail(m, "m[0]", key, key);
    assert_all_fail(r#"let m = {"a": 1} m[0] = 2"#, "0", key, key);
    // `len(m)` of a map is its entry count on every engine; that ruling
    // replaces the refusal this test first asserted.
    assert_all(m, "len(m)", 1);
    let range = "array index out of range: 9 (len 1)";
    assert_all_fail("let a = [1]", "a[9]", range, range);
    let index = "array index must be int, got str";
    assert_all_fail("let a = [1]", r#"a["0"]"#, index, index);
    let read = "expected array, map, or string, got int";
    assert_all_fail("let n = 3", "n[0]", read, read);
    assert_all_fail(
        "let n = 3 n[0] = 1",
        "0",
        "expected array or map, got int",
        "expected array, got int",
    );
}

/// `len(m)` of a map is its entry count on every engine, so a loop bounded by
/// it ends. That ruling replaces the refusal this test first asserted.
#[test]
fn len_of_a_map_bounds_a_loop_over_it() {
    assert_all(
        r#"let m = {"a": 1} let i = 0 while i != len(m) { i = i + 1 }"#,
        "i",
        1,
    );
}
