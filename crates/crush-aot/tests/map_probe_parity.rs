//! CRUSH-347: `has_key(m, k)` and `map_get(m, k, default)` agree exactly on
//! the AOT Rust and AOT C backends — the same contract the scheduler and
//! PortableVm pin in `crush-lang-sdk/tests/map_probe_builtins.rs`:
//! present (even present-with-null) returns the value, absent returns the
//! default, and both probes are loud on a non-map receiver.
//!
//! `m[k]` on a missing key is loud on the AOT Rust backend (its `arr_get`
//! map path raises like the VM). On the AOT C backend the *opcode* map read
//! currently returns null where the VM errors — that silent-wrong class is
//! CRUSH-zorro-26's filed scope, so the loud-subscript case is asserted on
//! the Rust backend only here, not silently pinned as OK on C.

use std::path::{Path, PathBuf};
use std::process::Command;

use crush_aot::{AotCompiler, Module};
use crush_vm::RuntimeValue;

fn cc_available() -> bool {
    Command::new("gcc")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// `(backend, built .so)` for each backend available here.
fn build_both(program: &casm::Program, name: &str) -> Vec<(&'static str, PathBuf)> {
    let compiler = AotCompiler::new();
    let mut out = vec![(
        "rust",
        compiler
            .compile_casm(program, &format!("{name}_rust"))
            .expect("rust backend"),
    )];
    if cc_available() {
        out.push((
            "c",
            compiler
                .compile_c(program, &format!("{name}_c"), "gcc")
                .expect("c backend"),
        ));
    }
    out
}

fn compile(source: &str) -> casm::Program {
    crush_frontend::compile_crush_source(source).expect("frontend")
}

/// Run the built module through the runner as a subprocess. "Loud" on the
/// AOT backends is a process exit with the message on stderr (the generated
/// Rust calls `std::process::exit(1)`, the generated C calls
/// `_crush_arith_error`, which exits) — so a loud failure is observed from
/// outside, not through `call_main`.
fn run_module(so: &Path) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_crush-aot-runner"))
        .arg(so)
        .output()
        .expect("spawn crush-aot-runner");
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

#[test]
fn has_key_is_exact_on_both_backends() {
    let present =
        compile("fn main() { let m = {\"a\": 1} return has_key(m, \"a\"); }");
    let absent =
        compile("fn main() { let m = {\"a\": 1} return has_key(m, \"missing\"); }");
    let present_with_null =
        compile("fn main() { let m = {\"n\": null} return has_key(m, \"n\"); }");
    for (program, expected, what) in [
        (&present, RuntimeValue::Bool(true), "present"),
        (&absent, RuntimeValue::Bool(false), "absent"),
        (&present_with_null, RuntimeValue::Bool(true), "present-with-null"),
    ] {
        for (backend, so) in build_both(program, "has_key_probe") {
            let result = Module::load(&so)
                .expect("load")
                .call_main()
                .expect("call_main");
            assert_eq!(result, expected, "{backend}: has_key {what}");
        }
    }
}

#[test]
fn map_get_returns_the_value_or_the_default_on_both_backends() {
    let present =
        compile("fn main() { let m = {\"a\": 1} return map_get(m, \"a\", 0); }");
    // The key case: a present key whose value is null returns null, NOT the
    // default — presence is what map_get checks, never the value.
    let present_with_null = compile(
        "fn main() { let m = {\"n\": null} return map_get(m, \"n\", 5); }",
    );
    let absent =
        compile("fn main() { let m = {\"a\": 1} return map_get(m, \"missing\", 42); }");
    for (program, expected, what) in [
        (&present, RuntimeValue::Int(1), "present"),
        (&present_with_null, RuntimeValue::Null, "present-with-null"),
        (&absent, RuntimeValue::Int(42), "absent"),
    ] {
        for (backend, so) in build_both(program, "map_get_probe") {
            let result = Module::load(&so)
                .expect("load")
                .call_main()
                .expect("call_main");
            assert_eq!(result, expected, "{backend}: map_get {what}");
        }
    }
}

#[test]
fn probes_are_loud_on_a_non_map_receiver_on_both_backends() {
    for (source, needle) in [
        ("fn main() { return has_key(5, \"a\"); }", "has_key: expected a map"),
        (
            "fn main() { return map_get(5, \"a\", 0); }",
            "map_get: expected a map",
        ),
    ] {
        let program = compile(source);
        for (backend, so) in build_both(&program, "map_probe_loud") {
            let (ok, text) = run_module(&so);
            assert!(
                !ok && text.contains(needle),
                "{backend}: `{source}` must exit loudly naming the problem \
                 (expected `{needle}`), got ok={ok}, text: {text}"
            );
        }
    }
}

/// On the AOT Rust backend the subscript path shares the loud map posture.
/// (On the AOT C backend the opcode map read currently returns null where
/// the VM errors — CRUSH-zorro-26's filed scope, deliberately not asserted
/// here as either OK or fixed.)
#[test]
fn subscript_of_a_missing_key_is_loud_on_the_aot_rust_backend() {
    let program =
        compile("fn main() { let m = {\"a\": 1} return m[\"missing\"]; }");
    let so = AotCompiler::new()
        .compile_casm(&program, "map_subscript_loud_rust")
        .expect("rust backend");
    let (ok, text) = run_module(&so);
    assert!(
        !ok && text.contains("key not found in map"),
        "m[k] on a missing key must stay loud on AOT Rust, got ok={ok}, text: {text}"
    );
}

/// The ruled pattern for computed keys: probe with `map_get(…, null)`,
/// narrow with `!= null`, then read. Both backends agree.
#[test]
fn computed_key_probe_pattern_agrees_on_both_backends() {
    let program = compile(
        r#"fn main() {
    let m = {"a": 1}
    let v = map_get(m, "a", null)
    if v != null {
        return v + 10
    }
    return 0
}"#,
    );
    for (backend, so) in build_both(&program, "map_probe_pattern") {
        let result = Module::load(&so)
            .expect("load")
            .call_main()
            .expect("call_main");
        assert_eq!(result, RuntimeValue::Int(11), "{backend}");
    }
}
