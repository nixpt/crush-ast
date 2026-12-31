//! Numeric edge cases, run through `differential_run` and checked against
//! hand-computed i64 / f64 results, so engines that are uniformly wrong fail too.
//!
//! Coverage, stated plainly:
//!   * `differential_run` runs the interpreter, PortableVm and FastVM.
//!   * It does NOT run AOT (Rust or C) or the JIT: those report fields stay
//!     `None`. Every failure message names them, and a test fails if the
//!     harness starts filling them in, so that the new results get asserted.
//!   * FastVM abstains on any capability call. `print` is one, so each case is
//!     run twice: a `print` form (stdout, interpreter and PortableVm) and a
//!     `return` form (FastVM's value). `math.*` cases are capability calls in
//!     both forms; FastVM's abstention is asserted, not ignored.
//!   * The harness registers no stdlib capabilities, so the `conv.*` cases
//!     drive the interpreter and PortableVm directly, without FastVM.
//!
//! Operands go through `any` parameters so the optimizer cannot fold the
//! operation under test. Crush source has no `**` or `//`; `math.power` and
//! `math.floordiv` / `math.floormod` are used.

#![cfg(feature = "native-plugins")]

use crush_lang_sdk::differential::{DiffReport, FastOutcome, Norm, StackOutcome, differential_run};

const SKIPPED: &str = "skipped (not run by differential_run): aot_rust, aot_c, jit";

const MAX: &str = "9223372036854775807";
const MIN: &str = "(0 - 9223372036854775807) - 1";

#[derive(Debug, Clone, Copy)]
enum Want {
    Int(i64),
    /// The value, and the text `print` must produce for it.
    Float(f64, &'static str),
    Bool(bool),
    Str(&'static str),
    Overflow,
    DivZero,
}

/// (name, expression over `a` and `b`, `a`, `b`, expected)
type Case = (&'static str, &'static str, &'static str, &'static str, Want);

fn run(source: &str) -> DiffReport {
    let report = differential_run(source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    assert!(
        report.aot_rust.is_none() && report.aot_c.is_none() && report.jit.is_none(),
        "differential_run now runs more engines; assert their results here"
    );
    report
}

/// Every way `case` differs from what it should do, one line each.
fn check(case: &Case) -> Vec<String> {
    let (name, expr, a, b, want) = *case;
    let def = format!("fn calc(a: any, b: any) {{ return {expr}; }}\n");
    let printed = run(&format!("{def}fn main() {{ print(calc({a}, {b})); }}"));
    let returned = run(&format!("{def}fn main() {{ return calc({a}, {b}); }}"));

    let (stdout, value, vm_error, fast_error) = match want {
        Want::Int(i) => (Some(i.to_string()), Some(Norm::Int(i)), "", ""),
        Want::Float(f, text) => (
            Some(text.to_string()),
            Some(Norm::Float(format!("{f:?}"))),
            "",
            "",
        ),
        Want::Bool(v) => (Some(v.to_string()), Some(Norm::Bool(v)), "", ""),
        Want::Str(s) => (Some(s.to_string()), Some(Norm::Str(s.to_string())), "", ""),
        Want::Overflow => (None, None, "arithmetic overflow", "ArithmeticOverflow"),
        Want::DivZero => (None, None, "division by zero", "DivisionByZero"),
    };

    let mut wrong = Vec::new();
    for (engine, got) in [
        ("interpreter", &printed.interpreter),
        ("portable", &printed.portable),
    ] {
        let ok = match (got, &stdout) {
            (StackOutcome::Ok { output, .. }, Some(text)) => *output == format!("{text}\n"),
            (StackOutcome::Err(e), None) => e.contains(vm_error),
            _ => false,
        };
        if !ok {
            wrong.push(format!("{name}: {engine} got {got:?}, expected {want:?}"));
        }
    }

    let fast = &returned.fastvm;
    let ok = if expr.contains("math.") {
        matches!(fast, FastOutcome::Err(e) if e.contains("Capability"))
    } else {
        match (fast, &value) {
            (FastOutcome::Finished(Some(got)), Some(expected)) => got == expected,
            (FastOutcome::Err(e), None) => e.contains(fast_error),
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

fn check_all(cases: &[Case]) {
    let wrong: Vec<String> = cases.iter().flat_map(check).collect();
    assert!(wrong.is_empty(), "{SKIPPED}\n{}", wrong.join("\n"));
}

#[test]
fn i64_limits() {
    use Want::{Int, Overflow};
    check_all(&[
        ("MAX", "a", MAX, "0", Int(i64::MAX)),
        ("MIN", "a", MIN, "0", Int(i64::MIN)),
        ("MIN+MAX", "a + b", MIN, MAX, Int(-1)),
        ("MAX+1", "a + b", MAX, "1", Overflow),
        ("MIN-1", "a - b", MIN, "1", Overflow),
        ("MAX*2", "a * b", MAX, "2", Overflow),
        ("MIN/-1", "a / b", MIN, "-1", Overflow),
        ("MIN%-1", "a % b", MIN, "-1", Overflow),
        ("-MIN", "-a", MIN, "0", Overflow),
        ("-MAX", "-a", MAX, "0", Int(-i64::MAX)),
        ("MIN/3", "a / b", MIN, "3", Int(-3_074_457_345_618_258_602)),
        ("MIN%3", "a % b", MIN, "3", Int(-2)),
    ]);
}

#[test]
fn powers_and_shifts() {
    use Want::{DivZero, Float, Int, Overflow};
    check_all(&[
        ("2**62", "math.power(a, b)", "2", "62", Int(1 << 62)),
        ("2**63", "math.power(a, b)", "2", "63", Overflow),
        ("(-2)**63", "math.power(a, b)", "-2", "63", Int(i64::MIN)),
        ("2**-1", "math.power(a, b)", "2", "-1", Float(0.5, "0.5")),
        ("0**-1", "math.power(a, b)", "0", "-1", DivZero),
        // A float base takes the float path: IEEE infinity, not an error.
        // Pins today's behaviour; #787 asks for one rule.
        (
            "0.0**-1",
            "math.power(a, b)",
            "0.0",
            "-1",
            Float(f64::INFINITY, "inf"),
        ),
        ("1<<62", "a << b", "1", "62", Int(1 << 62)),
        ("1<<63", "a << b", "1", "63", Overflow),
        ("-1<<63", "a << b", "-1", "63", Int(i64::MIN)),
        ("1<<64", "a << b", "1", "64", Overflow),
        ("MIN>>63", "a >> b", MIN, "63", Int(-1)),
    ]);
}

/// The JIT holds ints in 48 bits and f64 is exact only up to 2^53; the
/// engines run here must be exact across both boundaries.
#[test]
fn around_2_pow_47_48_and_53() {
    use Want::Int;
    check_all(&[
        ("2^47-1", "a", "140737488355327", "0", Int((1 << 47) - 1)),
        ("(2^47-1)+1", "a + b", "140737488355327", "1", Int(1 << 47)),
        ("2^47*2", "a * b", "140737488355328", "2", Int(1 << 48)),
        (
            "-2^47-1",
            "a - b",
            "-140737488355328",
            "1",
            Int(-(1 << 47) - 1),
        ),
        ("2^48", "a", "281474976710656", "0", Int(1 << 48)),
        (
            "2^53+1",
            "a + b",
            "9007199254740992",
            "1",
            Int((1 << 53) + 1),
        ),
    ]);
}

#[test]
fn truncating_division_and_remainder() {
    use Want::{Float, Int};
    check_all(&[
        ("7/2", "a / b", "7", "2", Int(3)),
        ("-7/2", "a / b", "-7", "2", Int(-3)),
        ("7/-2", "a / b", "7", "-2", Int(-3)),
        ("-7/-2", "a / b", "-7", "-2", Int(3)),
        ("7%2", "a % b", "7", "2", Int(1)),
        ("-7%2", "a % b", "-7", "2", Int(-1)),
        ("7%-2", "a % b", "7", "-2", Int(1)),
        ("-7%-2", "a % b", "-7", "-2", Int(-1)),
        ("-7.0/2.0", "a / b", "-7.0", "2.0", Float(-3.5, "-3.5")),
        ("-7.0%2.0", "a % b", "-7.0", "2.0", Float(-1.0, "-1.0")),
        ("7.0%-2.0", "a % b", "7.0", "-2.0", Float(1.0, "1.0")),
    ]);
}

#[test]
fn floor_division_and_modulo() {
    use Want::{Float, Int, Overflow};
    const DIV: &str = "math.floordiv(a, b)";
    const MOD: &str = "math.floormod(a, b)";
    check_all(&[
        ("7//2", DIV, "7", "2", Int(3)),
        ("-7//2", DIV, "-7", "2", Int(-4)),
        ("7//-2", DIV, "7", "-2", Int(-4)),
        ("-7//-2", DIV, "-7", "-2", Int(3)),
        ("6//-3", DIV, "6", "-3", Int(-2)),
        ("7 mod 2", MOD, "7", "2", Int(1)),
        ("-7 mod 2", MOD, "-7", "2", Int(1)),
        ("7 mod -2", MOD, "7", "-2", Int(-1)),
        ("-7 mod -2", MOD, "-7", "-2", Int(-1)),
        ("6 mod -3", MOD, "6", "-3", Int(0)),
        ("MIN//-1", DIV, MIN, "-1", Overflow),
        ("MIN mod -1", MOD, MIN, "-1", Overflow),
        ("MIN//3", DIV, MIN, "3", Int(-3_074_457_345_618_258_603)),
        ("-7.0//2.0", DIV, "-7.0", "2.0", Float(-4.0, "-4.0")),
        ("-7.0 mod 2.0", MOD, "-7.0", "2.0", Float(1.0, "1.0")),
    ]);
}

/// `MIN mod 3` rebuilds the remainder as `a - b * q`, and `3 * q` is
/// `i64::MIN - 1`: a debug build panics.
#[test]
#[ignore = "#785: floormod overflows in b * q for i64::MIN mod 3"]
fn floormod_min_by_three() {
    check_all(&[("MIN mod 3", "math.floormod(a, b)", MIN, "3", Want::Int(1))]);
}

#[test]
fn zero_divisors() {
    use Want::DivZero;
    check_all(&[
        ("1/0", "a / b", "1", "0", DivZero),
        ("0/0", "a / b", "0", "0", DivZero),
        ("MIN/0", "a / b", MIN, "0", DivZero),
        ("1%0", "a % b", "1", "0", DivZero),
        ("1//0", "math.floordiv(a, b)", "1", "0", DivZero),
        ("1 mod 0", "math.floormod(a, b)", "1", "0", DivZero),
        ("1.0/0.0", "a / b", "1.0", "0.0", DivZero),
        ("1.0/int 0", "a / b", "1.0", "0", DivZero),
        ("1.0%0.0", "a % b", "1.0", "0.0", DivZero),
    ]);
}

#[test]
fn mixed_int_and_float() {
    use Want::{Bool, Float};
    check_all(&[
        ("2+3.5", "a + b", "2", "3.5", Float(5.5, "5.5")),
        (
            "MAX+1.0",
            "a + b",
            MAX,
            "1.0",
            Float(9_223_372_036_854_775_808.0, "9223372036854775808.0"),
        ),
        (
            "2^53==2.0^53",
            "a == b",
            "9007199254740992",
            "9007199254740992.0",
            Bool(true),
        ),
        // `==` is exact across int and float, so the +1 is not lost.
        (
            "2^53+1==2.0^53",
            "a == b",
            "9007199254740993",
            "9007199254740992.0",
            Bool(false),
        ),
        // Ordering still promotes the int to f64, so the +1 is lost here.
        (
            "2^53+1>2.0^53",
            "a > b",
            "9007199254740993",
            "9007199254740992.0",
            Bool(false),
        ),
        // Two ints stay exact.
        (
            "2^53+1==2^53",
            "a == b",
            "9007199254740993",
            "9007199254740992",
            Bool(false),
        ),
        (
            "2^53+1>2^53",
            "a > b",
            "9007199254740993",
            "9007199254740992",
            Bool(true),
        ),
    ]);
}

#[test]
fn float_printing() {
    use Want::{Bool, Float, Str};
    check_all(&[
        (
            "0.1+0.2",
            "a + b",
            "0.1",
            "0.2",
            Float(0.1 + 0.2, "0.30000000000000004"),
        ),
        (
            "1e21",
            "a",
            "1e21",
            "0",
            Float(1e21, "1000000000000000000000.0"),
        ),
        ("-0.0", "-a", "0.0", "0", Float(-0.0, "-0.0")),
        ("-0.0==0.0", "-a == a", "0.0", "0", Bool(true)),
        ("whole float", "a * b", "1.5", "2.0", Float(3.0, "3.0")),
        (
            "overflow to inf",
            "a * b",
            "1e308",
            "10.0",
            Float(f64::INFINITY, "inf"),
        ),
        (
            "-inf",
            "a * b",
            "1e308",
            "-10.0",
            Float(f64::NEG_INFINITY, "-inf"),
        ),
        ("string+fraction", "a + b", "\"x\"", "1.5", Str("x1.5")),
    ]);
}

#[test]
#[ignore = "#786: FastVM string concatenation renders a whole float as `3`, the VMs as `3.0`"]
fn string_plus_whole_float() {
    check_all(&[("string+3.0", "a + b", "\"x\"", "3.0", Want::Str("x3.0"))]);
}

/// `conv.*` needs the stdlib capabilities, which `differential_run` does not
/// register: interpreter and PortableVm only.
#[cfg(feature = "stdlib")]
mod conv {
    use crush_lang_sdk::{HostCapsBuilder, Runtime};
    use crush_vm::PortableVm;

    const SKIPPED: &str = "skipped (no stdlib in differential_run): fastvm, aot_rust, aot_c, jit";

    /// `print(expr)` must give `Ok(text)`, or an error containing `Err(text)`.
    fn check_all(cases: &[(&str, Result<&str, &str>)]) {
        let mut wrong = Vec::new();
        for &(expr, want) in cases {
            let source = format!("fn main() {{ print({expr}); }}");
            let program = crush_lang_sdk::compile::compile_crush_source(&source)
                .unwrap_or_else(|e| panic!("{source}\n{e}"));
            let caps = || HostCapsBuilder::new().stdlib(true).build();

            let interpreter = Runtime::new()
                .with_host_caps(caps())
                .run(&program)
                .map(|r| r.output)
                .map_err(|e| e.to_string());
            let mut vm = PortableVm::new(program.clone());
            vm.set_host_caps(caps());
            let portable = vm.run().map(|r| r.output).map_err(|e| e.to_string());

            for (engine, got) in [("interpreter", interpreter), ("portable", portable)] {
                let ok = match (&got, want) {
                    (Ok(output), Ok(text)) => *output == format!("{text}\n"),
                    (Err(e), Err(text)) => e.contains(text),
                    _ => false,
                };
                if !ok {
                    wrong.push(format!("{expr}: {engine} got {got:?}, expected {want:?}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{SKIPPED}\n{}", wrong.join("\n"));
    }

    /// Float to int is Rust's saturating cast: no overflow error, NaN is 0.
    #[test]
    fn to_int() {
        check_all(&[
            ("conv.to_int(-1.5)", Ok("-1")),
            ("conv.to_int(1.5)", Ok("1")),
            ("conv.to_int(1e19)", Ok("9223372036854775807")),
            ("conv.to_int(-1e19)", Ok("-9223372036854775808")),
            ("conv.to_int(conv.parse_float(\"NaN\"))", Ok("0")),
            (
                "conv.to_int(conv.parse_float(\"inf\"))",
                Ok("9223372036854775807"),
            ),
            ("conv.to_int(\"9223372036854775808\")", Ok("null")),
        ]);
    }

    #[test]
    fn parse_int_radix_edges() {
        check_all(&[
            ("conv.parse_int(\"11\", 2)", Ok("3")),
            ("conv.parse_int(\"ff\", 16)", Ok("255")),
            ("conv.parse_int(\"zz\", 36)", Ok("1295")),
            (
                "conv.parse_int(\"7fffffffffffffff\", 16)",
                Ok("9223372036854775807"),
            ),
            (
                "conv.parse_int(\"-8000000000000000\", 16)",
                Ok("-9223372036854775808"),
            ),
            ("conv.parse_int(\"8000000000000000\", 16)", Ok("null")),
            ("conv.parse_int(\"9223372036854775808\", 10)", Ok("null")),
            ("conv.parse_int(\"+5\", 10)", Ok("5")),
            ("conv.parse_int(\" 42 \", 10)", Ok("42")),
            ("conv.parse_int(\"2\", 2)", Ok("null")),
            ("conv.parse_int(\"\", 10)", Ok("null")),
            ("conv.parse_int(\"1\", 1)", Err("radix must be")),
            ("conv.parse_int(\"1\", 37)", Err("radix must be")),
        ]);
    }

    #[test]
    fn parse_float_special_values() {
        check_all(&[
            ("conv.parse_float(\"inf\")", Ok("inf")),
            ("conv.parse_float(\"-inf\")", Ok("-inf")),
            ("conv.parse_float(\"infinity\")", Ok("inf")),
            ("conv.parse_float(\"NaN\")", Ok("NaN")),
            ("conv.parse_float(\"1e400\")", Ok("inf")),
            ("conv.parse_float(\"abc\")", Ok("null")),
        ]);
    }
}
