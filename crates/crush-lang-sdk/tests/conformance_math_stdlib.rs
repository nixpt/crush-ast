//! Edge cases of the `math.*` functions, checked against results worked out by
//! hand from integer arithmetic and IEEE 754 (the transcendental constants are
//! those of Python's `math` module).
//!
//! Coverage, stated plainly:
//!   * Apart from `math.power`, these functions are stdlib host capabilities.
//!     `differential_run` registers no stdlib, so each case drives the
//!     interpreter and PortableVm with the stdlib capabilities.
//!   * FastVM abstains on capability calls. Each case runs `differential_run`
//!     too and asserts that abstention.
//!   * AOT (Rust and C) and the JIT are NOT run.
//!
//! Operands go through `any` parameters so the optimizer cannot fold the
//! operation under test. The result is read as `print` text, which tells an
//! int (`1`) from a float (`1.0`).

#![cfg(all(feature = "native-plugins", feature = "stdlib"))]

use crush_lang_sdk::compile::compile_crush_source;
use crush_lang_sdk::differential::{FastOutcome, differential_run};
use crush_lang_sdk::{HostCapsBuilder, Runtime};
use crush_vm::PortableVm;

const SKIPPED: &str = "skipped (not run): fastvm (abstains on capabilities), aot_rust, aot_c, jit";

const MIN: &str = "(0 - 9223372036854775807) - 1";
const MAX: &str = "9223372036854775807";
const NAN: &str = "0.0 * (1e308 * 10.0)";
const INF: &str = "1e308 * 10.0";
const NINF: &str = "1e308 * -10.0";

#[derive(Debug, Clone, Copy)]
enum Want {
    /// The text `print` must produce.
    Text(&'static str),
    /// A zero of either sign.
    AnyZero,
    /// An error containing this text.
    Error(&'static str),
}
use Want::{AnyZero, Error, Text};

/// (expression over `a` and `b`, `a`, `b`, expected)
type Case = (&'static str, &'static str, &'static str, Want);

/// Every way `case` differs from what it should do, one line each.
fn check(&(expr, a, b, want): &Case) -> Vec<String> {
    let source = format!(
        "fn calc(a: any, b: any) {{ return {expr}; }}\nfn main() {{ print(calc({a}, {b})); }}"
    );
    let name = format!("{expr} [a={a}, b={b}]");
    let mut wrong = Vec::new();

    let report = differential_run(&source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    assert!(
        report.aot_rust.is_none() && report.aot_c.is_none() && report.jit.is_none(),
        "differential_run now runs more engines; assert their results here"
    );
    if !matches!(&report.fastvm, FastOutcome::Err(e) if e.contains("Capability")) {
        wrong.push(format!(
            "{name}: fastvm no longer abstains: {:?}",
            report.fastvm
        ));
    }
    wrong.extend(report.divergences.iter().map(|d| format!("{name}: {d}")));

    let program = compile_crush_source(&source).unwrap_or_else(|e| panic!("{source}\n{e}"));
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
            (Ok(output), Text(text)) => *output == format!("{text}\n"),
            (Ok(output), AnyZero) => output == "0.0\n" || output == "-0.0\n",
            (Err(e), Error(text)) => e.contains(text),
            _ => false,
        };
        if !ok {
            wrong.push(format!("{name}: {engine} got {got:?}, expected {want:?}"));
        }
    }
    wrong
}

fn check_all(cases: &[Case]) {
    let wrong: Vec<String> = cases.iter().flat_map(check).collect();
    assert!(wrong.is_empty(), "{SKIPPED}\n{}", wrong.join("\n"));
}

#[test]
fn abs() {
    const ABS: &str = "math.abs(a)";
    check_all(&[
        // Pins today's behaviour; open question: should int arguments stay
        // ints? The result is a float, so i64::MIN gives 2^63 (exact, no
        // wrap). An int-returning abs would have to report overflow here.
        (ABS, MIN, "0", Text("9223372036854775808.0")),
        (ABS, "-5", "0", Text("5.0")),
        (ABS, "0", "0", Text("0.0")),
        (ABS, "-0.0", "0", Text("0.0")),
        (ABS, "-2.5", "0", Text("2.5")),
        (ABS, NAN, "0", Text("NaN")),
        (ABS, NINF, "0", Text("inf")),
    ]);
}

/// Pins today's behaviour; open question: should floor / ceil / trunc / round
/// return an int? Today the result is always a float, so no size of argument
/// overflows, and NaN and the infinities pass through.
#[test]
fn rounding_functions_return_floats() {
    const FLOOR: &str = "math.floor(a)";
    const CEIL: &str = "math.ceil(a)";
    const TRUNC: &str = "math.trunc(a)";
    const ROUND: &str = "math.round(a)";
    const TWO_53: &str = "9007199254740992.0";
    const TWO_63: &str = "9223372036854775808.0";
    check_all(&[
        (FLOOR, "5", "0", Text("5.0")),
        (FLOOR, "-2.5", "0", Text("-3.0")),
        (CEIL, "-2.5", "0", Text("-2.0")),
        (TRUNC, "-2.5", "0", Text("-2.0")),
        (FLOOR, "2.5", "0", Text("2.0")),
        (CEIL, "2.5", "0", Text("3.0")),
        (TRUNC, "2.5", "0", Text("2.0")),
        // The sign of zero is kept.
        (FLOOR, "-0.0", "0", Text("-0.0")),
        (CEIL, "-0.5", "0", Text("-0.0")),
        (TRUNC, "-0.5", "0", Text("-0.0")),
        (FLOOR, MIN, "0", Text("-9223372036854775808.0")),
        (FLOOR, TWO_53, "0", Text(TWO_53)),
        (CEIL, TWO_63, "0", Text(TWO_63)),
        (TRUNC, TWO_63, "0", Text(TWO_63)),
        (ROUND, TWO_63, "0", Text(TWO_63)),
        (FLOOR, NAN, "0", Text("NaN")),
        (CEIL, INF, "0", Text("inf")),
        (TRUNC, NINF, "0", Text("-inf")),
        (ROUND, NAN, "0", Text("NaN")),
        (ROUND, INF, "0", Text("inf")),
    ]);
}

/// Pins today's behaviour; open question: the tie rule of `math.round`. It is
/// half away from zero (Rust `f64::round`), not half to even (Python `round`).
#[test]
fn round_ties_go_away_from_zero() {
    const ROUND: &str = "math.round(a)";
    check_all(&[
        (ROUND, "0.5", "0", Text("1.0")),
        (ROUND, "1.5", "0", Text("2.0")),
        (ROUND, "2.5", "0", Text("3.0")),
        (ROUND, "-0.5", "0", Text("-1.0")),
        (ROUND, "-1.5", "0", Text("-2.0")),
        (ROUND, "-2.5", "0", Text("-3.0")),
        // The largest f64 below one half is not a tie.
        (ROUND, "0.49999999999999994", "0", Text("0.0")),
        // Above 2^52 every f64 is whole and must not move.
        (ROUND, "4503599627370497.0", "0", Text("4503599627370497.0")),
    ]);
}

#[test]
fn min_and_max() {
    const LO: &str = "math.min(a, b)";
    const HI: &str = "math.max(a, b)";
    check_all(&[
        // Pins today's behaviour; open question: the return type. It is a
        // float even when both arguments, or the one chosen, are ints.
        (LO, "2", "1", Text("1.0")),
        (HI, "2", "1", Text("2.0")),
        (LO, "1", "2.5", Text("1.0")),
        (HI, "1", "2.5", Text("2.5")),
        (LO, "4", "0.5", Text("0.5")),
        (HI, "4", "0.5", Text("4.0")),
        (LO, NINF, "1", Text("-inf")),
        (HI, INF, "1", Text("inf")),
        // Pins today's behaviour; open question: NaN. A single NaN is ignored
        // (IEEE minNum / maxNum), where many languages return NaN.
        (LO, NAN, "1.0", Text("1.0")),
        (LO, "1.0", NAN, Text("1.0")),
        (HI, NAN, "1.0", Text("1.0")),
        (HI, "1.0", NAN, Text("1.0")),
        (LO, NAN, NAN, Text("NaN")),
        (HI, NAN, NAN, Text("NaN")),
        // Open question: which zero wins. Rust leaves it unspecified for
        // `f64::min` / `f64::max`, so only "a zero" is asserted.
        (LO, "-0.0", "0.0", AnyZero),
        (LO, "0.0", "-0.0", AnyZero),
        (HI, "-0.0", "0.0", AnyZero),
        (HI, "0.0", "-0.0", AnyZero),
        (LO, "1", "0", Text("0.0")),
        ("math.min(a)", "1", "0", Error("takes 2 arg(s), got 1")),
    ]);
}

#[test]
fn sqrt() {
    const SQRT: &str = "math.sqrt(a)";
    check_all(&[
        (SQRT, "4", "0", Text("2.0")),
        (SQRT, "2", "0", Text("1.4142135623730951")),
        // Pins today's behaviour; open question: NaN or an error for a
        // negative argument.
        (SQRT, "-1.0", "0", Text("NaN")),
        (SQRT, "-1", "0", Text("NaN")),
        (SQRT, "-0.0", "0", Text("-0.0")),
        (SQRT, INF, "0", Text("inf")),
        (SQRT, NINF, "0", Text("NaN")),
        (SQRT, NAN, "0", Text("NaN")),
    ]);
}

/// Pins today's behaviour; open question: the logarithm of zero or of a
/// negative number gives IEEE -inf or NaN, not an error.
#[test]
fn logarithms() {
    const LN: &str = "math.log(a)";
    const LOG10: &str = "math.log10(a)";
    check_all(&[
        (LN, "1", "0", Text("0.0")),
        (LOG10, "1", "0", Text("0.0")),
        (LOG10, "100", "0", Text("2.0")),
        (LOG10, "1000", "0", Text("3.0")),
        (LN, "0", "0", Text("-inf")),
        (LN, "-0.0", "0", Text("-inf")),
        (LOG10, "0", "0", Text("-inf")),
        (LN, "-1", "0", Text("NaN")),
        (LOG10, "-1", "0", Text("NaN")),
        (LN, INF, "0", Text("inf")),
        (LN, NAN, "0", Text("NaN")),
    ]);
}

/// Pins today's behaviour; open question: `math.exp` overflows to inf, where
/// int arithmetic reports an error.
#[test]
fn exp() {
    const EXP: &str = "math.exp(a)";
    check_all(&[
        (EXP, "0", "0", Text("1.0")),
        (EXP, "1", "0", Text("2.718281828459045")),
        (EXP, "710.0", "0", Text("inf")),
        (EXP, MAX, "0", Text("inf")),
        (EXP, "-1000.0", "0", Text("0.0")),
        (EXP, NINF, "0", Text("0.0")),
        (EXP, NAN, "0", Text("NaN")),
    ]);
}

#[test]
fn is_nan_and_is_inf() {
    const IS_NAN: &str = "math.is_nan(a)";
    const IS_INF: &str = "math.is_inf(a)";
    check_all(&[
        (IS_NAN, "0", "0", Text("false")),
        (IS_NAN, MAX, "0", Text("false")),
        (IS_NAN, NAN, "0", Text("true")),
        (IS_NAN, INF, "0", Text("false")),
        (IS_INF, "0", "0", Text("false")),
        (IS_INF, MIN, "0", Text("false")),
        (IS_INF, INF, "0", Text("true")),
        (IS_INF, NINF, "0", Text("true")),
        (IS_INF, NAN, "0", Text("false")),
        (IS_NAN, "\"3\"", "0", Error("expected number, got str")),
        (IS_INF, "null", "0", Error("expected number, got null")),
    ]);
}

/// Pins today's behaviour; open question: should a numeric string be accepted?
/// `is_nan`, `is_inf` and `math.power` reject it, the float functions parse it.
#[test]
fn argument_types() {
    check_all(&[
        ("math.abs(a)", "\"-3\"", "0", Text("3.0")),
        ("math.min(a, b)", "\"3\"", "4", Text("3.0")),
        ("math.abs(a)", "true", "0", Error("expected number")),
        ("math.floor(a)", "null", "0", Error("expected number")),
        ("math.power(a, b)", "\"3\"", "1", Error("expected numeric")),
    ]);
}

/// The expected values are IEEE 754 / C `atan2`, as Python's `math.atan2`.
#[test]
fn atan2_signed_zeros() {
    const ATAN2: &str = "math.atan2(a, b)";
    check_all(&[
        (ATAN2, "0.0", "0.0", Text("0.0")),
        (ATAN2, "-0.0", "0.0", Text("-0.0")),
        (ATAN2, "0.0", "-0.0", Text("3.141592653589793")),
        (ATAN2, "-0.0", "-0.0", Text("-3.141592653589793")),
        (ATAN2, "0.0", "-1.0", Text("3.141592653589793")),
        (ATAN2, "-0.0", "-1.0", Text("-3.141592653589793")),
        (ATAN2, "1", "1", Text("0.7853981633974483")),
        (ATAN2, INF, INF, Text("0.7853981633974483")),
        (ATAN2, NAN, "1.0", Text("NaN")),
    ]);
}

#[test]
fn pi_is_a_function() {
    check_all(&[("math.pi()", "0", "0", Text("3.141592653589793"))]);
    // Pins today's behaviour; open question: should `math.pi` be a constant?
    let error = differential_run("fn main() { print(math.pi); }").expect_err("compiles now");
    assert!(error.contains("Undefined variable: math"), "{error}");
}

/// Both names are real and they are different functions.
///
/// Pins today's behaviour; open question: should there be two? `math.pow` is
/// always float; `math.power` is exact for ints and reports overflow and a
/// zero base with a negative exponent.
#[test]
fn pow_and_power() {
    const POW: &str = "math.pow(a, b)";
    const POWER: &str = "math.power(a, b)";
    check_all(&[
        (POW, "2", "10", Text("1024.0")),
        (POWER, "2", "10", Text("1024")),
        // 3^35 = 50031545098999707 is above 2^55, where f64 steps by 8: only
        // the int path can hold it, the float result is the nearest step.
        (POWER, "3", "35", Text("50031545098999707")),
        (POW, "3", "35", Text("50031545098999704.0")),
        (POW, "3", "40", Text("12157665459056928768.0")),
        (POWER, "3", "40", Error("arithmetic overflow")),
        (POW, "0", "-1", Text("inf")),
        (POWER, "0", "-1", Error("division by zero")),
        (POW, "-0.0", "-1.0", Text("-inf")),
        (POWER, "-0.0", "-1.0", Text("-inf")),
        (POW, "4", "0.5", Text("2.0")),
        (POWER, "4", "0.5", Text("2.0")),
        (POW, NAN, "0", Text("1.0")),
        (POWER, NAN, "0", Text("1.0")),
    ]);
}

/// An int argument is converted to f64 first, so above 2^53 the answer is a
/// different number. 9007199254740993 is 2^53 + 1.
#[test]
#[ignore = "#797: math.abs/floor/ceil/round/trunc change int arguments above 2^53"]
fn unary_functions_keep_large_ints() {
    const N: &str = "9007199254740993";
    check_all(&[
        ("math.abs(a)", "-9007199254740993", "0", Text(N)),
        ("math.floor(a)", N, "0", Text(N)),
        ("math.ceil(a)", N, "0", Text(N)),
        ("math.round(a)", N, "0", Text(N)),
        ("math.trunc(a)", N, "0", Text(N)),
    ]);
}

#[test]
#[ignore = "#797: math.min/max return a rounded value for int arguments above 2^53"]
fn min_and_max_keep_large_ints() {
    const N: &str = "9007199254740993";
    check_all(&[
        ("math.max(a, b)", N, "9007199254740992", Text(N)),
        ("math.min(a, b)", N, "9007199254740994", Text(N)),
        ("math.max(a, b)", MAX, "0", Text(MAX)),
    ]);
}
