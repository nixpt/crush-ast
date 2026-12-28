//! CRUSH-377: the CLI route (`python_to_cast`, then the semantic checker and
//! compiler `crush-run` uses) must agree with CPython, or refuse loudly.
//! `cpython_corpus_test.rs` covers the other route, which skips the checker.

use crush_lang_sdk::compile::{CompileOptions, compile_cast_program};

fn run_cli_route(source: &str) -> anyhow::Result<String> {
    let cast = crush_lang_python::python_to_cast(source)?;
    let vm = compile_cast_program(cast, &CompileOptions::default())?;
    Ok(crush_vm::run_with_caps(&vm, &crush_vm::Quotas::default(), None)?.output)
}

#[test]
fn and_or_on_comparisons_match_cpython() {
    let out = run_cli_route(
        "x = 5\n\
         print(x > 0 and x < 9)\n\
         print(x > 9 or x < 9)\n\
         print(x > 9 and x < 9)\n\
         print(x > 9 or x < 3)\n",
    )
    .unwrap();
    assert_eq!(out, "True\nTrue\nFalse\nFalse\n");
}

#[test]
fn and_short_circuits() {
    let out = run_cli_route(
        "def later():\n    print(\"evaluated\")\n    return True\n\
         x = 5\n\
         print(x > 9 and later())\n",
    )
    .unwrap();
    assert_eq!(out, "False\n");
}

#[test]
fn power_matches_cpython() {
    let out = run_cli_route("print(2 ** 3)\nprint(2.5 ** 2)\n").unwrap();
    assert_eq!(out, "8\n6.25\n");
}

/// `and` and `or` yield an operand, whatever the checker knows of its type.
#[test]
fn and_or_yield_an_operand() {
    let out = run_cli_route(
        "def f(a):\n    return a or 5\n\
         def g(a, b):\n    if a and b:\n        return \"both\"\n    return a and b\n\
         print(f(0), f(7), f(\"\"))\n\
         print(0 or 5, 1 and \"y\")\n\
         print(g(1, \"x\"), g(0, \"x\"), g(1, []))\n",
    )
    .unwrap();
    assert_eq!(out, "5 7 5\n5 y\nboth 0 []\n");
}

/// The same inside closures, which the AOT backends that share the corpus
/// refuse.
#[test]
fn and_or_yield_an_operand_in_closures() {
    let out = run_cli_route(
        "def outer(a):\n    def inner(b):\n        return a or b or \"end\"\n    return inner(0)\n\
         pick = lambda a, b: a and b or -1\n\
         print(outer(0), outer(7))\n\
         print(pick(1, 2), pick(1, 0), pick(0, 2))\n",
    )
    .unwrap();
    assert_eq!(out, "end 7\n2 -1 -1\n");
}

/// CRUSH-372 on the CLI route: every link of a comparison chain counts, and
/// the chain short-circuits, so a later operand isn't evaluated once a link
/// is false.
#[test]
fn chained_comparisons_match_cpython() {
    let out = run_cli_route(
        "def later():\n    print(\"evaluated\")\n    return 10\n\
         x = 5\n\
         print(0 <= x < 3)\n\
         print(0 <= x < 9)\n\
         print(1 < 2 < 3 < 4)\n\
         print(1 < 2 < 3 < 3)\n\
         print(1 == 1 == 2)\n\
         print(x > 9 < later())\n\
         print(0 < x < later())\n\
         if 0 <= x < 3:\n    print(1)\n",
    )
    .unwrap();
    assert_eq!(
        out,
        "False\nTrue\nTrue\nFalse\nFalse\nFalse\nevaluated\nTrue\n"
    );
}

/// A call as a middle operand would be evaluated twice, so it is refused.
#[test]
fn chained_comparison_with_a_call_in_the_middle_is_refused() {
    let err = run_cli_route("def f():\n    return 1\nprint(0 < f() < 2)\n")
        .expect_err("a middle call must not be evaluated twice");
    assert!(err.to_string().contains("chained comparison"), "{err}");
}
