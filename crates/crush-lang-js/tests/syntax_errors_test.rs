//! A syntax error in a JS/TS file is an error with its place, never a program
//! made of what the parser could recover (CRUSH-zorro-8). What node accepts
//! is accepted: a `.js` file is an ES module or a CommonJS script.

// `js_to_cast(.., "js")` is the swc lowering while `swc-backend` is on.
#![cfg(feature = "swc-backend")]

fn run(source: &str, ext: &str) -> anyhow::Result<String> {
    let cast = crush_lang_js::js_to_cast(source, ext)?;
    let casm = crush_frontend::compiler::Compiler::new().compile(cast)?;
    let vm = crush_lang_sdk::compile::casm_to_vm(&casm)?;
    Ok(crush_vm::run_with_caps(&vm, &crush_vm::Quotas::default(), None)?.output)
}

#[track_caller]
fn refused(source: &str, ext: &str, parts: &[&str]) {
    match run(source, ext) {
        Ok(out) => panic!("{source:?} printed {out:?}; expected a syntax error"),
        Err(e) => {
            let msg = format!("{e:#}");
            assert!(msg.contains("syntax error: "), "{source:?}: {msg}");
            for part in parts {
                assert!(msg.contains(part), "{source:?}: no {part:?} in {msg}");
            }
        }
    }
}

#[test]
fn typescript_in_a_js_file_is_refused() {
    // Printed `null`: swc recovered with a `const n` and dropped the rest.
    refused(
        "const n: number = 7;\nconsole.log(n);",
        "js",
        &["(line 1, column 7)", "`.ts`"],
    );
    refused(
        "let a = 1;\nconst x = a as any;\nconsole.log(x);",
        "js",
        &["(line 2, column 13)", "`.ts`"],
    );
    for ext in ["mjs", "cjs"] {
        refused("let n: number = 7;", ext, &["(line 1, column 6)"]);
    }
    refused(
        "let n: number = 7;",
        "jsx",
        &["(line 1, column 6)", "`.tsx`"],
    );
    #[cfg(feature = "ts")]
    assert_eq!(
        run("const n: number = 7;\nconsole.log(n);", "ts").unwrap(),
        "7\n"
    );
}

#[test]
fn a_recovered_syntax_error_is_refused() {
    // Each of these ran, or lost a statement, before.
    refused(
        "console.log(1);\nconst a;",
        "js",
        &["must be initialized", "(line 2, column 7)"],
    );
    refused("let a = 1 let b = 2", "js", &["(line 1, column 11)"]);
    refused("console.log(1__0);", "js", &["separator"]);
    refused("function f() { await 1; }", "js", &["await"]);
    refused("for (let i = 0 of []) {}", "js", &["initializer"]);
    refused("'use strict'; console.log(010);", "js", &["octal"]);
    // The first error is the one reported.
    refused("let a = 1 let b = 2 let c", "js", &["(line 1, column 11)"]);
    // Typed files too.
    #[cfg(feature = "ts")]
    refused("const c: number;", "ts", &["(line 1, column 7)"]);
}

#[test]
fn what_node_accepts_in_a_script_is_accepted() {
    // Errors in a module, legal in a CommonJS script; node prints the same.
    for (source, want) in [
        ("console.log(1); return; console.log(2);", "1\n"),
        ("console.log(010);", "8\n"),
        ("var let = 3; console.log(let);", "3\n"),
        ("var public = 1; console.log(public);", "1\n"),
        ("var await = 3; console.log(await);", "3\n"),
    ] {
        assert_eq!(run(source, "js").unwrap(), want, "{source}");
        assert_eq!(run(source, "cjs").unwrap(), want, "{source}");
        refused(source, "mjs", &[]);
    }
    // … and legal only in a module.
    assert_eq!(run("console.log(await 5);", "js").unwrap(), "5\n");
    assert_eq!(
        run("export const a = 5; console.log(a);", "js").unwrap(),
        "5\n"
    );
    // Never both.
    refused(
        "export const a = 5; return;",
        "js",
        &["(line 1, column 21)"],
    );
}
