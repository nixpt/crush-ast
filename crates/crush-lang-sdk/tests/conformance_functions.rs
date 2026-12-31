//! How functions behave (recursion, returns, arguments, scope, function values
//! and closures), run through `differential_run`. These pin today's behaviour;
//! they are not a language spec.
//!
//! Coverage, stated plainly:
//!   * `differential_run` runs the interpreter, PortableVm and FastVM.
//!   * It does NOT run AOT (Rust or C) or the JIT: those report fields stay
//!     `None`, and `run` fails if the harness starts filling them in.
//!   * FastVM abstains on any capability call. `print` is one, so each case is
//!     run twice: a `print` form (stdout, interpreter and PortableVm) and a
//!     `return` form (FastVM's value).
//!   * FastVM does not run function values or closures (CRUSH-251). Those cases
//!     check the stack VMs' output and that FastVM refuses the program.
//!   * For errors only the fact and a substring are asserted.

#![cfg(feature = "native-plugins")]

use crush_lang_sdk::differential::{DiffReport, FastOutcome, Norm, StackOutcome, differential_run};

const SKIPPED: &str = "skipped (not run by differential_run): aot_rust, aot_c, jit";

#[derive(Debug, Clone, Copy)]
enum Want {
    Int(i64),
    Bool(bool),
    Null,
}

impl Want {
    fn text(self) -> String {
        match self {
            Want::Int(i) => i.to_string(),
            Want::Bool(b) => b.to_string(),
            Want::Null => "null".to_string(),
        }
    }

    fn norm(self) -> Norm {
        match self {
            Want::Int(i) => Norm::Int(i),
            Want::Bool(b) => Norm::Bool(b),
            Want::Null => Norm::Null,
        }
    }
}

/// (top-level definitions, expression `main` evaluates, expected)
type Case = (&'static str, &'static str, Want);

fn run(source: &str) -> DiffReport {
    let report = differential_run(source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    assert!(
        report.aot_rust.is_none() && report.aot_c.is_none() && report.jit.is_none(),
        "differential_run now runs more engines; assert their results here"
    );
    report
}

fn forms(defs: &str, expr: &str) -> (DiffReport, DiffReport) {
    (
        run(&format!("{defs}\nfn main() {{ print({expr}); }}")),
        run(&format!("{defs}\nfn main() {{ return {expr}; }}")),
    )
}

/// The interpreter and PortableVm print `text`.
fn assert_stack_vms_print(printed: &DiffReport, text: &str) {
    for (engine, got) in [
        ("interpreter", &printed.interpreter),
        ("portable", &printed.portable),
    ] {
        assert!(
            matches!(got, StackOutcome::Ok { output, .. } if *output == format!("{text}\n")),
            "{}\n{engine} got {got:?}, expected {text}\n{SKIPPED}",
            printed.source
        );
    }
}

/// Every engine gives the expected value.
fn check_all(cases: &[Case]) {
    for &(defs, expr, want) in cases {
        let (printed, returned) = forms(defs, expr);
        assert_stack_vms_print(&printed, &want.text());
        assert_eq!(
            returned.fastvm,
            FastOutcome::Finished(Some(want.norm())),
            "fastvm: {}\n{SKIPPED}",
            returned.source
        );
        for report in [&printed, &returned] {
            assert!(
                !report.diverged(),
                "{}\n{:?}",
                report.source,
                report.divergences
            );
        }
    }
}

/// The stack VMs give the expected value; FastVM refuses the opcode.
fn check_closures(cases: &[Case]) {
    for &(defs, expr, want) in cases {
        let (printed, returned) = forms(defs, expr);
        assert_stack_vms_print(&printed, &want.text());
        assert!(
            matches!(&returned.fastvm, FastOutcome::Err(e) if e.contains("Unknown opcode")),
            "FastVM now runs this; move it to check_all: {}\n{:?}",
            returned.source,
            returned.fastvm
        );
    }
}

fn assert_compile_error(source: &str, needle: &str) {
    let error = differential_run(source)
        .err()
        .unwrap_or_else(|| panic!("now compiles:\n{source}"));
    assert!(error.contains(needle), "{source}\n{error}");
}

// ── recursion ──────────────────────────────────────────────────────────────

const FACT: &str = "fn fact(n) { if n <= 1 { return 1 } return n * fact(n - 1) }";
const FIB: &str = "fn fib(n) { if n < 2 { return n } return fib(n - 1) + fib(n - 2) }";
const EVEN_ODD: &str = "fn even(n) { if n == 0 { return true } return odd(n - 1) }
fn odd(n) { if n == 0 { return false } return even(n - 1) }";
const DEPTH: &str = "fn d(n) { if n == 0 { return 0 } return 1 + d(n - 1) }";
const FOREVER: &str = "fn f(n) { return f(n + 1) }";

#[test]
fn recursion() {
    check_all(&[
        (FACT, "fact(0)", Want::Int(1)),
        (FACT, "fact(10)", Want::Int(3_628_800)),
        (FACT, "fact(20)", Want::Int(2_432_902_008_176_640_000)),
        (FIB, "fib(0)", Want::Int(0)),
        (FIB, "fib(1)", Want::Int(1)),
        (FIB, "fib(15)", Want::Int(610)),
        (EVEN_ODD, "even(10)", Want::Bool(true)),
        (EVEN_ODD, "odd(10)", Want::Bool(false)),
        (EVEN_ODD, "even(254)", Want::Bool(true)),
        (DEPTH, "d(254)", Want::Int(254)),
    ]);
}

/// Each call has its own locals.
#[test]
fn recursive_calls_do_not_share_locals() {
    check_all(&[(
        "fn f(n) { let mine = n  let rest = 0  if n > 0 { rest = f(n - 1) }
  return rest * 10 + mine }",
        "f(5)",
        Want::Int(12_345),
    )]);
}

/// Runaway recursion ends in a clean refusal on every engine, never a host
/// crash. The stack VMs stop at the call depth quota (256 by default), which
/// `try` does not catch.
#[test]
fn unbounded_recursion_is_refused() {
    const CAUGHT: &str = "fn g() { try { f(0) } catch e { return 1 } return 2 }";
    let caught = format!("{FOREVER}\n{CAUGHT}");
    for (defs, expr) in [
        (FOREVER, "f(0)"),
        (caught.as_str(), "g()"),
        (DEPTH, "d(100000)"),
    ] {
        let (printed, returned) = forms(defs, expr);
        for got in [&printed.interpreter, &printed.portable] {
            assert!(
                matches!(got, StackOutcome::Err(e) if e.contains("call depth quota exceeded (256)")),
                "{expr}: {got:?}"
            );
        }
        assert_eq!(returned.fastvm, FastOutcome::BudgetExhausted, "{expr}");
    }
}

/// The deepest call the stack VMs accept from `main` is 255 frames.
#[test]
fn call_depth_quota_on_stack_vms() {
    let (printed, _) = forms(DEPTH, "d(255)");
    for got in [&printed.interpreter, &printed.portable] {
        assert!(
            matches!(got, StackOutcome::Err(e) if e.contains("call depth quota")),
            "{got:?}"
        );
    }
}

// ── returns ────────────────────────────────────────────────────────────────

#[test]
fn early_return_leaves_every_enclosing_block() {
    check_all(&[
        (
            "fn run() { let i = 0  while i < 10 { let j = 0
  while j < 10 { if i * 10 + j == 23 { return i * 100 + j }  j = j + 1 }
  i = i + 1 }  return -1 }",
            "run()",
            Want::Int(203),
        ),
        (
            "fn run() { for i in [1, 2, 3] { for j in [10, 20] {
  if i == 2 && j == 20 { return i * j } } }  return -1 }",
            "run()",
            Want::Int(40),
        ),
        (
            "fn run() { let i = 0  while true { i = i + 1  if i == 5 { return i } } }",
            "run()",
            Want::Int(5),
        ),
        (
            "fn run() { try { return 1 } catch e { return 2 }  return 3 }",
            "run()",
            Want::Int(1),
        ),
        ("fn run() { return 1  return 2 }", "run()", Want::Int(1)),
    ]);
}

/// Falling off the end gives `null`. A trailing expression is not returned.
#[test]
fn a_function_without_a_returned_value_gives_null() {
    check_all(&[
        ("fn run() { let x = 1 }", "run()", Want::Null),
        ("fn run() { 42 }", "run()", Want::Null),
        ("fn run() { return }", "run()", Want::Null),
        ("fn run() { let x = 1 }", "run() == null", Want::Bool(true)),
    ]);
}

#[test]
#[ignore = "#628: comparing a maybe-null return value with null is a compile error"]
fn a_maybe_null_return_compares_with_null() {
    check_all(&[(
        "fn f(x) { if x { return 1 } }",
        "f(false) == null",
        Want::Bool(true),
    )]);
}

// ── declarations and calls the compiler rejects ────────────────────────────

#[test]
fn wrong_argument_count_is_a_compile_error() {
    const ADD: &str = "fn add(a, b) { return a + b }";
    assert_compile_error(
        &format!("{ADD}\nfn main() {{ return add(1) }}"),
        "Function 'add' expects 2 arguments, found 1",
    );
    assert_compile_error(
        &format!("{ADD}\nfn main() {{ return add(1, 2, 3) }}"),
        "Function 'add' expects 2 arguments, found 3",
    );
    assert_compile_error(
        "fn one() { return 1 }\nfn main() { return one(5) }",
        "Function 'one' expects 0 arguments, found 1",
    );
    assert_compile_error(
        "fn main() { return nosuch(1) }",
        "Undefined function: nosuch",
    );
}

#[test]
fn unsupported_function_forms_are_compile_errors() {
    // No default parameter values.
    assert_compile_error(
        "fn add(a, b = 2) { return a + b }\nfn main() { return add(1) }",
        "Expected ) but found `=`",
    );
    // No named functions inside functions.
    assert_compile_error(
        "fn main() { fn inner(x) { return x + 1 }  return inner(1) }",
        "unexpected token in expression: `fn`",
    );
}

/// A function sees neither top-level `let`s nor its caller's locals.
#[test]
fn a_function_body_sees_only_its_own_names() {
    assert_compile_error(
        "let g = 5\nfn f() { return g }\nfn main() { return f() }",
        "Undefined variable: g",
    );
    assert_compile_error(
        "fn f() { return y }\nfn main() { let y = 1  return f() }",
        "Undefined variable: y",
    );
}

// ── arguments ──────────────────────────────────────────────────────────────

#[test]
fn arguments_bind_in_order() {
    check_all(&[("fn sub(a, b) { return a - b }", "sub(10, 3)", Want::Int(7))]);
}

#[test]
#[ignore = "#830: call arguments are evaluated right to left"]
fn arguments_are_evaluated_left_to_right() {
    check_all(&[(
        "fn note(log, v) { log.push(v)  return v }
fn pair(a, b) { return 0 }
fn run() { let log = []  pair(note(log, 1), note(log, 2))  return log[0] }",
        "run()",
        Want::Int(1),
    )]);
}

/// Numbers, strings and bools are copies; reassigning any parameter leaves the
/// caller's variable alone.
#[test]
fn reassigning_a_parameter_does_not_reach_the_caller() {
    check_all(&[
        (
            "fn m(n) { n = n + 1  return n }
fn run() { let n = 5  let r = m(n)  return n * 100 + r }",
            "run()",
            Want::Int(506),
        ),
        (
            "fn m(s) { s = s + \"x\" }
fn run() { let s = \"a\"  m(s)  return s == \"a\" }",
            "run()",
            Want::Bool(true),
        ),
        (
            "fn m(b) { b = !b }\nfn run() { let b = true  m(b)  return b }",
            "run()",
            Want::Bool(true),
        ),
        (
            "fn m(a) { a = [5]  a[0] = 6 }
fn run() { let a = [1]  m(a)  return a[0] }",
            "run()",
            Want::Int(1),
        ),
    ]);
}

/// Arrays, maps and structs are shared with the callee.
#[test]
fn mutating_a_collection_argument_reaches_the_caller() {
    check_all(&[
        (
            "fn m(a) { a[0] = 99 }\nfn run() { let a = [1, 2]  m(a)  return a[0] }",
            "run()",
            Want::Int(99),
        ),
        (
            "fn m(a) { a.push(3) }\nfn run() { let a = [1, 2]  m(a)  return len(a) }",
            "run()",
            Want::Int(3),
        ),
        (
            "fn m(a) { a[0][0] = 99 }\nfn run() { let a = [[1]]  m(a)  return a[0][0] }",
            "run()",
            Want::Int(99),
        ),
        (
            "fn m(o) { o.k = 99 }\nfn run() { let o = {\"k\": 1}  m(o)  return o.k }",
            "run()",
            Want::Int(99),
        ),
        (
            "fn m(o) { o.z = 5 }\nfn run() { let o = {\"k\": 1}  m(o)  return o.z }",
            "run()",
            Want::Int(5),
        ),
        (
            "struct P { k: int }\nfn m(o) { o.k = 99 }
fn run() { let o = P { k: 1 }  m(o)  return o.k }",
            "run()",
            Want::Int(99),
        ),
        (
            "fn id(a) { return a }
fn run() { let a = [1]  let b = id(a)  b[0] = 5  return a[0] }",
            "run()",
            Want::Int(5),
        ),
        (
            "fn mk() { return [0] }
fn run() { let a = mk()  let b = mk()  a[0] = 1  return b[0] }",
            "run()",
            Want::Int(0),
        ),
    ]);
}

#[test]
#[ignore = "#809: FastVM drops m[k] = v on a map literal, so the caller sees the old value"]
fn indexed_map_write_in_a_callee_reaches_the_caller() {
    check_all(&[(
        "fn m(o) { o[\"k\"] = 99 }\nfn run() { let o = {\"k\": 1}  m(o)  return o.k }",
        "run()",
        Want::Int(99),
    )]);
}

// ── scope ──────────────────────────────────────────────────────────────────

#[test]
fn assignment_in_a_block_writes_the_outer_variable() {
    check_all(&[
        (
            "fn run() { let x = 1  if true { x = 2 }  return x }",
            "run()",
            Want::Int(2),
        ),
        (
            "fn run() { let x = 1  let x = 2  return x }",
            "run()",
            Want::Int(2),
        ),
        (
            "fn run() { let i = 0  while i < 3 { i = i + 1 }  return i }",
            "run()",
            Want::Int(3),
        ),
        (
            "fn f() { return 1 }\nfn run() { let f = 5  return f }",
            "run()",
            Want::Int(5),
        ),
    ]);
}

#[test]
fn names_declared_in_a_block_or_loop_end_with_it() {
    for (body, name) in [
        ("if true { let y = 2 }  return y", "y"),
        (
            "let i = 0  while i < 3 { let t = i  i = i + 1 }  return t",
            "t",
        ),
        ("for i in [7, 8, 9] { }  return i", "i"),
        ("for i in range(0, 3) { }  return i", "i"),
    ] {
        assert_compile_error(
            &format!("fn main() {{ {body} }}"),
            &format!("Undefined variable: {name}"),
        );
    }
}

#[test]
#[ignore = "#634: a `let` in a block overwrites the outer variable of the same name"]
fn a_let_in_a_block_does_not_change_the_outer_variable() {
    check_all(&[
        (
            "fn run() { let x = 1  if true { let x = 2 }  return x }",
            "run()",
            Want::Int(1),
        ),
        (
            "fn run() { let x = 1  let i = 0
  while i < 1 { let x = 2  i = i + 1 }  return x }",
            "run()",
            Want::Int(1),
        ),
        (
            "fn f(x) { if true { let x = 9 }  return x }",
            "f(1)",
            Want::Int(1),
        ),
    ]);
}

#[test]
#[ignore = "#634: a `for` variable overwrites the outer variable of the same name"]
fn a_loop_variable_does_not_change_the_outer_variable() {
    check_all(&[(
        "fn run() { let x = 1  for x in [7, 8] { }  return x }",
        "run()",
        Want::Int(1),
    )]);
}

// ── function values ────────────────────────────────────────────────────────

const DBL: &str = "fn dbl(x) { return x * 2 }";

#[test]
fn functions_are_values() {
    check_closures(&[
        (
            "fn dbl(x) { return x * 2 }\nfn apply(f, v) { return f(v) }",
            "apply(dbl, 21)",
            Want::Int(42),
        ),
        (
            "fn dbl(x) { return x * 2 }\nfn pick() { return dbl }
fn run() { let f = pick()  return f(4) }",
            "run()",
            Want::Int(8),
        ),
        (
            "fn dbl(x) { return x * 2 }\nfn run() { let a = [dbl]  return a[0](4) }",
            "run()",
            Want::Int(8),
        ),
        (
            "fn run() { let f = |x| x + 1  return f(1) }",
            "run()",
            Want::Int(2),
        ),
    ]);
    assert_compile_error(
        &format!("{DBL}\nfn main() {{ return dbl(1, 2) }}"),
        "Function 'dbl' expects 1 arguments, found 2",
    );
}

// ── closures ───────────────────────────────────────────────────────────────

/// A captured variable is shared, not copied: each side sees the other's writes.
#[test]
fn closures_capture_locals_by_reference() {
    check_closures(&[
        (
            "fn run() { let k = 1  let f = || k  k = 2  return f() }",
            "run()",
            Want::Int(2),
        ),
        (
            "fn run() { let k = 1  let f = || { k = 5 }  f()  return k }",
            "run()",
            Want::Int(5),
        ),
        (
            "fn run(a) { let f = || a  a = a + 1  return f() }",
            "run(1)",
            Want::Int(2),
        ),
        (
            "fn run() { let a = [1]  let f = || a[0]  a = [2]  return f() }",
            "run()",
            Want::Int(2),
        ),
    ]);
}

#[test]
fn each_call_gets_its_own_captured_variables() {
    check_closures(&[
        (
            "fn mk(a) { return |b| a + b }\nfn run() { let f = mk(3)  return f(4) }",
            "run()",
            Want::Int(7),
        ),
        (
            "fn mk() { let c = 0  return || { c = c + 1  return c } }
fn run() { let a = mk()  let b = mk()  a()  a()  return a() * 10 + b() }",
            "run()",
            Want::Int(31),
        ),
    ]);
}

/// All closures made in a `for` share its one loop variable; a `let` in a loop
/// body is a new variable each time round.
#[test]
fn closures_made_in_a_loop() {
    check_closures(&[
        (
            "fn run() { let fs = []  for i in [1, 2, 3] { fs.push(|| i) }
  let f = fs[0]  let g = fs[2]  return f() * 10 + g() }",
            "run()",
            Want::Int(33),
        ),
        (
            "fn run() { let fs = []  let i = 0
  while i < 3 { let j = i  fs.push(|| j)  i = i + 1 }
  let f = fs[0]  let g = fs[2]  return f() * 10 + g() }",
            "run()",
            Want::Int(2),
        ),
    ]);
}
