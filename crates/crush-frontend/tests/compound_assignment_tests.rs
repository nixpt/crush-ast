//! Compound assignment (`a += 1`, `a &= 10`) is not supported (#450, #655).
//!
//! The lexer produces `<op>` then `=` (there are no compound-assignment
//! tokens), so every compound form must fail at parse time — with a hint
//! saying what to write instead, not the generic "unexpected token in
//! expression". Pinning this keeps #450 fixed: on 0.13.0 `a &= 10`
//! silently no-opped, and the vega review on #655 asked for the test and
//! the hint as follow-ups.

use crush_frontend::{compile_crush_source, parse_source};

/// Every compound form on a simple variable: each must fail with the hint
/// naming the variable and the operator.
#[test]
fn compound_assignment_forms_are_compile_errors_with_hint() {
    let cases = [
        ("&=", "&"),
        ("|=", "|"),
        ("^=", "^"),
        ("<<=", "<<"),
        (">>=", ">>"),
        ("+=", "+"),
        ("-=", "-"),
        ("*=", "*"),
        ("/=", "/"),
        ("%=", "%"),
        ("&&=", "&&"),
        ("||=", "||"),
    ];
    for (form, op) in cases {
        let src = format!("fn main() {{\n    let a = 12;\n    a {form} 10;\n}}\n");
        let err = parse_source(&src).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("compound assignment isn't supported"),
            "`a {form} 10` must carry the compound-assignment hint, got: {text}"
        );
        assert!(
            text.contains(&format!("write `a = a {op} ...`")),
            "`a {form} 10` hint must name the variable and operator, got: {text}"
        );
    }
}

/// A non-variable target (field access) gets the generic form of the hint.
#[test]
fn compound_assignment_on_field_target_uses_generic_hint() {
    let src = "fn f(p) {\n    p.x &= 10;\n}\n";
    let err = parse_source(src).unwrap_err();
    let text = err.to_string();
    assert!(
        text.contains("compound assignment isn't supported"),
        "`p.x &= 10` must carry the compound-assignment hint, got: {text}"
    );
    assert!(
        text.contains("write `x = x & ...`"),
        "`p.x &= 10` hint must use the generic target, got: {text}"
    );
}

/// The same failure through the compiler entry point: a parse failure is a
/// compile error.
#[test]
fn compound_assignment_is_a_compile_error() {
    let src = "fn main() {\n    let a = 12;\n    a &= 10;\n}\n";
    let err = compile_crush_source(src).expect_err("`a &= 10` must not compile");
    assert!(
        err.to_string()
            .contains("compound assignment isn't supported"),
        "{err}"
    );
}

/// Positive controls: the forms around compound assignment must keep
/// parsing — plain assignment, the bare operator, comparison, and the
/// inclusive range (`..=` is a real operator, not compound assignment).
#[test]
fn non_compound_forms_still_parse() {
    let sources = [
        "fn main() {\n    let a = 12;\n    a = a & 10;\n}\n",
        "fn main() {\n    let a = 12;\n    let b = a & 10;\n}\n",
        "fn main() {\n    let a = 12;\n    let b = a == 10;\n}\n",
        "fn main() {\n    let a = 12;\n    let b = a..=10;\n}\n",
    ];
    for src in sources {
        parse_source(src).expect("non-compound form must still parse");
    }
}
