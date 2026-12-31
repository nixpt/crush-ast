//! `len(m)` of a map is its entry count on every engine.
//!
//! Interpreter, PortableVm and FastVM through `differential_run`; the JIT has
//! its own unit test in `crush-jit`; AOT already counts.

use crush_lang_sdk::HostCaps;
use crush_lang_sdk::differential::{DiffReport, FastOutcome, Norm, StackOutcome, differential_run};
use crush_vm::vm::Value;

const CASES: &[(&str, &str, i64)] = &[
    ("empty", "let m = {}\n return len(m)", 0),
    (
        "three entries",
        "let m = {\"a\": 1, \"b\": 2, \"c\": 3}\n return len(m)",
        3,
    ),
    (
        "key overwritten",
        "let m = {\"a\": 1, \"b\": 2, \"c\": 3}\n m[\"a\"] = 9\n m.b = 8\n return len(m)",
        3,
    ),
    (
        "key added",
        "let m = {}\n m.a = 1\n m.b = 2\n return len(m)",
        2,
    ),
    (
        "nested, outer",
        "let m = {\"a\": {\"x\": 1, \"y\": 2, \"z\": 3}, \"b\": 2}\n return len(m)",
        2,
    ),
    (
        "nested, inner",
        "let m = {\"a\": {\"x\": 1, \"y\": 2, \"z\": 3}, \"b\": 2}\n return len(m.a)",
        3,
    ),
];

fn run(body: &str) -> DiffReport {
    let source = format!("fn main() {{\n {body}\n}}\n");
    differential_run(&source).unwrap_or_else(|e| panic!("{source}: {e}"))
}

#[test]
fn len_of_a_map_is_its_entry_count() {
    let mut wrong = Vec::new();
    for (name, body, want) in CASES {
        // The interpreter and PortableVm are read from stdout; FastVM has no
        // `print` in the harness, so it is read from the return value.
        let (setup, expr) = body.rsplit_once("return ").expect("a return");
        let printed = run(&format!("{setup}print({expr})"));
        for (engine, got) in [
            ("interpreter", printed.interpreter),
            ("portable", printed.portable),
        ] {
            if !matches!(&got, StackOutcome::Ok { output, .. } if output.trim() == want.to_string())
            {
                wrong.push(format!("{name}: {engine}: want {want}, got {got:?}"));
            }
        }
        let fastvm = run(body).fastvm;
        if fastvm != FastOutcome::Finished(Some(Norm::Int(*want))) {
            wrong.push(format!("{name}: fastvm: want {want}, got {fastvm:?}"));
        }
    }
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

/// An instance of a declared struct is not a map: `len` of it is still refused.
#[test]
fn len_of_a_struct_instance_is_refused() {
    let source = "struct P { x: int, y: int }\n\
                  fn main() {\n let p = P { x: 1, y: 2 }\n return len(p)\n}\n";
    let r = differential_run(source).unwrap();
    assert!(
        matches!(r.interpreter, StackOutcome::Err(_)),
        "{:?}",
        r.interpreter
    );
    assert!(
        matches!(r.portable, StackOutcome::Err(_)),
        "{:?}",
        r.portable
    );
    assert!(matches!(r.fastvm, FastOutcome::Err(_)), "{:?}", r.fastvm);
}

#[test]
fn collections_len_of_a_map_is_its_entry_count() {
    let mut caps = HostCaps::new();
    crush_lang_sdk::stdlib::register(&mut caps);
    let cap = caps.get("collections.len").expect("collections.len");
    for n in [0, 3] {
        let map = Value::new_map((0..n).map(|i| (i.to_string(), Value::Int(i))));
        assert_eq!(cap.call(vec![map]), Ok(Some(Value::Int(n))));
    }
}
