//! A `match` binding or `catch` variable with a struct's name is that local
//! for its arm or handler. The compiler used to load the struct's Kind
//! instead, so `struct P { x: Int }` made `match 5 { P => P }` give
//! `<kind P>`, with no warning.

fn casm(source: &str) -> casm::Program {
    crush_frontend::compile_crush_source(source).unwrap_or_else(|e| panic!("compile: {e}"))
}

fn output(body: &str) -> String {
    let source = format!("struct P {{ x: Int }}\nstruct Q {{ v: Int }}\n{body}\n");
    let program = crush_lang_sdk::compile::compile_crush_source(&source)
        .unwrap_or_else(|e| panic!("compile: {e}"));
    crush_vm::run(&program, &crush_vm::Quotas::default())
        .unwrap_or_else(|e| panic!("run: {e}"))
        .output
}

#[test]
fn a_match_binding_with_a_structs_name_is_the_matched_value() {
    assert_eq!(output("print(match 5 { P => P })"), "5\n");
    assert_eq!(output("print(match 5 { 6 => 0, P => P + 1 })"), "6\n");
    // Read as a receiver and called as a function value.
    assert_eq!(output("print(match P { x: 2 } { P => P.x })"), "2\n");
    assert_eq!(
        output("let g = |a| a + 1\nprint(match g { P => P(4) })"),
        "5\n"
    );
}

#[test]
fn a_field_binding_with_a_structs_name_is_the_field() {
    assert_eq!(
        output("let q = Q { v: 7 }\nprint(match q { Q { v: P } => P })"),
        "7\n"
    );
    // The pattern's own name is still the struct.
    assert_eq!(
        output("let p = P { x: 2 }\nprint(match p { P { x: P } => P })"),
        "2\n"
    );
}

#[test]
fn an_inner_match_leaves_the_outer_binding_in_place() {
    assert_eq!(
        output("print(match 1 { P => { let i = match 6 { P => P }\n i + 10 } })"),
        "16\n"
    );
}

#[test]
fn a_struct_literal_in_the_arm_still_builds_the_struct() {
    assert_eq!(
        output("let k = match 9 { P => { let z = P { x: P }\n z } }\nprint(k.x)"),
        "9\n"
    );
}

#[test]
fn a_catch_variable_with_a_structs_name_is_the_error() {
    assert_eq!(output("try { throw 5 } catch P { print(P) }"), "5\n");
}

/// The compiled output, for other compilers that must match it: the arm loads
/// the local, and nothing loads the Kind.
#[test]
fn the_arm_compiles_to_load_not_load_kind() {
    let program = casm("struct P { x: Int }\nprint(match 5 { P => P })\n");
    let main = &program.functions["main"].body;
    assert!(main.iter().all(|i| i.op != "load_kind"), "{main:?}");
    assert!(
        main.iter().any(|i| i.op == "load" && i.args["name"] == "P"),
        "{main:?}"
    );
}
