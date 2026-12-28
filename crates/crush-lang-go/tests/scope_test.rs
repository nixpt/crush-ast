//! Block scope. Expected text is what `go run` prints.

use crush_walker_core::LanguageAdapter;

fn walk(src: &str) -> crush_cast::Program {
    crush_lang_go::GoAdapter.walk(src, "t.go").unwrap().1
}

fn run(body: &str) -> String {
    let cast = walk(&format!(
        "package main\nimport \"fmt\"\nfunc main() {{\n{body}\n}}\n"
    ));
    let casm = crush_frontend::compiler::Compiler::new()
        .compile(cast)
        .unwrap();
    let vm = crush_lang_sdk::compile::casm_to_vm(&casm).unwrap();
    crush_vm::run_with_caps(&vm, &crush_vm::Quotas::default(), None)
        .unwrap()
        .output
}

#[test]
fn an_inner_variable_leaves_the_outer_one_alone() {
    for (body, want) in [
        ("x := 1\n{ x := 2\nx++\nfmt.Println(x) }\nfmt.Println(x)", "3\n1\n"),
        // The right side still means the outer `x`.
        ("x := 1\nif true { x := x + 1\nfmt.Println(x) }\nfmt.Println(x)", "2\n1\n"),
        ("i := 9\nfor i := 0; i < 2; i++ { fmt.Println(i) }\nfmt.Println(i)", "0\n1\n9\n"),
        ("s := \"o\"\nfor s := range \"ab\" { _ = s }\nfmt.Println(s)", "o\n"),
        ("v := 1\nif v := 5; v > 2 { fmt.Println(v) } else { v = 0 }\nfmt.Println(v)", "5\n1\n"),
        // Two levels, and a name that is already taken.
        ("x := 1\nx__1 := 7\n{ x := 2\n{ x := 3\nfmt.Println(x) }\nfmt.Println(x) }\nfmt.Println(x)\nfmt.Println(x__1)", "3\n2\n1\n7\n"),
        // `=` in a block writes the outer variable.
        ("x := 1\n{ x = 2 }\nfmt.Println(x)", "2\n"),
        ("var x int = 1\n{ var x int = 2\nx = 3\nfmt.Println(x) }\nfmt.Println(x)", "3\n1\n"),
    ] {
        assert_eq!(run(body), want, "{body}");
    }
}

#[test]
fn names_that_hide_nothing_are_kept() {
    let cast = walk("package main\nfunc f(a int) int { b := a\nreturn b }\nfunc main() { for i := 0; i < 2; i++ { f(i) }\nfor i := 5; i < 6; i++ { f(i) } }\n");
    assert!(!serde_json::to_string(&cast).unwrap().contains("__1"));
}
