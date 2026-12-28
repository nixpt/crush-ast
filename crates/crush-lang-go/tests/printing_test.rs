//! `fmt.Println` and `fmt.Print` output. Expected text is what `go run` prints.

use crush_walker_core::LanguageAdapter;

fn run(body: &str) -> anyhow::Result<String> {
    let src = format!("package main\nimport \"fmt\"\nfunc main() {{\n{body}\n}}\n");
    let (_, cast) = crush_lang_go::GoAdapter.walk(&src, "t.go")?;
    let casm = crush_frontend::compiler::Compiler::new()
        .compile(cast)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let vm = crush_lang_sdk::compile::casm_to_vm(&casm)?;
    Ok(crush_vm::run_with_caps(&vm, &crush_vm::Quotas::default(), None)?.output)
}

#[test]
fn println_separates_every_operand_with_a_space() {
    assert_eq!(
        run("x := 3\nfmt.Println(\"x =\", x, true)\nfmt.Println(\"a\", \"b\")\nfmt.Println()\nfmt.Println(x)").unwrap(),
        "x = 3 true\na b\n\n3\n"
    );
}

#[test]
fn print_writes_no_newline_and_spaces_only_non_strings() {
    assert_eq!(
        run("x := 3\nfmt.Print(\"a\", 1, 2, \"b\")\nfmt.Print(x, \"\")\nfmt.Print(x+1 > 2, 7)\nfmt.Print(\"c\"+\"d\", x)").unwrap(),
        "a1 2b3true 7cd3"
    );
    // `x` and `y` could be strings, and then Go puts no space between them.
    let e = run("x := 3\ny := 4\nfmt.Print(x, y)").unwrap_err();
    assert!(format!("{e:#}").contains("fmt.Print"), "{e:#}");
}
