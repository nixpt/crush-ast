//! CRUSH-346 — `x != null` must be allowed (and narrow) when `x` came from a
//! function whose inferred return type is optional. The repro compiles clean,
//! the narrowed branches admit field access without a cast, and ordering
//! against `null` stays refused.

use crush_frontend::compile_crush_source;

fn find_helper() -> String {
    // Two return sites: one value, one null — the shape the ticket calls out.
    r#"
fn find(entries, name) {
    for e in entries {
        if e.long == name { return e }
    }
    return null
}
"#
    .to_string()
}

#[test]
fn inferred_optional_compares_against_null() {
    let src = format!(
        "{}fn main() {{\n    let x = find([{{\"long\": \"a\"}}], \"a\")\n    if x != null {{ print(\"found\") }} else {{ print(\"missing\") }}\n}}\n",
        find_helper()
    );
    let result = compile_crush_source(&src);
    assert!(
        result.is_ok(),
        "optional<any> vs null comparison must type-check, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn null_comparison_mirrored_operand_order() {
    let src = format!(
        "{}fn main() {{\n    let x = find([{{\"long\": \"a\"}}], \"a\")\n    if null != x {{ print(\"found\") }} else {{ print(\"missing\") }}\n}}\n",
        find_helper()
    );
    let result = compile_crush_source(&src);
    assert!(
        result.is_ok(),
        "null vs optional<any> comparison must type-check, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn narrowed_then_branch_admits_field_access_without_cast() {
    let src = format!(
        "{}fn main() {{\n    let x = find([{{\"long\": \"a\"}}], \"a\")\n    if x != null {{ print(x.long) }}\n}}\n",
        find_helper()
    );
    let result = compile_crush_source(&src);
    assert!(
        result.is_ok(),
        "the non-null branch must see x unwrapped, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn else_branch_of_not_equal_does_not_inherit_the_then_narrowing() {
    // The else branch of `x != null` sees x as NULL, not as the unwrapped
    // value: field access there must still be refused (the then-branch's
    // narrowing must not leak across branches).
    //
    // Note: this holds on the fixed code AND on the pre-fix code — the
    // return-type inference walk (which runs inside `check` before the
    // statement checker and has no cross-branch narrowing) independently
    // refuses `x.long` on an optional. The test that actually fails on the
    // pre-fix statement checker is
    // `else_branch_of_not_equal_refuses_a_typed_binding_of_x` below, which
    // uses a check the walk does not perform (VarDecl type hints).
    let program = crush_frontend::parse_source(&format!(
        "{}fn main() {{\n    let x = find([{{\"long\": \"a\"}}], \"a\")\n    if x != null {{ print(\"found\") }} else {{ print(x.long) }}\n}}\n",
        find_helper()
    ))
    .expect("the repro parses");
    let result = crush_frontend::semantics::SemanticAnalyzer::new().check(&program);
    let err = result.err().map(|e| e.to_string());
    assert!(
        err.as_deref()
            .is_some_and(|e| e.contains("Cannot access field")),
        "the else branch of != null must not see x unwrapped, got: {:?}",
        err
    );
}

#[test]
fn else_branch_of_not_equal_refuses_a_typed_binding_of_x() {
    // Discriminating test for the statement checker's per-branch narrowing
    // scopes (vega review of PR #662). The return-type inference walk never
    // validates `let` type hints, so the hint check here is the statement
    // checker's alone:
    //
    // - correct (a scope per branch): in the else of `x != null`, x is the
    //   optional itself, so `let y: int = x` is a type mismatch;
    // - pre-fix bug (one shared scratch scope): the then-branch narrowing
    //   (x as the unwrapped Any) was still defined while the else body was
    //   checked, so x read as `Any` and this compiled — the test fails.
    let program = crush_frontend::parse_source(&format!(
        "{}fn main() {{\n    let x = find([{{\"long\": \"a\"}}], \"a\")\n    if x != null {{ print(\"found\") }} else {{ let y: int = x\n        print(y) }}\n}}\n",
        find_helper()
    ))
    .expect("the program parses");
    let result = crush_frontend::semantics::SemanticAnalyzer::new().check(&program);
    let err = result.err().map(|e| e.to_string());
    assert!(
        err.as_deref()
            .is_some_and(|e| e.contains("Type mismatch for variable 'y'")),
        "in the else of != null, x is the optional (not the unwrapped value), \
         so binding it to an int must be a type mismatch, got: {:?}",
        err
    );
}

#[test]
fn narrowed_else_branch_admits_field_access_without_cast() {
    let src = format!(
        "{}fn main() {{\n    let x = find([{{\"long\": \"a\"}}], \"a\")\n    if x == null {{ print(\"missing\") }} else {{ print(x.long) }}\n}}\n",
        find_helper()
    );
    let result = compile_crush_source(&src);
    assert!(
        result.is_ok(),
        "the else branch of == null must see x unwrapped, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn narrowing_does_not_leak_past_the_branch() {
    // After the `if`, `x` is `optional<any>` again: a second, unnarrowed
    // comparison must still be the only allowed form (field access on the
    // optional itself stays refused).
    let src = format!(
        "{}fn main() {{\n    let x = find([{{\"long\": \"a\"}}], \"a\")\n    if x != null {{ print(\"found\") }}\n    if x != null {{ print(\"again\") }}\n}}\n",
        find_helper()
    );
    let result = compile_crush_source(&src);
    assert!(
        result.is_ok(),
        "a second comparison outside the narrowed branch must still type-check, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn ordering_against_null_stays_refused() {
    let src = format!(
        "{}fn main() {{\n    let x = find([{{\"long\": \"a\"}}], \"a\")\n    if x < null {{ print(\"smaller\") }}\n}}\n",
        find_helper()
    );
    let result = compile_crush_source(&src);
    let err = result.err().map(|e| e.to_string());
    assert!(
        err.as_deref()
            .is_some_and(|e| e.contains("Cannot compare types")),
        "ordering against null must stay a type error, got: {:?}",
        err
    );
}

#[test]
fn map_compares_against_null() {
    // crush-ast#714: a map-typed value takes the same presence test.
    let src = "fn main() {\n    let m = {\"b\": 1}\n    print(m == null)\n    print(m != null)\n    print(null == m)\n    print(null != m)\n}\n";
    let result = compile_crush_source(src);
    assert!(
        result.is_ok(),
        "map vs null must type-check, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn map_ordering_against_null_stays_refused() {
    let src = "fn main() {\n    let m = {\"b\": 1}\n    print(m < null)\n}\n";
    let err = compile_crush_source(src).err().map(|e| e.to_string());
    assert!(
        err.as_deref()
            .is_some_and(|e| e.contains("Cannot compare types")),
        "ordering a map against null must stay a type error, got: {:?}",
        err
    );
}
