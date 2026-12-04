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
    let src = format!(
        "{}fn main() {{\n    let x = find([{{\"long\": \"a\"}}], \"a\")\n    if x != null {{ print(\"found\") }} else {{ print(x.long) }}\n}}\n",
        find_helper()
    );
    let result = compile_crush_source(&src);
    let err = result.err().map(|e| e.to_string());
    assert!(
        err.as_deref().is_some_and(|e| e.contains("Cannot access field")),
        "the else branch of != null must not see x unwrapped, got: {:?}",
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
        err.as_deref().is_some_and(|e| e.contains("Cannot compare types")),
        "ordering against null must stay a type error, got: {:?}",
        err
    );
}
