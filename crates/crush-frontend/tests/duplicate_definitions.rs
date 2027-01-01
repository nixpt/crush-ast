//! Two functions, two structs or two parameters with one name are errors.
//! The later one used to win with no message.

use crush_frontend::parser::Parser;

fn errors(source: &str) -> String {
    match Parser::parse(source) {
        Ok(_) => String::new(),
        Err(errors) => errors
            .iter()
            .map(|e| e.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

#[test]
fn a_second_function_with_the_same_name_is_an_error() {
    for second in ["fn", "async fn", "pub fn", "pub async fn"] {
        let e = errors(&format!(
            "fn f() {{ print(1); }}\n{second} f() {{ print(2); }}\nfn main() {{ f(); }}\n"
        ));
        assert!(
            e.contains("line 2") && e.contains("function `f` is already defined at line 1"),
            "{second}: {e}"
        );
    }
    let e = errors("fn main() { print(1); }\nfn main() { print(2); }\n");
    assert!(
        e.contains("function `main` is already defined at line 1"),
        "{e}"
    );
}

#[test]
fn a_repeated_parameter_is_an_error() {
    let e = errors("fn f(a: int, b: int, a: int) { return a; }\n");
    assert!(
        e.contains("line 1, column 22") && e.contains("parameter `a` is given twice"),
        "{e}"
    );
}

#[test]
fn unused_parameters_and_top_level_code_beside_main_still_parse() {
    assert_eq!(errors("fn f(_, _) { return 1; }\n"), "");
    assert_eq!(errors("let x = 1\nfn main() { print(x); }\n"), "");
    assert_eq!(errors("fn f(a) { return a; }\nfn g(a) { return a; }\n"), "");
}

#[test]
fn a_second_struct_with_the_same_name_is_an_error() {
    for second in ["struct", "pub struct", "@kind(semantics: value) struct"] {
        // With other fields, and with the same ones.
        for field in ["y", "x"] {
            let source = format!(
                "struct P {{ x: int }}\n  {second} P {{ {field}: int }}\nlet p = P {{ {field}: 1 }}\n"
            );
            let e = errors(&source);
            let col = 3 + second.find("struct").unwrap();
            assert!(
                e.contains(&format!("line 2, column {col}"))
                    && e.contains("struct `P` is already declared at line 1, column 1"),
                "{second}: {e}"
            );
            assert_eq!(e.lines().count(), 1, "{e}");
        }
    }
    // Structs are one namespace in a file, wherever they are written.
    let e = errors("fn f() { struct P { x } }\nfn g() { struct P { y } }\n");
    assert!(
        e.contains("struct `P` is already declared at line 1, column 10"),
        "{e}"
    );
    // The third one names the first.
    let e = errors("struct P { x }\nstruct P { x }\nstruct P { x }\n");
    assert_eq!(e.matches("declared at line 1").count(), 2, "{e}");
}

/// The same in a file that is imported.
#[test]
fn a_second_struct_in_a_module_is_an_error() {
    let errors = Parser::parse_module("struct P { x }\nstruct P { y }\n").unwrap_err();
    assert!(
        errors[0]
            .to_string()
            .contains("struct `P` is already declared at line 1"),
        "{errors:?}"
    );
}

/// `known_structs` are the ones of earlier REPL lines: declaring one anew is
/// how a REPL session changes it.
#[test]
fn a_known_struct_may_be_declared_again() {
    let known = [("P".to_string(), vec!["x".to_string()])].into();
    Parser::parse_with_structs("struct P { y }\nlet p = P { y: 1 }\n", &known)
        .expect("a later REPL line");
}
