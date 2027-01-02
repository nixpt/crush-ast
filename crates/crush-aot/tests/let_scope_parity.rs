//! GitHub issue #634: a `let` ends with its block on AOT Rust and AOT C too.
//! The frontend resolves scopes before any backend sees the program; this pins
//! that the storage names it picks survive both code generators. The VMs are
//! covered in `crush-lang-sdk/tests/gh_issue_634_let_scope.rs`.

use std::process::Command;

use crush_aot::AotCompiler;

const PROGRAM: &str = r#"
fn helper(x) { return x + 1 }
fn main() {
    let x = 1
    let i = 9
    if x == 1 { let x = x + 10; print(x) }
    print(x)
    for i in 0..3 { let i = i * 10; print(i) }
    print(i)
    if x == 1 { let helper = 5; print(helper) }
    print(helper(1))
    let n = 0
    while n < 2 { let x = "s"; n = n + 1; print(x) }
    print(x)
    for helper in 5..7 { print(helper) }
    print(match 8 { x => { let x = x + 1; x } })
    print(x)
    let helper = helper(1)
    print(helper)
}
"#;

const EXPECTED: &str = "11\n1\n0\n10\n20\n9\n5\n2\ns\ns\n1\n5\n6\n9\n1\n2\n";

fn cc_available() -> bool {
    Command::new("gcc")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
}

#[test]
fn a_let_ends_with_its_block_on_both_backends() {
    let program = crush_frontend::compile_crush_source(PROGRAM).expect("frontend");
    let compiler = AotCompiler::new();
    let mut built = vec![(
        "rust",
        compiler
            .compile_casm(&program, "let_scope_rust")
            .expect("rust backend"),
    )];
    if cc_available() {
        built.push((
            "c",
            compiler
                .compile_c(&program, "let_scope_c", "gcc")
                .expect("c backend"),
        ));
    }
    for (backend, so) in built {
        let out = Command::new(env!("CARGO_BIN_EXE_crush-aot-runner"))
            .arg(&so)
            .output()
            .expect("spawn crush-aot-runner");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{backend}: {out:?}");
        assert!(stdout.starts_with(EXPECTED), "{backend}: {stdout}");
    }
}
