//! CRUSH-347: the computed-key probes `has_key(m, k)` and
//! `map_get(m, k, default)`, with the contract the captain ruled:
//!
//! - `m[k]` on a missing key stays LOUD (the catchable KeyError posture).
//! - `m.field` on a missing key stays `null` (untouched).
//! - `has_key` is exact: true for a present key even when its value is null.
//! - `map_get` returns the value when the key is present — even when that
//!   value is null, never the default — and the default when absent.
//!
//! Both run on the scheduler and PortableVm. The AOT backends are covered in
//! `crush-aot/tests/map_probe_parity.rs`.

use std::process::Command;

use crush_vm::{InputSource, PortableVm, Quotas};

/// One probe program per line of expected output; the programs also exercise
/// the ruled pattern for computed keys: probe with `map_get(…, null)`, narrow
/// with `!= null`, then read — which type-checks because `map_get` is `Any`.
const PROGRAM: &str = r#"
fn main() {
    let m = {"a": 1, "n": null}
    print(has_key(m, "a"))
    print(has_key(m, "missing"))
    print(has_key(m, "n"))
    print(map_get(m, "a", 0))
    print(map_get(m, "n", 0))
    print(map_get(m, "missing", 42))
    let e = {"inner": {"x": 7}}
    let v = map_get(e, "inner", null)
    if v != null {
        print(v.x)
    } else {
        print("absent")
    }
    print(has_key(e, "inner"))
}
"#;

const EXPECTED: &str = "true\nfalse\ntrue\n1\nnull\n42\n7\ntrue\n";

fn compile(program: &str) -> crush_vm::Program {
    crush_lang_sdk::compile::compile_crush_source(program)
        .unwrap_or_else(|e| panic!("compile: {e}"))
}

/// Scheduler: the reference engine (`crush_vm::run`).
#[test]
fn scheduler_probes_maps() {
    let program = compile(PROGRAM);
    let result = crush_vm::run(&program, &Quotas::default())
        .unwrap_or_else(|e| panic!("scheduler: {e}"));
    assert_eq!(result.output, EXPECTED);
}

/// PortableVm: stepped the way crush-web's `Session` steps it.
#[test]
fn portable_vm_probes_maps() {
    let program = compile(PROGRAM);
    let mut vm = PortableVm::new(program);
    vm.set_input(InputSource::supplied(""));
    loop {
        if vm.is_halted() {
            break;
        }
        match vm.step() {
            Ok(None) => {}
            Ok(Some(y)) => panic!("unexpected pause {y:?}"),
            Err(e) => panic!("PortableVm: {e}"),
        }
    }
    assert_eq!(vm.take_output(), EXPECTED);
}

/// `m[k]` on a missing key stays loud on the scheduler (the catchable
/// KeyError posture CRUSH-200 pinned; CRUSH-347 does not change it).
#[test]
fn scheduler_subscript_of_a_missing_key_still_errors() {
    let program = compile("fn main() {\n    let m = {\"a\": 1}\n    print(m[\"missing\"])\n}\n");
    let err = crush_vm::run(&program, &Quotas::default()).expect_err("must be a run error");
    assert!(
        err.to_string().contains("expected present map key"),
        "the loud missing-key error must survive, got: {err}"
    );
}

/// Same on PortableVm.
#[test]
fn portable_vm_subscript_of_a_missing_key_still_errors() {
    let program = compile("fn main() {\n    let m = {\"a\": 1}\n    print(m[\"missing\"])\n}\n");
    let mut vm = PortableVm::new(program);
    vm.set_input(InputSource::supplied(""));
    loop {
        if vm.is_halted() {
            panic!("the missing-key subscript must error, not halt");
        }
        match vm.step() {
            Ok(None) => {}
            Ok(Some(_)) => panic!("unexpected pause"),
            Err(e) => {
                assert!(
                    e.to_string().contains("expected present map key"),
                    "the loud missing-key error must survive, got: {e}"
                );
                return;
            }
        }
    }
}

/// Loud on a non-map receiver and a non-string key — exact or loud, never
/// silently wrong.
#[test]
fn probes_are_loud_on_wrong_argument_types() {
    for (source, needle) in [
        ("fn main() { print(has_key(5, \"a\")) }", "expected map"),
        ("fn main() { let m = {\"a\": 1} print(has_key(m, 5)) }", "string key"),
        (
            "fn main() { print(map_get(5, \"a\", 0)) }",
            "expected map",
        ),
        (
            "fn main() { let m = {\"a\": 1} print(map_get(m, 5, 0)) }",
            "string key",
        ),
    ] {
        let program = compile(source);
        let err = crush_vm::run(&program, &Quotas::default()).expect_err(source);
        assert!(
            err.to_string().contains(needle),
            "`{source}`: expected `{needle}`, got: {err}"
        );
    }
}

/// The probes are available through the shipped CLI path too: `crush-run` on
/// the probe program prints the same text (guards the sdk packaging of the
/// new builtins, not just the library API).
#[test]
fn crush_run_prints_the_probes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("map_probes.crush");
    std::fs::write(&path, PROGRAM).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_crush-run"))
        .args(["run", path.to_str().unwrap()])
        .output()
        .expect("run crush-run");
    assert!(
        out.status.success(),
        "crush-run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), EXPECTED);
}

/// Receiver-method forms. BLOCKED design note (vega review of PR #669):
/// `has_key`/`map_get` ARE in RECEIVER_CAPABILITIES (the registry-agreement
/// test demands it for dot-less caps), but §9.1 rule 5 gives that fast path
/// only to provably-primitive receivers — maps deliberately lower to
/// `call_member`, where §9.4 makes a member call on a map a KEY LOOKUP
/// ("calls the value stored under the key"). So for the intended receiver
/// (a map) the method form cannot reach the builtins without a §9.4 change
/// (proposed: an absent-key built-in fallback mirroring the array
/// precedent's `ARRAY_MEMBER_NAMES`) — that is a ruling, filed BLOCKED to
/// vega, not something to slip into this PR. What this test pins is today's
/// honest contract on both sides of the §9.1 split:
/// - a map receiver stays §9.4 (loud "map has no member", the same error a
///   missing plain member gives);
/// - a primitive receiver takes the cap_call fast path and is loudly
///   refused by the builtin ("expected a map") — never silently wrong.
#[test]
fn method_forms_current_contract() {
    // Map receiver: §9.4 key-lookup semantics, loud on a missing member.
    let program = compile(
        "fn main() {\n    let m = {\"a\": 1}\n    print(m.has_key(\"a\"))\n}\n",
    );
    let err = crush_vm::run(&program, &Quotas::default()).expect_err("§9.4");
    assert!(
        err.to_string()
            .contains("map has no member `has_key`"),
        "a map member call is a key lookup (§9.4), got: {err}"
    );

    // Primitive declared binding: the cap_call fast path fires and the
    // builtin is loud about the receiver.
    let program = compile(
        "fn main() { let x = 5 print(x.has_key(\"a\")) }\n",
    );
    let err = crush_vm::run(&program, &Quotas::default()).expect_err("primitive");
    assert!(
        err.to_string().contains("expected map"),
        "the cap_call fast path must reach the builtin and refuse a non-map \
         receiver loudly, got: {err}"
    );
}

/// CRUSH-802: a file's own `has_key` / `map_get` shadows the builtin. The
/// names were free before 0.15 and published packages define them, so the
/// builtin must not silently take their calls.
#[test]
fn a_function_of_the_same_name_shadows_the_probe() {
    let program = compile(
        r#"
fn has_key(m, k) {
    return "mine"
}
fn map_get(m, k, d) {
    return "also mine"
}
fn main() {
    let m = {"a": 1}
    print(has_key(m, "a"))
    print(map_get(m, "a", 0))
}
"#,
    );
    let result = crush_vm::run(&program, &Quotas::default())
        .unwrap_or_else(|e| panic!("scheduler: {e}"));
    assert_eq!(result.output, "mine\nalso mine\n");
}

/// Shadowing one probe leaves the other a builtin.
#[test]
fn shadowing_one_probe_keeps_the_other() {
    let program = compile(
        r#"
fn has_key(m, k) {
    return "mine"
}
fn main() {
    let m = {"a": 1}
    print(has_key(m, "a"))
    print(map_get(m, "a", 0))
}
"#,
    );
    let result = crush_vm::run(&program, &Quotas::default())
        .unwrap_or_else(|e| panic!("scheduler: {e}"));
    assert_eq!(result.output, "mine\n1\n");
}

/// Compile and run `main.crush` with `lib.crush` beside it.
fn run_with_lib(lib: &str, main: &str) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("lib.crush"), lib).expect("write lib");
    let entry = dir.path().join("main.crush");
    std::fs::write(&entry, main).expect("write main");
    let program = crush_lang_sdk::compile::compile_crush_file(
        &entry,
        &Default::default(),
        &Default::default(),
    )
    .unwrap_or_else(|e| panic!("compile: {e}"));
    crush_vm::run(&program, &Quotas::default())
        .unwrap_or_else(|e| panic!("scheduler: {e}"))
        .output
}

/// CRUSH-802: shadowing is per file. The entry file's own `has_key` does not
/// take an imported module's call to the builtin, but wins in its own file.
#[test]
fn the_entry_files_has_key_does_not_take_a_modules_builtin_call() {
    let out = run_with_lib(
        "fn check(m) {\n    return has_key(m, \"a\")\n}\n",
        r#"
import lib
fn has_key(m, k) {
    return "main's"
}
fn main() {
    print(lib.check({"a": 1}))
    print(has_key({"a": 1}, "a"))
}
"#,
    );
    assert_eq!(out, "true\nmain's\n");
}

#[test]
fn the_entry_files_map_get_does_not_take_a_modules_builtin_call() {
    let out = run_with_lib(
        "fn check(m) {\n    return map_get(m, \"a\", 0)\n}\n",
        r#"
import lib
fn map_get(m, k, d) {
    return "main map_get"
}
fn main() {
    print(lib.check({"a": 1}))
    print(map_get({"a": 1}, "a", 0))
}
"#,
    );
    assert_eq!(out, "1\nmain map_get\n");
}

/// The type checker must not hold a module's builtin call to the signature of
/// the entry file's function, nor a lambda's call inside the module.
#[test]
fn a_different_signature_in_the_entry_file_leaves_the_module_alone() {
    let out = run_with_lib(
        r#"
fn check(m) {
    let probe = |x| has_key(x, "a")
    return probe(m)
}
"#,
        r#"
import lib
fn has_key(m) {
    return "main's"
}
fn main() {
    print(lib.check({"a": 1}))
    print(has_key(0))
}
"#,
    );
    assert_eq!(out, "true\nmain's\n");
}

/// The reverse: a module's own definitions win inside the module only.
#[test]
fn a_modules_own_probes_do_not_take_the_entry_files_builtin_calls() {
    let out = run_with_lib(
        r#"
fn has_key(m, k) {
    return "lib's"
}
fn map_get(m, k, d) {
    return "lib map_get"
}
fn check(m) {
    print(has_key(m, "a"))
    print(map_get(m, "a", 0))
}
"#,
        r#"
import lib
fn main() {
    let m = {"a": 1}
    lib.check(m)
    print(has_key(m, "a"))
    print(map_get(m, "a", 0))
}
"#,
    );
    assert_eq!(out, "lib's\nlib map_get\ntrue\n1\n");
}

/// A module's variable of the name still wins over the builtin in that module.
#[test]
fn a_modules_variable_of_the_name_still_shadows_the_probe() {
    let out = run_with_lib(
        "fn check(has_key) {\n    return has_key(1)\n}\n",
        "import lib\nfn main() {\n    print(lib.check(|x| \"param\"))\n}\n",
    );
    assert_eq!(out, "param\n");
}

/// #807: the issue's program, through `crush-run`. A module's local holding a
/// closure is called through the local, not as the importing file's `fn start`.
#[test]
fn a_modules_local_is_not_taken_by_the_entry_files_function() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("lib.crush"),
        "pub fn call_it(f) { let start = f; return start(5) }\n",
    )
    .expect("write lib");
    let entry = dir.path().join("main.crush");
    std::fs::write(
        &entry,
        "import lib { call_it }\nfn start() { return 0 }\n\
         fn main() { print(conv.to_str(call_it(|n| n * 2))) }\n",
    )
    .expect("write main");
    let out = Command::new(env!("CARGO_BIN_EXE_crush-run"))
        .args(["run", entry.to_str().unwrap()])
        .output()
        .expect("run crush-run");
    assert!(
        out.status.success(),
        "crush-run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), "10\n");
}

/// The reverse: the entry file's local is not taken by the module's function,
/// which still wins inside the module.
#[test]
fn the_entry_files_local_is_not_taken_by_a_modules_function() {
    let out = run_with_lib(
        "pub fn start() {\n    return 0\n}\npub fn zero() {\n    return start()\n}\n",
        r#"
import lib { zero }
fn main() {
    let start = |n| n * 2
    print(start(5))
    print(zero())
}
"#,
    );
    assert_eq!(out, "10\n0\n");
}

#[test]
fn a_modules_parameter_is_not_taken_by_the_entry_files_function() {
    let out = run_with_lib(
        "pub fn call_it(start) {\n    let v = 5 |> start\n    return start(v)\n}\n",
        r#"
import lib { call_it }
fn start(a, b) { return 0 }
fn main() {
    print(call_it(|n| n * 2))
}
"#,
    );
    assert_eq!(out, "20\n");
}

/// A lambda's capture of the local, and a local in the function's own file.
#[test]
fn a_captured_local_wins_over_a_function_of_the_name() {
    let out = run_with_lib(
        r#"
pub fn call_it(f) {
    let start = f
    let go = |x| start(x)
    return go(5)
}
"#,
        r#"
import lib { call_it }
fn start() { return 0 }
fn here(f) {
    let start = f
    return start(1)
}
fn main() {
    print(call_it(|n| n * 2))
    print(here(|n| n + 1))
}
"#,
    );
    assert_eq!(out, "10\n2\n");
}

#[test]
fn catch_and_match_bindings_are_not_taken_by_the_entry_files_function() {
    let out = run_with_lib(
        r#"
pub fn caught(f) {
    try {
        throw f
    } catch start {
        print(start(5))
    }
}
pub fn matched(f) {
    match f {
        stop => { print(stop(6)) }
    }
}
"#,
        r#"
import lib
fn start() { return 0 }
fn stop() { return 0 }
fn main() {
    lib.caught(|n| n * 2)
    lib.matched(|n| n * 2)
}
"#,
    );
    assert_eq!(out, "10\n12\n");
}

/// CRUSH-802 follow-up: a module's `has_key` used as a value, or spawned, is
/// not the entry file's function either. The builtin has no function value.
#[test]
fn a_modules_probe_value_is_not_the_entry_files_function() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("lib.crush"),
        "pub fn value() {\n    let g = has_key\n    return g\n}\n",
    )
    .expect("write lib");
    let entry = dir.path().join("main.crush");
    std::fs::write(
        &entry,
        "import lib\nfn has_key(m, k) { return \"main's\" }\nfn main() {\n    print(lib.value())\n}\n",
    )
    .expect("write main");
    let err = crush_lang_sdk::compile::compile_crush_file(
        &entry,
        &Default::default(),
        &Default::default(),
    )
    .expect_err("a builtin has no function value")
    .to_string();
    assert!(err.contains("`has_key` is a built-in"), "{err}");
}

#[test]
fn a_modules_spawned_probe_does_not_run_the_entry_files_function() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("lib.crush"),
        "pub fn start_it() {\n    let t = spawn has_key({\"a\": 1}, \"a\")\n    return await t\n}\n",
    )
    .expect("write lib");
    let entry = dir.path().join("main.crush");
    std::fs::write(
        &entry,
        "import lib\nfn has_key(m, k) { print(\"main's\") }\nfn main() {\n    lib.start_it()\n}\n",
    )
    .expect("write main");
    let err = crush_lang_sdk::compile::compile_crush_file(
        &entry,
        &Default::default(),
        &Default::default(),
    )
    .expect_err("a builtin can't be spawned")
    .to_string();
    assert!(err.contains("`has_key` is a built-in"), "{err}");
}
