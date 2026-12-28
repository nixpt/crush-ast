//! Truthiness of empty and zero values against a non-empty map, on the
//! interpreter, PortableVm and FastVM. `differential_run` compares only accept
//! or reject for FastVM, so the values are asserted here.
//!
//! The JIT and AOT are not run from this crate.

use crush_lang_sdk::differential::{FastOutcome, Norm, StackOutcome, differential_run};

/// One bit per place a value is used as a condition: `if`, `while`, `!`, and
/// both `&&` and `||`. Values pass through `any` so the type checker accepts
/// them.
const CALC: &str = "fn calc(a: any) {
    let m = 0;
    if a { m = m + 1; }
    while a { m = m + 2; break; }
    if !a { m = m + 4; }
    if a && true { m = m + 8; }
    if a || false { m = m + 16; }
    return m;
}";

const TRUTHY: i64 = 1 + 2 + 8 + 16;
const FALSY: i64 = 4;

/// Every engine that does not give `want` for `value`, one line each.
fn check(value: &str, want: i64) -> Vec<String> {
    let run = |main: String| {
        let source = format!("{CALC}\nfn main() {{ {main} }}");
        differential_run(&source).unwrap_or_else(|e| panic!("{source}\n{e}"))
    };
    let printed = run(format!("print(calc({value}));"));
    let returned = run(format!("return calc({value});"));

    let mut wrong = Vec::new();
    for (engine, got) in [
        ("interpreter", &printed.interpreter),
        ("portable", &printed.portable),
    ] {
        if !matches!(got, StackOutcome::Ok { output, .. } if *output == format!("{want}\n")) {
            wrong.push(format!("{value}: {engine} got {got:?}, expected {want}"));
        }
    }
    if returned.fastvm != FastOutcome::Finished(Some(Norm::Int(want))) {
        wrong.push(format!(
            "{value}: fastvm got {:?}, expected {want}",
            returned.fastvm
        ));
    }
    wrong
}

fn check_all(values: &[&str], want: i64) {
    let wrong: Vec<String> = values.iter().flat_map(|v| check(v, want)).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn empty_and_zero_values_are_falsy() {
    check_all(&["[]", "\"\"", "0", "0.0", "null"], FALSY);
}

#[test]
fn a_non_empty_map_is_truthy() {
    check_all(&["{\"k\": 0}"], TRUTHY);
}

#[test]
#[ignore = "#842: FastVM treats an empty map `{}` as truthy; so does the JIT"]
fn an_empty_map_is_falsy() {
    check_all(&["{}"], FALSY);
}
