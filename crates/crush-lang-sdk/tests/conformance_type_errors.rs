//! Operators and indexing on operands of the wrong or mixed type, run through
//! `differential_run`: does each case give a value or an error, and do the
//! engines agree? These pin today's behaviour; they are not a language spec.
//!
//! Coverage, stated plainly:
//!   * `differential_run` runs the interpreter, PortableVm and FastVM.
//!   * It does NOT run AOT (Rust or C) or the JIT: those report fields stay
//!     `None`, and `run` fails if the harness starts filling them in.
//!   * FastVM abstains on any capability call. `print` is one, so each case is
//!     run twice: a `print` form (stdout, interpreter and PortableVm) and a
//!     `return` form (FastVM's value). `math.power` is a capability call in
//!     both forms; FastVM's abstention is asserted, not ignored.
//!   * FastVM returns arrays as heap references, so their contents are checked
//!     by indexing and comparing inside the program.
//!   * For errors only the fact and a substring are asserted: the interpreter
//!     and PortableVm share message text, FastVM has its own variant names.
//!
//! Operands go through `any` parameters so the optimizer cannot fold the
//! operation under test.

#![cfg(feature = "native-plugins")]

use crush_lang_sdk::differential::{DiffReport, FastOutcome, Norm, StackOutcome, differential_run};

const SKIPPED: &str = "skipped (not run by differential_run): aot_rust, aot_c, jit";

#[derive(Debug, Clone, Copy)]
enum Want {
    Int(i64),
    Float(&'static str),
    Bool(bool),
    Str(&'static str),
    Null,
    /// The text `print` must produce; FastVM must finish with a reference.
    Array(&'static str),
    /// Every engine errors: a substring from the stack VMs, one from FastVM.
    Err(&'static str, &'static str),
    /// "expected numeric, got <type>" / `TypeMismatch`.
    NotNumeric(&'static str),
}

/// (expression over `a` and `b`, `a`, `b`, expected)
type Case = (&'static str, &'static str, &'static str, Want);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Engines {
    All,
    /// Interpreter and PortableVm only, for cases where FastVM differs.
    Stack,
}

fn run(source: &str) -> DiffReport {
    let report = differential_run(source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    assert!(
        report.aot_rust.is_none() && report.aot_c.is_none() && report.jit.is_none(),
        "differential_run now runs more engines; assert their results here"
    );
    report
}

/// Every way `case` differs from what it should do, one line each.
fn check(engines: Engines, case: &Case) -> Vec<String> {
    let (expr, a, b, want) = *case;
    let name = format!("`{expr}` with a = {a}, b = {b}");
    let def = format!("fn calc(a: any, b: any) {{ return {expr}; }}\n");
    let printed = run(&format!("{def}fn main() {{ print(calc({a}, {b})); }}"));
    let returned = run(&format!("{def}fn main() {{ return calc({a}, {b}); }}"));

    let (stdout, value) = match want {
        Want::Int(i) => (Some(i.to_string()), Some(Norm::Int(i))),
        Want::Float(f) => (Some(f.to_string()), Some(Norm::Float(f.to_string()))),
        Want::Bool(v) => (Some(v.to_string()), Some(Norm::Bool(v))),
        Want::Str(s) => (Some(s.to_string()), Some(Norm::Str(s.to_string()))),
        Want::Null => (Some("null".to_string()), Some(Norm::Null)),
        Want::Array(text) => (Some(text.to_string()), None),
        Want::Err(..) | Want::NotNumeric(_) => (None, None),
    };
    let (vm_error, fast_error) = match want {
        Want::Err(vm, fast) => (vm.to_string(), fast),
        Want::NotNumeric(t) => (format!("expected numeric, got {t}"), "TypeMismatch"),
        _ => (String::new(), ""),
    };

    let mut wrong = Vec::new();
    for (engine, got) in [
        ("interpreter", &printed.interpreter),
        ("portable", &printed.portable),
    ] {
        let ok = match (got, &stdout) {
            (StackOutcome::Ok { output, .. }, Some(text)) => *output == format!("{text}\n"),
            (StackOutcome::Err(e), None) => e.contains(&vm_error),
            _ => false,
        };
        if !ok {
            wrong.push(format!("{name}: {engine} got {got:?}, expected {want:?}"));
        }
    }

    if engines == Engines::Stack {
        return wrong;
    }

    let fast = &returned.fastvm;
    let ok = if expr.contains("math.") {
        matches!(fast, FastOutcome::Err(e) if e.contains("Capability"))
    } else {
        match (fast, &value, want) {
            (FastOutcome::Finished(Some(Norm::Other(r))), _, Want::Array(_)) => {
                r.starts_with("Ref(")
            }
            (FastOutcome::Finished(Some(got)), Some(expected), _) => got == expected,
            (FastOutcome::Err(e), None, Want::Err(..) | Want::NotNumeric(_)) => {
                e.contains(fast_error)
            }
            _ => false,
        }
    };
    if !ok {
        wrong.push(format!("{name}: fastvm got {fast:?}, expected {want:?}"));
    }

    for report in [&printed, &returned] {
        for divergence in &report.divergences {
            wrong.push(format!("{name}: {divergence}"));
        }
    }
    wrong
}

fn assert_cases(engines: Engines, cases: &[Case]) {
    let wrong: Vec<String> = cases.iter().flat_map(|c| check(engines, c)).collect();
    assert!(wrong.is_empty(), "{SKIPPED}\n{}", wrong.join("\n"));
}

fn check_all(cases: &[Case]) {
    assert_cases(Engines::All, cases);
}

const MAP: &str = "{\"a\": 1, \"b\": 2}";

/// `-`, `*`, `/` and `%` take numbers only. The error names the type of the
/// first non-numeric operand.
#[test]
fn arithmetic_other_than_add_rejects_non_numbers() {
    const OPERANDS: &[(&str, &str, &str)] = &[
        ("\"a\"", "1", "str"),
        ("1", "\"a\"", "str"),
        ("\"3\"", "1", "str"),
        ("\"a\"", "\"a\"", "str"),
        ("true", "1", "bool"),
        ("1", "true", "bool"),
        ("true", "true", "bool"),
        ("true", "1.5", "bool"),
        ("1.5", "\"a\"", "str"),
        ("null", "1", "null"),
        ("1", "null", "null"),
        ("null", "null", "null"),
        ("\"a\"", "null", "str"),
        ("null", "\"a\"", "null"),
        ("true", "\"a\"", "bool"),
        ("\"a\"", "true", "str"),
        ("[1, 2]", "[1, 2]", "array"),
        ("[1, 2]", "1", "array"),
        ("1", "[1, 2]", "array"),
        ("[1, 2]", "\"a\"", "array"),
        ("\"a\"", "[1, 2]", "str"),
        ("[1, 2]", "null", "array"),
        ("{\"a\": 1}", "{\"a\": 1}", "map"),
        ("{\"a\": 1}", "1", "map"),
        ("{\"a\": 1}", "\"a\"", "map"),
    ];
    let mut cases: Vec<Case> = Vec::new();
    for expr in ["a - b", "a * b", "a / b", "a % b"] {
        for &(a, b, t) in OPERANDS {
            cases.push((expr, a, b, Want::NotNumeric(t)));
        }
    }
    check_all(&cases);
}

/// `+` concatenates when either side is a string (whatever the other is) and
/// when both sides are arrays. Everything else non-numeric is an error.
#[test]
fn add_on_mixed_types() {
    use Want::{Array, NotNumeric, Str};
    const ADD: &str = "a + b";
    check_all(&[
        (ADD, "\"a\"", "1", Str("a1")),
        (ADD, "1", "\"a\"", Str("1a")),
        (ADD, "\"3\"", "1", Str("31")),
        (ADD, "\"a\"", "\"a\"", Str("aa")),
        (ADD, "\"a\"", "null", Str("anull")),
        (ADD, "null", "\"a\"", Str("nulla")),
        (ADD, "true", "\"a\"", Str("truea")),
        (ADD, "\"a\"", "true", Str("atrue")),
        (ADD, "1.5", "\"a\"", Str("1.5a")),
        (ADD, "[1, 2]", "\"a\"", Str("[1, 2]a")),
        (ADD, "\"a\"", "[1, 2]", Str("a[1, 2]")),
        (ADD, "{\"a\": 1}", "\"a\"", Str("{a: 1}a")),
        (ADD, "[1, 2]", "[1, 2]", Array("[1, 2, 1, 2]")),
        ("(a + b)[3]", "[1, 2]", "[3, 4]", Want::Int(4)),
        (
            "(a + b) == [1, 2, 3, 4]",
            "[1, 2]",
            "[3, 4]",
            Want::Bool(true),
        ),
        (ADD, "true", "1", NotNumeric("bool")),
        (ADD, "1", "true", NotNumeric("bool")),
        (ADD, "true", "true", NotNumeric("bool")),
        (ADD, "true", "1.5", NotNumeric("bool")),
        (ADD, "null", "1", NotNumeric("null")),
        (ADD, "1", "null", NotNumeric("null")),
        (ADD, "null", "null", NotNumeric("null")),
        (ADD, "[1, 2]", "1", NotNumeric("array")),
        (ADD, "1", "[1, 2]", NotNumeric("array")),
        (ADD, "[1, 2]", "null", NotNumeric("array")),
        (ADD, "{\"a\": 1}", "{\"a\": 1}", NotNumeric("map")),
        (ADD, "{\"a\": 1}", "1", NotNumeric("map")),
    ]);
}

/// Crush has no `**` operator; `math.power` is the way to raise to a power.
#[test]
fn power() {
    use Want::NotNumeric;
    const POW: &str = "math.power(a, b)";
    let source = "fn calc(a: any, b: any) { return a ** b; }\nfn main() { return calc(2, 3); }";
    assert!(differential_run(source).is_err(), "`**` now compiles");
    check_all(&[
        (POW, "2", "3", Want::Int(8)),
        (POW, "\"a\"", "1", NotNumeric("str")),
        (POW, "1", "\"a\"", NotNumeric("str")),
        (POW, "true", "1", NotNumeric("bool")),
        (POW, "null", "1", NotNumeric("null")),
        (POW, "[1]", "1", NotNumeric("array")),
    ]);
}

/// `<`, `>`, `<=` and `>=` take two numbers or two strings.
#[test]
fn ordering_rejects_other_types() {
    const OPERANDS: &[(&str, &str, &str)] = &[
        ("\"a\"", "1", "str"),
        ("1", "\"a\"", "str"),
        ("\"1\"", "1", "str"),
        ("1", "\"1\"", "str"),
        ("null", "false", "null"),
        ("false", "null", "bool"),
        ("null", "null", "null"),
        ("null", "1", "null"),
        ("[]", "null", "array"),
        ("[]", "[]", "array"),
        ("[1, 2]", "[1, 2]", "array"),
        ("[1, 2]", "1", "array"),
        ("{\"a\": 1}", "{\"a\": 1}", "map"),
        ("{\"a\": 1}", "1", "map"),
        ("true", "1", "bool"),
        ("true", "1.5", "bool"),
        ("true", "true", "bool"),
        ("false", "true", "bool"),
    ];
    let mut cases: Vec<Case> = Vec::new();
    for expr in ["a < b", "a > b", "a <= b", "a >= b"] {
        for &(a, b, t) in OPERANDS {
            cases.push((expr, a, b, Want::NotNumeric(t)));
        }
    }
    check_all(&cases);
}

/// Strings order by code point, not by number or locale.
#[test]
fn string_ordering_is_by_code_point() {
    use Want::Bool;
    check_all(&[
        ("a < b", "\"a\"", "\"b\"", Bool(true)),
        ("a < b", "\"B\"", "\"a\"", Bool(true)),
        ("a < b", "\"10\"", "\"9\"", Bool(true)),
        ("a < b", "\"ab\"", "\"abc\"", Bool(true)),
        ("a < b", "\"z\"", "\"é\"", Bool(true)),
        ("a < b", "\"a\"", "\"a\"", Bool(false)),
        ("a > b", "\"a\"", "\"a\"", Bool(false)),
        ("a <= b", "\"a\"", "\"a\"", Bool(true)),
        ("a >= b", "\"a\"", "\"a\"", Bool(true)),
    ]);
}

/// `==` and `!=` never error. Only int and float compare across types;
/// arrays and maps compare by content.
#[test]
fn equality_across_types() {
    const PAIRS: &[(&str, &str, bool)] = &[
        ("1", "\"1\"", false),
        ("\"1\"", "1", false),
        ("\"a\"", "1", false),
        ("\"a\"", "\"a\"", true),
        ("1", "1.0", true),
        ("true", "1", false),
        ("true", "1.0", false),
        ("true", "1.5", false),
        ("0", "false", false),
        ("true", "true", true),
        ("false", "true", false),
        ("null", "false", false),
        ("false", "null", false),
        ("null", "null", true),
        ("null", "1", false),
        ("\"\"", "null", false),
        ("[]", "null", false),
        ("[]", "[]", true),
        ("[1, 2]", "[1, 2]", true),
        ("[1, 2]", "[1, 3]", false),
        ("[1, 2]", "[1, 2, 3]", false),
        ("[[1]]", "[[1]]", true),
        ("[1, 2]", "1", false),
        ("{\"a\": 1}", "{\"a\": 1}", true),
        ("{\"a\": 1}", "{\"a\": 2}", false),
        ("{\"a\": 1}", "1", false),
    ];
    let mut cases: Vec<Case> = Vec::new();
    for &(a, b, equal) in PAIRS {
        cases.push(("a == b", a, b, Want::Bool(equal)));
        cases.push(("a != b", a, b, Want::Bool(!equal)));
    }
    check_all(&cases);
}

#[test]
fn unary_minus() {
    use Want::{Float, Int, NotNumeric};
    check_all(&[
        ("-a", "1", "0", Int(-1)),
        ("-a", "1.5", "0", Float("-1.5")),
        ("-a", "\"a\"", "0", NotNumeric("str")),
        ("-a", "\"3\"", "0", NotNumeric("str")),
        ("-a", "true", "0", NotNumeric("bool")),
        ("-a", "false", "0", NotNumeric("bool")),
        ("-a", "null", "0", NotNumeric("null")),
        ("-a", "[]", "0", NotNumeric("array")),
        ("-a", "[1, 2]", "0", NotNumeric("array")),
        ("-a", "{\"a\": 1}", "0", NotNumeric("map")),
    ]);
}

/// `!`, `&&` and `||` accept any type and use its truthiness.
#[test]
fn logic_uses_truthiness() {
    use Want::Bool;
    check_all(&[
        ("!a", "0", "0", Bool(true)),
        ("!a", "1", "0", Bool(false)),
        ("!a", "0.0", "0", Bool(true)),
        ("!a", "1.5", "0", Bool(false)),
        ("!a", "\"\"", "0", Bool(true)),
        ("!a", "\"a\"", "0", Bool(false)),
        ("!a", "\"3\"", "0", Bool(false)),
        ("!a", "true", "0", Bool(false)),
        ("!a", "false", "0", Bool(true)),
        ("!a", "null", "0", Bool(true)),
        ("!a", "[]", "0", Bool(true)),
        ("!a", "[1, 2]", "0", Bool(false)),
        ("!a", "{\"a\": 1}", "0", Bool(false)),
        ("a && b", "1", "1", Bool(true)),
        ("a && b", "true", "1", Bool(true)),
        ("a && b", "\"a\"", "1", Bool(true)),
        ("a && b", "null", "1", Bool(false)),
        ("a || b", "1", "1", Bool(true)),
        ("a || b", "true", "1", Bool(true)),
        ("a || b", "\"a\"", "1", Bool(true)),
        ("a || b", "null", "1", Bool(true)),
    ]);
}

/// Negative indices count from the end; past either end is an error.
#[test]
fn array_and_string_indexing() {
    use Want::{Bool, Err, Int, Str};
    const RANGE: &str = "index out of range";
    const BOUNDS: &str = "ArrayBounds";
    check_all(&[
        ("a[b]", "[1]", "-1", Int(1)),
        ("a[b]", "[1, 2]", "-2", Int(1)),
        ("a[b]", "[1, 2]", "2", Err(RANGE, BOUNDS)),
        ("a[b]", "[1, 2]", "5", Err(RANGE, BOUNDS)),
        ("a[b]", "[1, 2]", "-3", Err(RANGE, BOUNDS)),
        ("a[b]", "[]", "0", Err(RANGE, BOUNDS)),
        ("a[b]", "[]", "-1", Err(RANGE, BOUNDS)),
        ("a[b]", "\"ab\"", "9", Err(RANGE, BOUNDS)),
        ("a[b]", "\"\"", "0", Err(RANGE, BOUNDS)),
        ("a[b] == \"a\"", "\"ab\"", "0", Bool(true)),
        ("a[b] + \"x\"", "\"ab\"", "0", Str("ax")),
        ("a[b] < \"b\"", "\"ab\"", "0", Bool(true)),
    ]);
}

/// What a string index returns, by character, on the stack VMs. FastVM hands
/// a heap string back to the host as a reference (like an array), so its value
/// is checked inside the program by `string_index_compares_on_every_engine`.
#[test]
fn string_indexing_values_on_stack_vms() {
    assert_cases(Engines::Stack, &string_index_values());
}

fn string_index_values() -> [Case; 4] {
    use Want::Str;
    [
        ("a[b]", "\"ab\"", "0", Str("a")),
        ("a[b]", "\"ab\"", "-1", Str("b")),
        ("a[b]", "\"é!\"", "0", Str("é")),
        ("a[b]", "\"é!\"", "1", Str("!")),
    ]
}

#[test]
fn string_index_compares_on_every_engine() {
    use Want::Bool;
    check_all(&[
        ("a[b] == \"a\"", "\"ab\"", "0", Bool(true)),
        ("a[b] == \"b\"", "\"ab\"", "-1", Bool(true)),
        ("a[b] == \"é\"", "\"é!\"", "0", Bool(true)),
        ("a[b] == \"!\"", "\"é!\"", "1", Bool(true)),
    ]);
}

#[test]
fn index_type_errors() {
    use Want::Err;
    const NOT_INDEXABLE: &str = "expected array, map, or string, got";
    const BAD: &str = "array index must be int";
    check_all(&[
        ("a[b]", "1", "0", Err(NOT_INDEXABLE, "TypeError")),
        ("a[b]", "1.5", "0", Err(NOT_INDEXABLE, "TypeError")),
        ("a[b]", "null", "0", Err(NOT_INDEXABLE, "TypeError")),
        ("a[b]", "true", "0", Err(NOT_INDEXABLE, "TypeError")),
        ("a[b]", "[1, 2]", "\"0\"", Err(BAD, "BadIndex")),
        ("a[b]", "[1, 2]", "1.0", Err(BAD, "BadIndex")),
        ("a[b]", "[1, 2]", "true", Err(BAD, "BadIndex")),
        ("a[b]", "[1, 2]", "null", Err(BAD, "BadIndex")),
    ]);
}

/// A missing key is an error through `[]` but `null` through `.`.
#[test]
fn map_member_access() {
    check_all(&[
        ("a.a", MAP, "0", Want::Int(1)),
        ("a.z", MAP, "0", Want::Null),
    ]);
}

/// FastVM rejects every `map[key]` (see `map_indexing_on_fastvm`), so its
/// errors here would prove nothing: stack VMs only.
#[test]
fn map_indexing_on_stack_vms() {
    use Want::{Bool, Err, Int};
    const ABSENT: &str = "absent key";
    assert_cases(
        Engines::Stack,
        &[
            ("a[b]", MAP, "\"a\"", Int(1)),
            ("a[b] == 1", MAP, "\"a\"", Bool(true)),
            ("a[b]", MAP, "\"z\"", Err(ABSENT, "")),
            ("a[b]", "{}", "\"a\"", Err(ABSENT, "")),
            ("a[b]", MAP, "0", Err("expected string key, got int", "")),
        ],
    );
}

#[test]
#[ignore = "#710: FastVM rejects map[key] with a TypeError (got \"record\")"]
fn map_indexing_on_fastvm() {
    check_all(&[
        ("a[b]", MAP, "\"a\"", Want::Int(1)),
        ("a[b] == 1", MAP, "\"a\"", Want::Bool(true)),
    ]);
}

#[test]
fn not_of_empty_map_on_stack_vms() {
    assert_cases(Engines::Stack, &[("!a", "{}", "0", Want::Bool(true))]);
}

#[test]
#[ignore = "#842: !{} is true on the stack VMs and false on FastVM"]
fn not_of_empty_map_on_fastvm() {
    check_all(&[("!a", "{}", "0", Want::Bool(true))]);
}
