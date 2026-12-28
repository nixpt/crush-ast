//! `break 'a` and `continue 'a` used to act on the innermost loop whatever
//! `'a` named, and `break f()` never called `f`.

use crush_lang_rust::rust_to_cast;

#[test]
fn a_jump_past_the_innermost_loop_is_refused() {
    for body in [
        "'a: for i in 0..3 { for j in 0..3 { if j == 1 { continue 'a; } } }",
        "'a: loop { while true { break 'a; } }",
        "loop { 'a: { break 'a; } }",
        "'a: loop { 'a: { break 'a; } }",
    ] {
        let e = rust_to_cast(&format!("fn main() {{ {body} }}")).expect_err(body);
        assert!(
            e.to_string().contains("`'a` is not the innermost loop"),
            "{body}: {e:#}"
        );
    }
}

#[test]
fn a_break_with_a_value_is_refused() {
    let e = rust_to_cast("fn f() {} fn main() { loop { break f(); } }").unwrap_err();
    assert!(
        e.to_string().contains("its value would be dropped"),
        "{e:#}"
    );
}

#[test]
fn a_label_on_the_innermost_loop_still_lowers() {
    let source = "fn main() { 'a: for i in 0..3 { 'b: loop { if i == 1 { continue 'b; } break 'b; } if i == 2 { break 'a; } } }";
    rust_to_cast(source).unwrap();
}
