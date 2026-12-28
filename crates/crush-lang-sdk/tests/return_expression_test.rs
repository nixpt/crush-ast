//! #253: `return` followed by an expression that `parse_primary` starts with
//! `match`, `new`, `async.` or `~` parsed as a bare `return` and then an
//! unreachable statement, so the function silently returned null.

use crush_vm::{Quotas, run};

fn run_source(source: &str) -> String {
    let casm = crush_frontend::compile_crush_source(source).expect("compile");
    let program = crush_lang_sdk::compile::casm_to_vm(&casm).expect("lower");
    run(&program, &Quotas::default()).expect("run").output
}

#[test]
fn return_match_returns_the_matched_arm() {
    let out = run_source(
        "fn f(v) {\n    return match v { 1 => \"one\", _ => \"other\" }\n}\nprint(f(1))\nprint(f(2))\n",
    );
    assert_eq!(out, "one\nother\n");
}

#[test]
fn return_new_returns_the_instance() {
    // (`make()` is now typed `struct P`, so even `p == null` no longer
    // type-checks; use the instance instead)
    let out = run_source(
        "struct P { x: Int }\nfn make() {\n    return new P()\n}\nlet p = make()\np.x = 5\nprint(p.x)\n",
    );
    assert_eq!(out, "5\n");
}

#[test]
fn return_async_namespace_call_is_the_return_value() {
    let program =
        crush_frontend::parse_source("fn t() {\n    return async.sleep(1)\n}\n").expect("parse");
    let body = &program.functions["t"].body;
    assert_eq!(
        body.len(),
        1,
        "the call must not be a separate statement: {body:?}"
    );
    match &body[0] {
        crush_cast::Statement::Return { value, .. } => assert!(value.is_some(), "bare return"),
        other => panic!("expected a return, got {other:?}"),
    }
}

#[test]
fn return_bitwise_not_returns_the_value() {
    let out = run_source(
        "fn flip(x) { return ~x }\n\
         fn mask(x) { return ~x & 255 }\n\
         fn twice(x) { return ~~x }\n\
         let inner = |x| { return ~x }\n\
         print(flip(5))\nprint(flip(-1))\nprint(mask(5))\nprint(twice(7))\nprint(inner(0))\n",
    );
    assert_eq!(out, "-6\n0\n250\n7\n-1\n");
}

#[test]
fn return_then_bitwise_not_on_the_next_line_stays_a_bare_return() {
    let out = run_source("fn f(x) {\n    return\n    ~x\n}\nprint(f(5))\n");
    assert_eq!(out, "null\n");
}

/// `is_expression_start` repeats the list of tokens `parse_primary` accepts.
/// A form missing there makes `return <form>` a silent bare return, so every
/// form has a row here.
#[test]
fn return_keeps_every_expression_form() {
    for expr in [
        "1",
        "1.5",
        "\"s\"",
        "true",
        "null",
        "x",
        "(x)",
        "[x]",
        "{a: x}",
        "-x",
        "!true",
        "~x",
        "|y| y",
        "|| 1",
        "match x { _ => 1 }",
        "new P()",
        "await g()",
        "spawn g()",
        "async.sleep(1)",
    ] {
        let source = format!(
            "struct P {{ x: Int }}\nasync fn g() {{ return 1 }}\nasync fn t(x) {{ return {expr} }}\n"
        );
        let program =
            crush_frontend::parse_source(&source).unwrap_or_else(|e| panic!("{expr}: {e:?}"));
        let body = &program.functions["t"].body;
        assert!(
            matches!(
                body.as_slice(),
                [crush_cast::Statement::Return { value: Some(_), .. }]
            ),
            "`return {expr}` lost its value: {body:?}"
        );
    }
}
