//! `int == float` and `!=` are exact, as in Python: the int is never rounded
//! to `f64`, so equality is transitive above 2^53.
//!
//! Coverage: `differential_run` runs the interpreter, PortableVm and FastVM.
//! AOT (Rust and C) and the JIT are covered in
//! `crates/crush-aot/tests/int_float_eq_agreement.rs`.
//!
//! FastVM abstains on capability calls and `print` is one, so each case is run
//! twice: a `print` form (interpreter and PortableVm) and a `return` form
//! (FastVM's value). Operands go through `any` parameters so the optimizer
//! cannot fold the comparison.

#![cfg(feature = "native-plugins")]

use crush_lang_sdk::differential::{DiffReport, FastOutcome, Norm, StackOutcome, differential_run};

const MAX: &str = "9223372036854775807";
const MIN: &str = "(0 - 9223372036854775807) - 1";
const P53: &str = "9007199254740992";
const P53_1: &str = "9007199254740993";
const F53: &str = "9007199254740992.0";
const F63: &str = "9223372036854775808.0";
const NEG_F63: &str = "0.0 - 9223372036854775808.0";

/// (name, int, float expression, whether they are equal)
const CASES: &[(&str, &str, &str, bool)] = &[
    ("2==2.0", "2", "2.0", true),
    ("2==2.5", "2", "2.5", false),
    ("0==-0.0", "0", "0.0 * (0.0 - 1.0)", true),
    ("2^53==2.0^53", P53, F53, true),
    ("2^53+1==2.0^53", P53_1, F53, false),
    ("MAX==2.0^63", MAX, F63, false),
    ("MIN==-2.0^63", MIN, NEG_F63, true),
    ("MIN==2.0^63", MIN, F63, false),
    ("0==NaN", "0", "1e308 * 10.0 - 1e308 * 10.0", false),
    ("MAX==inf", MAX, "1e308 * 10.0", false),
    ("MIN==-inf", MIN, "1e308 * (0.0 - 10.0)", false),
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

/// Every case, both operand orders, `==` and `!=`.
#[test]
fn int_float_equality_is_exact() {
    let mut wrong = Vec::new();
    for &(name, i, f, equal) in CASES {
        for (expr, a, b, want) in [
            ("a == b", i, f, equal),
            ("a == b", f, i, equal),
            ("a != b", i, f, !equal),
            ("a != b", f, i, !equal),
        ] {
            wrong.extend(check(name, expr, a, b, want));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The same rule inside arrays.
#[test]
fn equality_inside_arrays_is_exact() {
    let mut wrong = check("[2]==[2.0]", "[a] == [b]", "2", "2.0", true);
    wrong.extend(check("[2^53+1]==[2.0^53]", "[a] == [b]", P53_1, F53, false));
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// `<` / `>` still compare through `f64`: this change is `==` / `!=` only.
#[test]
fn ordering_is_unchanged() {
    let wrong = check("2^53+1>2.0^53", "a > b", P53_1, F53, false);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
