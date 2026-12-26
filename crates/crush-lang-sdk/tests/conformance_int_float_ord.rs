//! `<`, `<=`, `>` and `>=` between an int and a float are exact, as in Python:
//! the int is never rounded to `f64`, so ordering agrees with `==` above 2^53.
//! NaN is unordered, so all four are false against it.
//!
//! Coverage: `differential_run` runs the interpreter, PortableVm and FastVM.
//! AOT (Rust and C) and the JIT are covered in
//! `crates/crush-aot/tests/int_float_eq_agreement.rs`.
//!
//! As in `conformance_int_float_eq.rs`, each case is run twice (a `print` form
//! and a `return` form), and operands go through `any` parameters so the
//! optimizer cannot fold the comparison.

#![cfg(feature = "native-plugins")]

use std::cmp::Ordering::{self, Equal, Greater, Less};

use crush_lang_sdk::differential::{DiffReport, FastOutcome, Norm, StackOutcome, differential_run};

const MAX: &str = "9223372036854775807";
const MIN: &str = "(0 - 9223372036854775807) - 1";
const P53: &str = "9007199254740992";
const P53_1: &str = "9007199254740993";
const F53: &str = "9007199254740992.0";
const F63: &str = "9223372036854775808.0";
const NEG_F63: &str = "0.0 - 9223372036854775808.0";
const NAN: &str = "1e308 * 10.0 - 1e308 * 10.0";

/// (name, int, float expression, how the int orders against the float)
const CASES: &[(&str, &str, &str, Option<Ordering>)] = &[
    ("2^53+1,2.0^53", P53_1, F53, Some(Greater)),
    ("2^53,2.0^53", P53, F53, Some(Equal)),
    ("MAX,2.0^63", MAX, F63, Some(Less)),
    ("MIN,-2.0^63", MIN, NEG_F63, Some(Equal)),
    ("3,3.5", "3", "3.5", Some(Less)),
    ("-3,-3.5", "0 - 3", "0.0 - 3.5", Some(Greater)),
    ("-3,-2.5", "0 - 3", "0.0 - 2.5", Some(Less)),
    ("0,-0.0", "0", "0.0 * (0.0 - 1.0)", Some(Equal)),
    ("0,NaN", "0", NAN, None),
    ("MAX,inf", MAX, "1e308 * 10.0", Some(Less)),
    ("MIN,-inf", MIN, "1e308 * (0.0 - 10.0)", Some(Greater)),
    ("MAX,1e300", MAX, "1e300", Some(Less)),
    ("MIN,-1e300", MIN, "0.0 - 1e300", Some(Greater)),
];

fn run(source: &str) -> DiffReport {
    differential_run(source).unwrap_or_else(|e| panic!("{source}\n{e}"))
}

/// `expr` over `a` and `b` must give `want` on all three engines.
fn check(name: &str, expr: &str, a: &str, b: &str, want: bool) -> Vec<String> {
    let def = format!("fn calc(a: any, b: any) {{ return {expr}; }}\n");
    let printed = run(&format!("{def}fn main() {{ print(calc({a}, {b})); }}"));
    let returned = run(&format!("{def}fn main() {{ return calc({a}, {b}); }}"));

    let mut wrong = Vec::new();
    for (engine, got) in [
        ("interpreter", &printed.interpreter),
        ("portable", &printed.portable),
    ] {
        if !matches!(got, StackOutcome::Ok { output, .. } if *output == format!("{want}\n")) {
            wrong.push(format!(
                "{name} [{expr}]: {engine} got {got:?}, expected {want}"
            ));
        }
    }
    let fast = &returned.fastvm;
    if !matches!(fast, FastOutcome::Finished(Some(got)) if *got == Norm::Bool(want)) {
        wrong.push(format!(
            "{name} [{expr}]: fastvm got {fast:?}, expected {want}"
        ));
    }
    for report in [&printed, &returned] {
        for divergence in &report.divergences {
            wrong.push(format!("{name} [{expr}]: {divergence}"));
        }
    }
    wrong
}

/// Every case, all four operators, both operand orders.
#[test]
fn int_float_ordering_is_exact() {
    let mut wrong = Vec::new();
    for &(name, i, f, ord) in CASES {
        for (expr, test) in [
            ("a < b", Ordering::is_lt as fn(Ordering) -> bool),
            ("a <= b", Ordering::is_le),
            ("a > b", Ordering::is_gt),
            ("a >= b", Ordering::is_ge),
        ] {
            wrong.extend(check(name, expr, i, f, ord.is_some_and(test)));
            let flipped = ord.map(Ordering::reverse);
            wrong.extend(check(name, expr, f, i, flipped.is_some_and(test)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
