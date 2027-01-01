//! GitHub issue #627: inside `(…)` and `[…]` a line break only separates
//! tokens, so call arguments, parameter lists, grouped expressions and indexes
//! span lines. List and map literals already did (CRUSH-345,
//! `multi_line_map_literals.rs`). A `{` block inside them still ends its
//! statements at the end of the line.

use crush_frontend::parser::Parser;

fn errors(src: &str) -> Vec<String> {
    match Parser::parse(src) {
        Ok(_) => Vec::new(),
        Err(errors) => errors.iter().map(ToString::to_string).collect(),
    }
}

/// The CAST without source positions.
fn shape(src: &str) -> serde_json::Value {
    fn strip(v: &mut serde_json::Value) {
        match v {
            serde_json::Value::Object(o) => {
                o.remove("meta");
                o.values_mut().for_each(strip);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    let program = Parser::parse(src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    let mut v = serde_json::to_value(program.functions).expect("json");
    strip(&mut v);
    v
}

#[test]
fn a_line_break_in_brackets_means_nothing() {
    for (many, one) in [
        // The issue's repros.
        ("print(f(1,\n        2))", "print(f(1, 2))"),
        ("f({\"a\": 1,\n   \"b\": 2})", "f({\"a\": 1, \"b\": 2})"),
        // Every place a break can fall, with comments and a trailing comma.
        ("f(\n  1, // one\n\n  2, # two\n)", "f(1, 2)"),
        ("f(1\n, 2\n)", "f(1, 2)"),
        ("f(\n)", "f()"),
        ("m.set(\n  1,\n  2\n)", "m.set(1, 2)"),
        ("let t = spawn f(\n  1\n)", "let t = spawn f(1)"),
        // Operators, grouping and indexes.
        ("let x = (a\n  + b)", "let x = (a + b)"),
        ("let x = [1 +\n  2, 3]", "let x = [1 + 2, 3]"),
        ("let x = xs[\n  0\n]", "let x = xs[0]"),
        ("let x = xs[1\n  :\n  2]", "let x = xs[1:2]"),
        ("if (a\n  && b) { f() }", "if (a && b) { f() }"),
        // Declarations and closure parameters.
        (
            "fn g(\n  a: int,\n  b,\n) { return a }",
            "fn g(a: int, b) { return a }",
        ),
        ("f(|a,\n  b| a + b)", "f(|a, b| a + b)"),
        // A map literal in a call, and a call in a map literal.
        ("f({\n  a: g(\n    1\n  )\n})", "f({a: g(1)})"),
    ] {
        assert_eq!(shape(many), shape(one), "{many}");
    }
}

#[test]
fn a_block_inside_a_call_keeps_its_lines() {
    assert_eq!(
        shape("run(|| {\n  let a = 1\n  let b = 2\n  -b\n}, 3)"),
        shape("run(|| { let a = 1; let b = 2; -b }, 3)"),
    );
}

#[test]
fn a_line_break_outside_brackets_still_ends_the_statement() {
    assert_eq!(shape("f(1)\n(2)\n[3]"), shape("f(1); (2); [3]"));
}

#[test]
fn an_unclosed_bracket_is_reported_where_it_was_left_open() {
    // Not at the end of the file, and the next line is still parsed.
    assert_eq!(
        errors("fn main() {\n  f(1,\n  let x = 2\n  g(x)\n}\nfn other() {\n  let = 1\n}"),
        [
            "Unexpected token at line 2, column 7: unexpected token in expression: newline",
            "Expected variable name but found `=` at line 7, column 7",
        ]
    );
}

#[test]
fn in_as_an_operator_names_the_functions_that_do_it() {
    // #626: `"a" in m` said only that `)` was expected.
    for src in ["print(\"a\" in m)", "if k in m { f() }", "let x = k in m"] {
        let errors = errors(src);
        assert!(
            errors[0].contains("`in` is not an operator")
                && errors[0].contains("has_key(map, key)"),
            "{src}: {errors:?}"
        );
    }
    assert_eq!(errors("for k in m { f(k) }"), Vec::<String>::new());
}
