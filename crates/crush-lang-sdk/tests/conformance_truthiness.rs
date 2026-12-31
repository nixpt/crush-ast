//! Truthiness and short-circuit cases, run through `differential_run` and
//! checked against hand-written results, so engines that are uniformly wrong
//! fail too.
//!
//! `differential_run` runs the interpreter, PortableVm and FastVM. It does not
//! run AOT or the JIT. FastVM abstains on capability calls, `print` included,
//! so each case runs twice: a `print` form (interpreter and PortableVm) and a
//! `return` form (FastVM's value). `differential_run` compares only accept or
//! reject for FastVM, so the values are asserted here.
//!
//! Values go through `any` parameters so the operation under test cannot be
//! folded away, and so that non-`bool` conditions get past the type checker.

use crush_lang_sdk::differential::{DiffReport, FastOutcome, Norm, StackOutcome, differential_run};

#[derive(Debug, Clone, Copy)]
enum Want {
    Int(i64),
    Bool(bool),
    /// Substrings of the VM error and of FastVM's error.
    Error(&'static str, &'static str),
}

/// (function definitions, call of them, expected)
type Case<'a> = (&'a str, &'a str, Want);

fn run(source: &str) -> DiffReport {
    differential_run(source).unwrap_or_else(|e| panic!("{source}\n{e}"))
}

/// Every way `case` differs from what it should do, one line each.
fn check(&(defs, call, want): &Case) -> Vec<String> {
    let printed = run(&format!("{defs}\nfn main() {{ print({call}); }}"));
    let returned = run(&format!("{defs}\nfn main() {{ return {call}; }}"));
    let value = match want {
        Want::Int(i) => Some((i.to_string(), Norm::Int(i))),
        Want::Bool(b) => Some((b.to_string(), Norm::Bool(b))),
        Want::Error(..) => None,
    };
    let at = format!("`{call}` with `{defs}`");

    let mut wrong = Vec::new();
    for (engine, got) in [
        ("interpreter", &printed.interpreter),
        ("portable", &printed.portable),
    ] {
        let ok = match (got, &value, want) {
            (StackOutcome::Ok { output, .. }, Some((text, _)), _) => *output == format!("{text}\n"),
            (StackOutcome::Err(e), None, Want::Error(vm, _)) => e.contains(vm),
            _ => false,
        };
        if !ok {
            wrong.push(format!("{at}: {engine} got {got:?}, expected {want:?}"));
        }
    }

    let fast = &returned.fastvm;
    let ok = match (fast, &value, want) {
        (FastOutcome::Finished(Some(got)), Some((_, expected)), _) => got == expected,
        (FastOutcome::Err(e), None, Want::Error(_, fast)) => e.contains(fast),
        _ => false,
    };
    if !ok {
        wrong.push(format!("{at}: fastvm got {fast:?}, expected {want:?}"));
    }

    for report in [&printed, &returned] {
        for divergence in &report.divergences {
            wrong.push(format!("{at}: {divergence}"));
        }
    }
    wrong
}

fn check_all(cases: &[Case]) {
    let wrong: Vec<String> = cases.iter().flat_map(check).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// One bit per place a value is used as a condition: `if`, `while`, `!`, and
/// both sides of `&&` and `||`.
const CONTEXTS: &str = "fn calc(a: any) {
    let m = 0;
    if a { m = m + 1; }
    while a { m = m + 2; break; }
    if !a { m = m + 4; }
    if a && true { m = m + 8; }
    if true && a { m = m + 16; }
    if a || false { m = m + 32; }
    if false || a { m = m + 64; }
    return m;
}
fn inf(h: any) { return h * 10.0; }
fn nan(h: any) { return inf(h) - inf(h); }";

const TRUTHY: Want = Want::Int(1 + 2 + 8 + 16 + 32 + 64);
const FALSY: Want = Want::Int(4);

fn check_values(values: &[&str], want: Want) {
    let calls: Vec<String> = values.iter().map(|v| format!("calc({v})")).collect();
    let cases: Vec<Case> = calls.iter().map(|c| (CONTEXTS, c.as_str(), want)).collect();
    check_all(&cases);
}

#[test]
fn falsy_values() {
    check_values(&["false", "null", "0", "0.0", "-0.0", "\"\"", "[]"], FALSY);
}

/// NaN is truthy: it is not equal to `0.0`.
#[test]
fn truthy_values() {
    check_values(
        &[
            "true",
            "1",
            "-1",
            "0.5",
            "inf(1e308)",
            "nan(1e308)",
            "\"0\"",
            "\" \"",
            "\"false\"",
            "[0]",
            "[null]",
            "[[]]",
            "{\"k\": 0}",
        ],
        TRUTHY,
    );
}

#[test]
fn the_computed_nan_is_nan() {
    let defs = "fn inf(h: any) { return h * 10.0; }
fn nan(h: any) { let n = inf(h) - inf(h); return n != n; }";
    check_all(&[(defs, "nan(1e308)", Want::Bool(true))]);
}

#[test]
#[ignore = "#842: FastVM treats an empty map `{}` as truthy; interpreter and PortableVm as falsy"]
fn empty_map_is_falsy() {
    check_values(&["{}"], FALSY);
}

/// `while` re-tests the value on every pass.
#[test]
fn while_counts_down_to_zero() {
    let defs =
        "fn calc(a: any) { let i = a; let n = 0; while i { i = i - 1; n = n + 1; } return n; }";
    check_all(&[
        (defs, "calc(3)", Want::Int(3)),
        (defs, "calc(0)", Want::Int(0)),
    ]);
}

/// The type checker refuses a condition whose type it knows is not `bool`;
/// only an `any` value reaches the run-time rule above.
#[test]
fn statically_non_bool_conditions_are_compile_errors() {
    for (body, message) in [
        ("if 5 { }", "If condition must be bool, found int"),
        ("if 0.0 { }", "If condition must be bool, found float"),
        ("if \"\" { }", "If condition must be bool, found string"),
        ("if null { }", "If condition must be bool, found null"),
        ("if [] { }", "If condition must be bool, found array"),
        ("while 0 { }", "While condition must be bool, found int"),
        (
            "let x = 5; if x { }",
            "If condition must be bool, found int",
        ),
        // Today an `any` annotation on a `let` does not hide the initializer's type.
        (
            "let x: any = 5; if x { }",
            "If condition must be bool, found int",
        ),
        (
            "print(1 && 2);",
            "Logical operator && requires bool operands",
        ),
        (
            "print(true || 2);",
            "Logical operator || requires bool operands",
        ),
        ("print(1 and 2);", "requires bool operands"),
    ] {
        let source = format!("fn main() {{ {body} }}");
        let error = differential_run(&source).expect_err(&source);
        assert!(error.contains(message), "{source}: {error}");
    }
}

/// `!` takes any type, unlike `if`, `&&` and `||`.
#[test]
fn not_accepts_a_statically_non_bool_operand() {
    check_all(&[
        ("", "!5", Want::Bool(false)),
        ("", "!0", Want::Bool(true)),
        ("", "!\"\"", Want::Bool(true)),
        ("", "!null", Want::Bool(true)),
    ]);
}

/// `&&`, `||`, `!` and their word forms return a `bool`, never an operand.
#[test]
fn logical_operators_return_bool() {
    const AND: &str = "fn f(a: any, b: any) { return a && b; }";
    const OR: &str = "fn f(a: any, b: any) { return a || b; }";
    const NOT: &str = "fn f(a: any) { return !a; }";
    const WORD_AND: &str = "fn f(a: any, b: any) { return a and b; }";
    const WORD_OR: &str = "fn f(a: any, b: any) { return a or b; }";
    const WORD_NOT: &str = "fn f(a: any) { return not a; }";
    check_all(&[
        (AND, "f([1], 2)", Want::Bool(true)),
        (AND, "f(1, \"\")", Want::Bool(false)),
        (AND, "f(null, 2)", Want::Bool(false)),
        (OR, "f(\"x\", 2)", Want::Bool(true)),
        (OR, "f(0, 7)", Want::Bool(true)),
        (OR, "f(0, \"\")", Want::Bool(false)),
        (NOT, "f([])", Want::Bool(true)),
        (NOT, "f(\"0\")", Want::Bool(false)),
        (WORD_AND, "f(1, 2)", Want::Bool(true)),
        (WORD_OR, "f(0, null)", Want::Bool(false)),
        (WORD_NOT, "f(0)", Want::Bool(true)),
    ]);
}

/// The right side counts its own evaluations in an array passed to it.
#[test]
fn right_side_runs_only_when_left_does_not_decide() {
    const BUMP: &str = "fn bump(c: any) { c[0] = c[0] + 1; return true; }\n";
    let and = format!("{BUMP}fn f(a: any) {{ let c = [0]; let x = a && bump(c); return c[0]; }}");
    let or = format!("{BUMP}fn f(a: any) {{ let c = [0]; let x = a || bump(c); return c[0]; }}");
    let word_and =
        format!("{BUMP}fn f(a: any) {{ let c = [0]; let x = a and bump(c); return c[0]; }}");
    let word_or =
        format!("{BUMP}fn f(a: any) {{ let c = [0]; let x = a or bump(c); return c[0]; }}");
    let in_if = format!("{BUMP}fn f(a: any) {{ let c = [0]; if a && bump(c) {{ }} return c[0]; }}");
    // The left side of `||` is true twice, then false once.
    let in_while = format!(
        "{BUMP}fn f(a: any) {{ let c = [0]; let i = a; while i > 0 || bump(c) && false {{ i = i - 1; }} return c[0]; }}"
    );
    check_all(&[
        (&and, "f(false)", Want::Int(0)),
        (&and, "f(0)", Want::Int(0)),
        (&and, "f(\"\")", Want::Int(0)),
        (&and, "f([])", Want::Int(0)),
        (&and, "f(true)", Want::Int(1)),
        (&and, "f(\"0\")", Want::Int(1)),
        (&or, "f(true)", Want::Int(0)),
        (&or, "f(1)", Want::Int(0)),
        (&or, "f(\"0\")", Want::Int(0)),
        (&or, "f(false)", Want::Int(1)),
        (&or, "f(null)", Want::Int(1)),
        (&word_and, "f(false)", Want::Int(0)),
        (&word_and, "f(true)", Want::Int(1)),
        (&word_or, "f(true)", Want::Int(0)),
        (&word_or, "f(false)", Want::Int(1)),
        (&in_if, "f(false)", Want::Int(0)),
        (&in_if, "f(true)", Want::Int(1)),
        (&in_while, "f(2)", Want::Int(1)),
    ]);
}

#[test]
fn a_skipped_right_side_cannot_fail() {
    const DIV: &str = "fn boom(z: any) { return 1 / z; }\n";
    const OOB: &str = "fn boom(x: any) { return x[9]; }\n";
    let and = "fn f(a: any, z: any) { return a && boom(z); }";
    let or = "fn f(a: any, z: any) { return a || boom(z); }";
    let div_and = format!("{DIV}{and}");
    let div_or = format!("{DIV}{or}");
    let oob_and = format!("{OOB}{and}");
    let oob_or = format!("{OOB}{or}");
    let div_error = Want::Error("division by zero", "DivisionByZero");
    let oob_error = Want::Error("index out of range", "ArrayBounds");
    check_all(&[
        (&div_and, "f(false, 0)", Want::Bool(false)),
        (&div_and, "f(true, 0)", div_error),
        (&div_or, "f(true, 0)", Want::Bool(true)),
        (&div_or, "f(false, 0)", div_error),
        (&oob_and, "f(false, [1])", Want::Bool(false)),
        (&oob_and, "f(true, [1])", oob_error),
        (&oob_or, "f(true, [1])", Want::Bool(true)),
        (&oob_or, "f(false, [1])", oob_error),
    ]);
}

/// Each case gives a different answer under the other grouping.
#[test]
fn precedence_and_nesting() {
    const OR_AND: &str = "fn f(a: any, b: any, c: any) { return a || b && c; }";
    const AND_OR: &str = "fn f(a: any, b: any, c: any) { return a && b || c; }";
    const NOT_AND: &str = "fn f(a: any, b: any) { return !a && b; }";
    const NOT_EQ: &str = "fn f(a: any, b: any) { return !a == b; }";
    const CMP: &str = "fn f(a: any, b: any, c: any) { return a == b && b < c; }";
    const NESTED: &str = "fn f(a: any, b: any, c: any) { return !(a && (b || !c)); }";
    check_all(&[
        // `(a || b) && c` would be false.
        (OR_AND, "f(true, false, false)", Want::Bool(true)),
        // `a && (b || c)` would be false.
        (AND_OR, "f(false, false, true)", Want::Bool(true)),
        // `!(a && b)` would be true.
        (NOT_AND, "f(false, false)", Want::Bool(false)),
        // `!(a == b)` would be true.
        (NOT_EQ, "f(0, 5)", Want::Bool(false)),
        (CMP, "f(1, 1, 2)", Want::Bool(true)),
        (CMP, "f(1, 1, 0)", Want::Bool(false)),
        (NESTED, "f(1, 0, 0)", Want::Bool(false)),
        (NESTED, "f(1, 0, 1)", Want::Bool(true)),
    ]);
}

/// There is no Python-style chaining: comparisons group from the left.
#[test]
fn chained_comparisons_group_from_the_left() {
    const LT: &str = "fn f(a: any, b: any, c: any) { return a < b < c; }";
    const EQ: &str = "fn f(a: any, b: any, c: any) { return a == b == c; }";
    check_all(&[
        (
            LT,
            "f(1, 2, 3)",
            Want::Error("expected numeric, got bool", "TypeMismatch"),
        ),
        (EQ, "f(2, 2, 2)", Want::Bool(false)),
        (EQ, "f(1, 1, true)", Want::Bool(true)),
    ]);
    let source = "fn main() { print(1 < 2 < 3); }";
    let error = differential_run(source).expect_err(source);
    assert!(
        error.contains("Cannot compare types bool and int"),
        "{error}"
    );
}

#[test]
#[ignore = "#710: FastVM refuses m[k] on a map literal (got: record); the VMs return the value"]
fn map_literal_can_be_indexed() {
    check_all(&[(
        "fn f(m: any) { return m[\"n\"]; }",
        "f({\"n\": 7})",
        Want::Int(7),
    )]);
}
