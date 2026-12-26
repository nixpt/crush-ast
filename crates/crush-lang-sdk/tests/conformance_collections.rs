//! Arrays and maps at their edges, checked against values worked out by hand,
//! so engines that are uniformly wrong fail.
//!
//! Coverage, stated plainly:
//!   * `native` cases run on the interpreter, PortableVm and FastVM, and go
//!     through `differential_run` in a `print` and a `return` form.
//!   * `stack_only` cases run on the interpreter and PortableVm. They are the
//!     map cases where FastVM does not agree (see the ignored tests) and the
//!     cases that use a capability FastVM is not given here.
//!   * `stdlib` cases need the stdlib capabilities, which `differential_run`
//!     does not register: interpreter and PortableVm only.
//!   * AOT (Rust or C) and the JIT are NOT run.
//!
//! Operands go through `any` parameters so the optimizer cannot fold the
//! operation under test.
//!
//! Not repeated here: in-range and just-out-of-range index reads
//! (`tier1_index_reads.rs`), `has_key` / `map_get` (`map_probe_builtins.rs`),
//! mixed literals and basic `+` (`gh_issue_75_mixed_arrays_and_concat.rs`).

#![cfg(feature = "native-plugins")]

use std::sync::Arc;

use crush_lang_sdk::differential::{DiffReport, StackOutcome, differential_run};
use crush_vm::fastvm::{FastVM, FastYield, Hal, lower_program};
use crush_vm::memory::Object;
use crush_vm::vm::Value;
use crush_vm::{PortableVm, Quotas, RuntimeValue};

const SKIPPED: &str = "skipped (not run by differential_run): aot_rust, aot_c, jit";

#[derive(Debug, Clone, Copy)]
enum Want {
    Int(i64),
    Bool(bool),
    Str(&'static str),
    /// Every engine that runs the case must fail, with this in the message.
    Err(&'static str),
}

/// (name, body of `calc(a, b, c)`, `a`, `b`, `c`, expected)
type Case = (
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    &'static str,
    Want,
);

fn program(case: &Case, print: bool) -> String {
    let (_, body, a, b, c, _) = *case;
    let use_it = if print {
        format!("print(calc({a}, {b}, {c}));")
    } else {
        format!("return calc({a}, {b}, {c});")
    };
    format!("fn calc(a: any, b: any, c: any) {{ {body} }}\nfn main() {{ {use_it} }}")
}

fn printed_text(want: Want) -> Option<String> {
    match want {
        Want::Int(i) => Some(format!("{i}\n")),
        Want::Bool(v) => Some(format!("{v}\n")),
        Want::Str(s) => Some(format!("{s}\n")),
        Want::Err(_) => None,
    }
}

fn matches(got: &Result<String, String>, want: Want) -> bool {
    match (got, want) {
        (Ok(g), _) => printed_text(want).is_some_and(|w| format!("{g}\n") == w),
        (Err(e), Want::Err(part)) => e.contains(part),
        (Err(_), _) => false,
    }
}

#[derive(Debug)]
struct NoHal;
impl Hal for NoHal {}

fn shown(v: Option<&Value>) -> String {
    v.map_or_else(|| "null".into(), ToString::to_string)
}

fn fastvm(casm: &casm::Program) -> Result<String, String> {
    let lowered = lower_program(casm).map_err(|e| e.to_string())?;
    let mut vm = FastVM::new(lowered, vec![], Arc::new(NoHal));
    match vm.run(1_000_000) {
        FastYield::Finished(Some(RuntimeValue::Ref(p))) => match vm.arena.get(p) {
            Some(Object::Str(s)) => Ok(s.clone()),
            other => Err(format!("unexpected object: {other:?}")),
        },
        FastYield::Finished(Some(RuntimeValue::String(s))) => Ok(s),
        FastYield::Finished(Some(RuntimeValue::Int(i))) => Ok(i.to_string()),
        FastYield::Finished(Some(RuntimeValue::Bool(b))) => Ok(b.to_string()),
        FastYield::Finished(None | Some(RuntimeValue::Null)) => Ok("null".into()),
        FastYield::Error(e) => Err(e.to_string()),
        other => Err(format!("{other:?}")),
    }
}

/// The value `main` returns, read directly from each engine.
fn returned(source: &str, with_fast: bool) -> Vec<(&'static str, Result<String, String>)> {
    let casm =
        crush_frontend::compile_crush_source(source).unwrap_or_else(|e| panic!("{source}\n{e}"));
    let prog = crush_lang_sdk::compile::casm_to_vm(&casm).expect("casm_to_vm");
    let interpreter = crush_vm::run(&prog, &Quotas::default())
        .map(|r| shown(r.return_value.as_ref()))
        .map_err(|e| e.to_string());
    let portable = PortableVm::new(prog)
        .run()
        .map(|r| shown(r.return_value.as_ref().or(r.stack.last())))
        .map_err(|e| e.to_string());
    let mut got = vec![("interpreter", interpreter), ("portable", portable)];
    if with_fast {
        got.push(("fastvm", fastvm(&casm)));
    }
    got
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
fn check(case: &Case, with_fast: bool) -> Vec<String> {
    let (name, .., want) = *case;
    let mut wrong = Vec::new();

    for (engine, got) in returned(&program(case, false), with_fast) {
        if !matches(&got, want) {
            wrong.push(format!("{name}: {engine} got {got:?}, expected {want:?}"));
        }
    }

    let printed = run(&program(case, true));
    for (engine, got) in [
        ("interpreter", &printed.interpreter),
        ("portable", &printed.portable),
    ] {
        let ok = match (got, want) {
            (StackOutcome::Ok { output, .. }, _) => {
                printed_text(want).as_deref() == Some(output.as_str())
            }
            (StackOutcome::Err(e), Want::Err(part)) => e.contains(part),
            (StackOutcome::Err(_), _) => false,
        };
        if !ok {
            wrong.push(format!(
                "{name}: {engine} print got {got:?}, expected {want:?}"
            ));
        }
    }

    let returned = run(&program(case, false));
    for report in [&printed, &returned] {
        for divergence in &report.divergences {
            if with_fast || divergence.starts_with("interpreter vs portable") {
                wrong.push(format!("{name}: {divergence}"));
            }
        }
    }
    wrong
}

fn check_with(cases: &[Case], with_fast: bool) {
    let wrong: Vec<String> = cases.iter().flat_map(|c| check(c, with_fast)).collect();
    assert!(wrong.is_empty(), "{SKIPPED}\n{}", wrong.join("\n"));
}

fn native(cases: &[Case]) {
    check_with(cases, true);
}

fn stack_only(cases: &[Case]) {
    check_with(cases, false);
}

// ── array index edges ───────────────────────────────────────────────────────

const MIN: &str = "-9223372036854775807 - 1";
const MAX: &str = "9223372036854775807";
const ABC: &str = "[1, 2, 3]";

#[test]
fn reads_at_the_ends_of_i64() {
    use Want::Err;
    const GET: &str = "return a[b];";
    const ARR_GET: &str = "return arr_get(a, b);";
    const AT_MIN: &str = "array index out of range: -9223372036854775808 (len 3)";
    const AT_MAX: &str = "array index out of range: 9223372036854775807 (len 3)";
    native(&[
        ("[MIN]", GET, ABC, MIN, "0", Err(AT_MIN)),
        ("[MAX]", GET, ABC, MAX, "0", Err(AT_MAX)),
        (
            "[][-1]",
            GET,
            "[]",
            "-1",
            "0",
            Err("out of range: -1 (len 0)"),
        ),
    ]);
    stack_only(&[
        ("arr_get MIN", ARR_GET, ABC, MIN, "0", Err(AT_MIN)),
        ("arr_get MAX", ARR_GET, ABC, MAX, "0", Err(AT_MAX)),
    ]);
}

/// Write `c` at `a[b]`, then show the three elements as `x0 x1 x2` digits.
const SET: &str = "a[b] = c; return a[0] * 10000 + a[1] * 100 + a[2];";

#[test]
fn index_assignment_in_range() {
    use Want::Int;
    native(&[
        ("[0]=9", SET, ABC, "0", "9", Int(90203)),
        ("[len-1]=9", SET, ABC, "2", "9", Int(10209)),
        ("[-1]=9", SET, ABC, "-1", "9", Int(10209)),
        ("[-len]=9", SET, ABC, "-3", "9", Int(90203)),
        (
            "seen through an alias",
            "let x = a; x[b] = c; return a[0];",
            ABC,
            "0",
            "9",
            Int(9),
        ),
    ]);
}

#[test]
fn index_assignment_out_of_range() {
    use Want::{Err, Int};
    native(&[
        (
            "[len]=9",
            SET,
            ABC,
            "3",
            "9",
            Err("out of range: 3 (len 3)"),
        ),
        (
            "[-len-1]=9",
            SET,
            ABC,
            "-4",
            "9",
            Err("out of range: -4 (len 3)"),
        ),
        (
            "[MIN]=9",
            SET,
            ABC,
            MIN,
            "9",
            Err("out of range: -9223372036854775808"),
        ),
        (
            "[MAX]=9",
            SET,
            ABC,
            MAX,
            "9",
            Err("out of range: 9223372036854775807"),
        ),
        (
            "[][0]=9",
            SET,
            "[]",
            "0",
            "9",
            Err("out of range: 0 (len 0)"),
        ),
        (
            "[1.5]=9",
            SET,
            ABC,
            "1.5",
            "9",
            Err("array index must be int, got float"),
        ),
        (
            "[null]=9",
            SET,
            ABC,
            "null",
            "9",
            Err("array index must be int, got null"),
        ),
        // A refused write neither grows nor changes the array.
        (
            "unchanged after a refused write",
            "try { a[b] = c; } catch e { } return len(a) * 1000000 + a[0] * 10000 + a[1] * 100 + a[2];",
            ABC,
            "3",
            "9",
            Int(3010203),
        ),
    ]);
}

// ── len, push, pop ──────────────────────────────────────────────────────────

#[test]
fn len_of_empty_and_nested_arrays() {
    use Want::Int;
    native(&[
        ("len []", "return len(a);", "[]", "0", "0", Int(0)),
        ("len [[]]", "return len(a);", "[[]]", "0", "0", Int(1)),
        ("len [null]", "return len(a);", "[null]", "0", "0", Int(1)),
    ]);
}

#[test]
fn push_and_pop() {
    use Want::{Int, Str};
    native(&[
        (
            "pop [] is null",
            "return \"\" + a.pop();",
            "[]",
            "0",
            "0",
            Str("null"),
        ),
        (
            "len after pop []",
            "a.pop(); return len(a);",
            "[]",
            "0",
            "0",
            Int(0),
        ),
        (
            "pop takes the last",
            "return a.pop() * 10 + len(a);",
            ABC,
            "0",
            "0",
            Int(32),
        ),
        (
            "push to []",
            "a.push(b); return a[0] * 10 + len(a);",
            "[]",
            "7",
            "0",
            Int(71),
        ),
        (
            "push returns the same array",
            "let x = a.push(b); x[0] = 9; return a[0] * 10 + len(a);",
            "[]",
            "7",
            "0",
            Int(91),
        ),
    ]);
}

// ── concat and equality ─────────────────────────────────────────────────────

#[test]
fn concat() {
    use Want::{Err, Int, Str};
    const JOIN: &str = "return \"\" + (a + b);";
    native(&[
        ("[] + []", JOIN, "[]", "[]", "0", Str("[]")),
        ("[] + [1]", JOIN, "[]", "[1]", "0", Str("[1]")),
        ("order kept", JOIN, "[2]", "[1]", "0", Str("[2, 1]")),
        (
            "not flattened",
            JOIN,
            "[[1]]",
            "[[2]]",
            "0",
            Str("[[1], [2]]"),
        ),
        (
            "result is new",
            "let x = a + b; x[0] = 9; return a[0];",
            "[1]",
            "[2]",
            "0",
            Int(1),
        ),
        // pins today's behaviour; open question: `+` copies only the outer
        // array, so inner arrays are shared with the operands.
        (
            "inner arrays are shared",
            "let x = a + b; x[0][0] = 9; return a[0][0];",
            "[[1]]",
            "[]",
            "0",
            Int(9),
        ),
        ("[] + 1", "return a + b;", "[]", "1", "0", Err("")),
    ]);
}

#[test]
fn array_equality() {
    use Want::Bool;
    const EQ: &str = "return a == b;";
    const NE: &str = "return a != b;";
    native(&[
        ("[] == []", EQ, "[]", "[]", "0", Bool(true)),
        ("same", EQ, ABC, ABC, "0", Bool(true)),
        ("order matters", EQ, "[1, 2]", "[2, 1]", "0", Bool(false)),
        ("prefix", EQ, "[1, 2]", ABC, "0", Bool(false)),
        ("[] vs [null]", EQ, "[]", "[null]", "0", Bool(false)),
        (
            "nested same",
            EQ,
            "[1, [2, [3]]]",
            "[1, [2, [3]]]",
            "0",
            Bool(true),
        ),
        (
            "nested order",
            EQ,
            "[[1], [2]]",
            "[[2], [1]]",
            "0",
            Bool(false),
        ),
        ("nested depth", EQ, "[1]", "[[1]]", "0", Bool(false)),
        ("array vs element", EQ, "[1]", "1", "0", Bool(false)),
        ("array vs text", EQ, "[1]", "\"[1]\"", "0", Bool(false)),
        ("!= same", NE, ABC, ABC, "0", Bool(false)),
        ("!= order", NE, "[1, 2]", "[2, 1]", "0", Bool(true)),
    ]);
}

#[test]
fn int_equals_float_inside_arrays() {
    use Want::Bool;
    const EQ: &str = "return a == b;";
    native(&[
        ("[2] == [2.0]", EQ, "[2]", "[2.0]", "0", Bool(true)),
        ("[[2]] == [[2.0]]", EQ, "[[2]]", "[[2.0]]", "0", Bool(true)),
        ("[2] == [2.5]", EQ, "[2]", "[2.5]", "0", Bool(false)),
        ("[2] == [\"2\"]", EQ, "[2]", "[\"2\"]", "0", Bool(false)),
        ("[1] == [true]", EQ, "[1]", "[true]", "0", Bool(false)),
        // pins today's behaviour; open question: the int is rounded to f64
        // first, so 2^53 + 1 equals the float 2^53.
        (
            "[2^53+1] == [2^53 as float]",
            EQ,
            "[9007199254740993]",
            "[9007199254740992.0]",
            "0",
            Bool(true),
        ),
    ]);
}

// ── text form ───────────────────────────────────────────────────────────────

#[test]
fn array_text() {
    use Want::Str;
    const TEXT: &str = "return \"\" + a;";
    // pins today's behaviour; open question: strings are printed unquoted
    // inside containers, so different arrays can print the same.
    native(&[
        (
            "mixed",
            TEXT,
            "[1, 2.0, \"a\", null, [true]]",
            "0",
            "0",
            Str("[1, 2.0, a, null, [true]]"),
        ),
        ("one string", TEXT, "[\"a, b\"]", "0", "0", Str("[a, b]")),
        (
            "two strings",
            TEXT,
            "[\"a\", \"b\"]",
            "0",
            "0",
            Str("[a, b]"),
        ),
        ("empty string", TEXT, "[\"\"]", "0", "0", Str("[]")),
        (
            "string first",
            "return b + a;",
            "[1]",
            "\"x\"",
            "0",
            Str("x[1]"),
        ),
        (
            "string last",
            "return a + b;",
            "[1]",
            "\"x\"",
            "0",
            Str("[1]x"),
        ),
    ]);
}

#[test]
fn map_text() {
    use Want::Str;
    const TEXT: &str = "return \"\" + a;";
    // pins today's behaviour; open question: keys and strings are printed
    // unquoted.
    stack_only(&[
        ("empty", TEXT, "{}", "0", "0", Str("{}")),
        (
            "insertion order",
            TEXT,
            "{\"b\": 2, \"a\": 1}",
            "0",
            "0",
            Str("{b: 2, a: 1}"),
        ),
        (
            "nested",
            TEXT,
            "{\"k\": [2.0, {\"z\": null}]}",
            "0",
            "0",
            Str("{k: [2.0, {z: null}]}"),
        ),
        (
            "in an array",
            TEXT,
            "[{}, {\"a\": \"s\"}]",
            "0",
            "0",
            Str("[{}, {a: s}]"),
        ),
        (
            "string first",
            "return b + a;",
            "{\"a\": 1}",
            "\"x\"",
            "0",
            Str("x{a: 1}"),
        ),
    ]);
}

// ── maps ────────────────────────────────────────────────────────────────────

const MAP_EQUALITY: &[Case] = &[
    (
        "{} == {}",
        "return a == b;",
        "{}",
        "{}",
        "0",
        Want::Bool(true),
    ),
    (
        "key order",
        "return a == b;",
        "{\"x\": 1, \"y\": 2}",
        "{\"y\": 2, \"x\": 1}",
        "0",
        Want::Bool(true),
    ),
    (
        "other value",
        "return a == b;",
        "{\"x\": 1}",
        "{\"x\": 2}",
        "0",
        Want::Bool(false),
    ),
    (
        "null vs missing",
        "return a == b;",
        "{\"x\": null}",
        "{}",
        "0",
        Want::Bool(false),
    ),
    (
        "missing vs null",
        "return a == b;",
        "{}",
        "{\"x\": null}",
        "0",
        Want::Bool(false),
    ),
    (
        "null under another key",
        "return a == b;",
        "{\"x\": null}",
        "{\"y\": null}",
        "0",
        Want::Bool(false),
    ),
    (
        "int vs float",
        "return a == b;",
        "{\"k\": 2}",
        "{\"k\": 2.0}",
        "0",
        Want::Bool(true),
    ),
    (
        "nested int vs float",
        "return a == b;",
        "[{\"k\": [2]}]",
        "[{\"k\": [2.0]}]",
        "0",
        Want::Bool(true),
    ),
    (
        "{} vs []",
        "return a == b;",
        "{}",
        "[]",
        "0",
        Want::Bool(false),
    ),
    (
        "!= other value",
        "return a != b;",
        "{\"x\": 1}",
        "{\"x\": 2}",
        "0",
        Want::Bool(true),
    ),
];

/// Count the keys of the map `a`: `len` refuses a map.
macro_rules! count {
    () => {
        "let n = 0; for k in a { n = n + 1; } return n;"
    };
}

const MAP_BASICS: &[Case] = &[
    ("no keys in {}", count!(), "{}", "0", "0", Want::Int(0)),
    (
        "null value counts",
        count!(),
        "{\"x\": null}",
        "0",
        "0",
        Want::Int(1),
    ),
    (
        "string key \"1\"",
        "return a[b];",
        "{\"1\": 10}",
        "\"1\"",
        "0",
        Want::Int(10),
    ),
    (
        "empty string key",
        "return a[b];",
        "{\"\": 5}",
        "\"\"",
        "0",
        Want::Int(5),
    ),
    // Keys are compared by code point: no normalisation.
    (
        "NFC and NFD keys",
        count!(),
        "{\"\u{e9}\": 1, \"e\u{301}\": 2}",
        "0",
        "0",
        Want::Int(2),
    ),
    (
        "NFD key read",
        "return a[b];",
        "{\"\u{e9}\": 1, \"e\u{301}\": 2}",
        "\"e\u{301}\"",
        "0",
        Want::Int(2),
    ),
    (
        "new key",
        "a[b] = c; return a[\"x\"] * 10 + a[b];",
        "{\"x\": 1}",
        "\"y\"",
        "7",
        Want::Int(17),
    ),
    (
        "overwrite",
        "a[b] = c; return a[b];",
        "{\"x\": 1}",
        "\"x\"",
        "7",
        Want::Int(7),
    ),
    (
        "field write",
        "a.x = b; return a.x;",
        "{\"x\": 1}",
        "7",
        "0",
        Want::Int(7),
    ),
];

/// pins today's behaviour; open question: should `len` count a map's keys?
/// The engines word the refusal differently.
#[test]
fn len_of_a_map_is_refused() {
    native(&[
        ("len {}", "return len(a);", "{}", "0", "0", Want::Err("")),
        (
            "len of one key",
            "return len(a);",
            "{\"x\": 1}",
            "0",
            "0",
            Want::Err(""),
        ),
    ]);
}

#[test]
fn map_equality() {
    native(MAP_EQUALITY);
}

#[test]
fn map_len_read_and_write() {
    stack_only(MAP_BASICS);
}

#[test]
#[ignore = "#710: FastVM refuses m[k] and `for k in m` on a map literal"]
fn map_len_read_and_write_on_fastvm() {
    native(MAP_BASICS);
}

#[test]
fn a_map_key_must_be_a_string() {
    use Want::Err;
    const GET: &str = "return a[b];";
    const PUT: &str = "a[b] = c; return len(a);";
    const ONE: &str = "{\"1\": 10}";
    stack_only(&[
        (
            "read [1]",
            GET,
            ONE,
            "1",
            "0",
            Err("expected string key, got int"),
        ),
        (
            "read [1.0]",
            GET,
            ONE,
            "1.0",
            "0",
            Err("expected string key, got float"),
        ),
        (
            "read [true]",
            GET,
            ONE,
            "true",
            "0",
            Err("expected string key, got bool"),
        ),
        (
            "read [null]",
            GET,
            ONE,
            "null",
            "0",
            Err("expected string key, got null"),
        ),
        (
            "write [1]",
            PUT,
            ONE,
            "1",
            "5",
            Err("expected string key, got int"),
        ),
        (
            "write [1.5]",
            PUT,
            ONE,
            "1.5",
            "5",
            Err("expected string key, got float"),
        ),
        (
            "missing key",
            GET,
            ONE,
            "\"2\"",
            "0",
            Err("present map key"),
        ),
        (
            "missing key in {}",
            GET,
            "{}",
            "\"\"",
            "0",
            Err("present map key"),
        ),
    ]);
}

const WRITE_THEN_TEXT: &str = "a[b] = c; return \"\" + a;";

#[test]
#[ignore = "#809: FastVM silently drops `m[k] = v` on a map literal"]
fn map_element_write_takes_effect_on_fastvm() {
    native(&[
        (
            "overwrite",
            WRITE_THEN_TEXT,
            "{\"x\": 1}",
            "\"x\"",
            "7",
            Want::Str("{x: 7}"),
        ),
        (
            "compare after adding a key",
            "a[b] = c; return a == {\"x\": 1, \"z\": 5};",
            "{\"x\": 1}",
            "\"z\"",
            "5",
            Want::Bool(true),
        ),
        (
            "number key",
            WRITE_THEN_TEXT,
            "{\"x\": 1}",
            "1",
            "7",
            Want::Err("string key"),
        ),
    ]);
}

#[test]
fn a_string_cannot_be_written_to() {
    stack_only(&[(
        "s[0] = \"z\"",
        WRITE_THEN_TEXT,
        "\"abc\"",
        "0",
        "\"z\"",
        Want::Err("expected array or map, got str"),
    )]);
}

#[test]
#[ignore = "#809: FastVM accepts `s[i] = v` on a string and does nothing"]
fn a_string_cannot_be_written_to_on_fastvm() {
    native(&[(
        "s[0] = \"z\"",
        WRITE_THEN_TEXT,
        "\"abc\"",
        "0",
        "\"z\"",
        Want::Err(""),
    )]);
}

#[test]
#[ignore = "#810: FastVM writes a map's text in a random key order"]
fn map_text_keeps_insertion_order_on_fastvm() {
    // Eight keys: a random order matches by luck once in 40320 runs.
    native(&[(
        "eight keys",
        "return \"\" + a;",
        "{\"h\": 1, \"g\": 2, \"f\": 3, \"e\": 4, \"d\": 5, \"c\": 6, \"b\": 7, \"a\": 8}",
        "0",
        "0",
        Want::Str("{h: 1, g: 2, f: 3, e: 4, d: 5, c: 6, b: 7, a: 8}"),
    )]);
}

#[test]
fn a_map_literal_key_cannot_be_a_number() {
    for source in [
        "fn main() { let m = {1: 2}; print(m); }",
        "fn main() { let m = {1.5: 2}; print(m); }",
    ] {
        assert!(
            crush_frontend::compile_crush_source(source).is_err(),
            "{source} compiles"
        );
    }
}

/// Keys joined in the order `for` visits them.
const KEYS: &str = "let s = \"\"; for k in a { s = s + k; } return s;";

#[test]
fn map_iteration_is_insertion_order() {
    use Want::Str;
    stack_only(&[
        (
            "literal order",
            KEYS,
            "{\"b\": 2, \"a\": 1, \"c\": 3}",
            "0",
            "0",
            Str("bac"),
        ),
        (
            "overwrite keeps the place",
            "a[b] = c; let s = \"\"; for k in a { s = s + k; } return s;",
            "{\"b\": 2, \"a\": 1, \"c\": 3}",
            "\"b\"",
            "9",
            Str("bac"),
        ),
        (
            "new key goes last",
            "a[b] = c; let s = \"\"; for k in a { s = s + k; } return s;",
            "{\"b\": 2, \"a\": 1}",
            "\"0\"",
            "9",
            Str("ba0"),
        ),
    ]);
}

#[test]
#[ignore = "#710: FastVM refuses `for k in m` on a map literal"]
fn map_iteration_is_insertion_order_on_fastvm() {
    native(&[(
        "literal order",
        KEYS,
        "{\"b\": 2, \"a\": 1, \"c\": 3}",
        "0",
        "0",
        Want::Str("bac"),
    )]);
}

#[test]
fn duplicate_keys_in_a_literal() {
    use Want::{Int, Str};
    const DUP: &str = "{\"a\": 1, \"b\": 2, \"a\": 3}";
    // pins today's behaviour; open question: a repeated key is accepted, the
    // last value wins and the key keeps its first place.
    stack_only(&[
        ("value", "return a[\"a\"];", DUP, "0", "0", Int(3)),
        ("key count", count!(), DUP, "0", "0", Int(2)),
        (
            "text",
            "return \"\" + a;",
            DUP,
            "0",
            "0",
            Str("{a: 3, b: 2}"),
        ),
    ]);
}

// ── slices ──────────────────────────────────────────────────────────────────

#[test]
fn slice_bounds_clamp() {
    use Want::Str;
    const S: &str = "return \"\" + a[b:c];";
    stack_only(&[
        ("[1:3]", S, ABC, "1", "3", Str("[2, 3]")),
        ("[-2:3]", S, ABC, "-2", "3", Str("[2, 3]")),
        ("[0:-1]", S, ABC, "0", "-1", Str("[1, 2]")),
        ("[-100:100]", S, ABC, "-100", "100", Str("[1, 2, 3]")),
        ("[2:1]", S, ABC, "2", "1", Str("[]")),
        ("[len:9]", S, ABC, "3", "9", Str("[]")),
        ("[MIN:MAX]", S, ABC, MIN, MAX, Str("[1, 2, 3]")),
        ("[MAX:MIN]", S, ABC, MAX, MIN, Str("[]")),
        ("empty source", S, "[]", "0", "5", Str("[]")),
        (
            "reverse",
            "return \"\" + a[::b];",
            ABC,
            "-1",
            "0",
            Str("[3, 2, 1]"),
        ),
        (
            "step 0",
            "return \"\" + a[::b];",
            ABC,
            "0",
            "0",
            Want::Err("non-zero slice step"),
        ),
        (
            "a slice is new",
            "let x = a[b:c]; x[0] = 9; return \"\" + a;",
            ABC,
            "0",
            "3",
            Str("[1, 2, 3]"),
        ),
    ]);
}

// ── stdlib collections ──────────────────────────────────────────────────────

#[cfg(feature = "stdlib")]
mod stdlib {
    use super::{ABC, Case, MAX, Want, matches, program};
    use crush_lang_sdk::{HostCapsBuilder, Runtime};
    use crush_vm::PortableVm;

    const SKIPPED: &str = "skipped (no stdlib in differential_run): fastvm, aot_rust, aot_c, jit";

    fn check_all(cases: &[Case]) {
        let mut wrong = Vec::new();
        for case in cases {
            let (name, .., want) = *case;
            let source = program(case, true);
            let compiled = crush_lang_sdk::compile::compile_crush_source(&source)
                .unwrap_or_else(|e| panic!("{source}\n{e}"));
            let caps = || HostCapsBuilder::new().stdlib(true).build();
            let text = |output: String| output.strip_suffix('\n').unwrap_or(&output).to_string();

            let interpreter = Runtime::new()
                .with_host_caps(caps())
                .run(&compiled)
                .map(|r| text(r.output))
                .map_err(|e| e.to_string());
            let mut vm = PortableVm::new(compiled.clone());
            vm.set_host_caps(caps());
            let portable = vm.run().map(|r| text(r.output)).map_err(|e| e.to_string());

            for (engine, got) in [("interpreter", interpreter), ("portable", portable)] {
                if !matches(&got, want) {
                    wrong.push(format!("{name}: {engine} got {got:?}, expected {want:?}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{SKIPPED}\n{}", wrong.join("\n"));
    }

    #[test]
    fn array_capabilities_at_the_edges() {
        use Want::{Err, Int, Str};
        const LEN: &str = "return collections.len(a);";
        const REVERSE: &str = "return \"\" + collections.reverse(a);";
        const FLATTEN: &str = "return \"\" + collections.flatten(a);";
        const CHUNK: &str = "return \"\" + collections.chunk(a, b);";
        const ZIP: &str = "return \"\" + collections.zip(a, b);";
        check_all(&[
            ("len []", LEN, "[]", "0", "0", Int(0)),
            (
                "len of a map",
                LEN,
                "{}",
                "0",
                "0",
                Err("expected array or string"),
            ),
            ("reverse []", REVERSE, "[]", "0", "0", Str("[]")),
            ("reverse", REVERSE, ABC, "0", "0", Str("[3, 2, 1]")),
            (
                "flatten one level",
                FLATTEN,
                "[1, [2, [3]], []]",
                "0",
                "0",
                Str("[1, 2, [3]]"),
            ),
            ("chunk 2", CHUNK, ABC, "2", "0", Str("[[1, 2], [3]]")),
            ("chunk MAX", CHUNK, ABC, MAX, "0", Str("[[1, 2, 3]]")),
            ("chunk []", CHUNK, "[]", "2", "0", Str("[]")),
            ("chunk 0", CHUNK, ABC, "0", "0", Err("size must be > 0")),
            ("chunk -1", CHUNK, ABC, "-1", "0", Err("size must be > 0")),
            ("zip shorter wins", ZIP, ABC, "[4]", "0", Str("[[1, 4]]")),
            ("zip []", ZIP, "[]", ABC, "0", Str("[]")),
        ]);
    }

    #[test]
    fn membership_treats_int_and_float_as_equal() {
        use Want::{Int, Str};
        const HAS: &str = "return collections.includes(a, b);";
        const UNIQUE: &str = "return \"\" + collections.unique(a);";
        // pins today's behaviour; open question: `includes` answers 1 / 0,
        // not true / false.
        check_all(&[
            ("includes []", HAS, "[]", "null", "0", Int(0)),
            ("includes 2.0 in [2]", HAS, "[2]", "2.0", "0", Int(1)),
            (
                "includes [2.0] in [[2]]",
                HAS,
                "[[2]]",
                "[2.0]",
                "0",
                Int(1),
            ),
            ("includes \"2\" in [2]", HAS, "[2]", "\"2\"", "0", Int(0)),
            (
                "unique keeps the first: int",
                UNIQUE,
                "[2, 2.0, 2]",
                "0",
                "0",
                Str("[2]"),
            ),
            (
                "unique keeps the first: float",
                UNIQUE,
                "[2.0, 2]",
                "0",
                "0",
                Str("[2.0]"),
            ),
            ("unique []", UNIQUE, "[]", "0", "0", Str("[]")),
        ]);
    }

    #[test]
    fn map_capabilities() {
        use Want::{Bool, Str};
        const TWO: &str = "{\"b\": 2, \"a\": 1}";
        check_all(&[
            (
                "keys",
                "return \"\" + collections.keys(a);",
                TWO,
                "0",
                "0",
                Str("[b, a]"),
            ),
            (
                "values",
                "return \"\" + collections.values(a);",
                TWO,
                "0",
                "0",
                Str("[2, 1]"),
            ),
            (
                "entries",
                "return \"\" + collections.entries(a);",
                TWO,
                "0",
                "0",
                Str("[[b, 2], [a, 1]]"),
            ),
            (
                "keys {}",
                "return \"\" + collections.keys(a);",
                "{}",
                "0",
                "0",
                Str("[]"),
            ),
            (
                "merge",
                "return \"\" + collections.merge(a, b);",
                TWO,
                "{\"c\": 3, \"b\": 4}",
                "0",
                Str("{b: 4, a: 1, c: 3}"),
            ),
            (
                "pluck a missing field",
                "return \"\" + collections.pluck(a, b);",
                "[{\"k\": 1}, {}]",
                "\"k\"",
                "0",
                Str("[1, null]"),
            ),
            (
                "find 2.0",
                "return \"\" + collections.find(a, \"k\", b);",
                "[{\"k\": 2}]",
                "2.0",
                "0",
                Str("{k: 2}"),
            ),
            (
                "find in []",
                "return \"\" + collections.find(a, \"k\", b);",
                "[]",
                "2",
                "0",
                Str("null"),
            ),
            (
                "any of []",
                "return collections.any(a, \"k\", b);",
                "[]",
                "1",
                "0",
                Bool(false),
            ),
            (
                "all of []",
                "return collections.all(a, \"k\", b);",
                "[]",
                "1",
                "0",
                Bool(true),
            ),
        ]);
    }
}
