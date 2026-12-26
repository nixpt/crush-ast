//! Two functions with one name, or two parameters with one name, are errors.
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
