//! The checker stops at the first type error. Which one is first must not
//! depend on `HashMap` order: the same source reports the same error on every
//! run, the one in the function whose name sorts first.

/// The error of compiling `source`, which must be the same every time. Each
/// compile builds a new `HashMap` with its own hash seed, so with two
/// candidates 32 compiles agree by luck about once in 2^31 tries.
fn stable_error(source: &str) -> String {
    let error = || {
        crush_frontend::compile_crush_source(source)
            .expect_err("the source has type errors")
            .to_string()
    };
    let first = error();
    for _ in 1..32 {
        assert_eq!(error(), first, "the reported error changed between runs");
    }
    first
}

#[test]
fn function_bodies_are_checked_in_name_order() {
    // `main` is written first: the order is by name, not by position.
    let e = stable_error(
        "struct S { a: Int }\n\
         fn main() { let two: S = {} }\n\
         fn helper() { let one: S = {} }\n",
    );
    assert!(e.contains("'one'"), "{e}");
}

#[test]
fn parameter_types_are_resolved_in_name_order() {
    let e = stable_error(
        "fn beta(x: Bar) { return 1 }\n\
         fn alpha(x: Foo) { return 1 }\n\
         fn main() { print(1) }\n",
    );
    assert!(e.contains("Unknown type: Foo"), "{e}");
}

#[test]
fn struct_field_types_are_resolved_in_name_order() {
    let e = stable_error(
        "fn beta() { struct B { x: Bar } }\n\
         fn alpha() { struct A { x: Foo } }\n\
         fn main() { print(1) }\n",
    );
    assert!(e.contains("Unknown type: Foo"), "{e}");
}
