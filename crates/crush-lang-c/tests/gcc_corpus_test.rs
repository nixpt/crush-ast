//! CRUSH-201: C programs must print what gcc-compiled C prints.
//!
//! Each `tests/gcc_corpus/<name>.c` runs through the walker → CAST → CASM → VM
//! pipeline and is compared with `<name>.out`, produced by the gcc build of
//! the same file. `expected_outputs_match_gcc` re-derives the `.out` files
//! with gcc when it is on PATH, so they can't go stale.
//!
//! crush-ast#712: the corpus also runs through `compile_cast_program`, the
//! route `crush-run` takes, which type-checks the CAST first.

use std::path::{Path, PathBuf};

use crush_lang_c::sdk::{c_to_cast, casm_to_vm, cast_to_casm};
use crush_lang_sdk::compile::{CompileOptions, compile_cast_program};

fn corpus() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/gcc_corpus");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("corpus dir")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "c"))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "empty corpus");
    files
}

fn run_crush(source: &str) -> anyhow::Result<String> {
    run_vm(casm_to_vm(&cast_to_casm(&c_to_cast(source, "t.c")?)?)?)
}

/// `c_walker x.c > x.cast.json; crush-run run x.cast.json`, in process.
fn run_cli_route(source: &str) -> anyhow::Result<String> {
    let cast = c_to_cast(source, "t.c")?;
    run_vm(compile_cast_program(cast, &CompileOptions::default())?)
}

fn run_vm(vm: crush_vm::Program) -> anyhow::Result<String> {
    let quotas = crush_vm::Quotas {
        max_steps: 10_000_000,
        ..Default::default()
    };
    Ok(crush_vm::run_with_caps(&vm, &quotas, None)?.output)
}

/// Pinned exceptions: programs that must fail loudly, never silently
/// (`program, fixing ticket, diagnostic substring`). Everything unlisted
/// must match gcc exactly; a listed program that starts matching fails the
/// test so its entry gets removed (crush-ast#606: the same policy shape the
/// Rust corpus uses, ready to be copied to the go/zig harnesses).
const LOUD: &[(&str, &str, &str)] = &[
    (
        "cast",
        "crush-ast#606",
        "C cast expression is not supported yet",
    ),
    (
        "comma_case",
        "crush-ast#606",
        "C expression `comma_expression` is not supported yet",
    ),
    (
        "goto_case",
        "crush-ast#606",
        "C statement `goto_statement` is not supported yet",
    ),
    (
        "switch_fallthrough",
        "crush-ast#606",
        "C switch fallthrough is not supported yet",
    ),
];

fn loud_exception(name: &str) -> Option<(&'static str, &'static str)> {
    LOUD.iter()
        .find(|(n, _, _)| *n == name)
        .map(|(_, ticket, diagnostic)| (*ticket, *diagnostic))
}

#[test]
fn crush_output_matches_gcc() {
    check_corpus(run_crush);
}

#[test]
fn cli_route_output_matches_gcc() {
    check_corpus(run_cli_route);
}

fn check_corpus(run: fn(&str) -> anyhow::Result<String>) {
    let mut failures = Vec::new();
    for path in corpus() {
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        let source = std::fs::read_to_string(&path).unwrap();
        let expected = std::fs::read_to_string(path.with_extension("out")).unwrap();
        let outcome = match run(&source) {
            Ok(got) if got == expected => None,
            Ok(got) => Some(format!("wrong output: gcc {expected:?}, crush {got:?}")),
            Err(e) => Some(format!("loud: {e:#}")),
        };
        let Some(outcome) = outcome else {
            continue;
        };
        match loud_exception(&name) {
            None => failures.push(format!(
                "{}: diverges from gcc (not allow-listed): {outcome}",
                path.display()
            )),
            Some((ticket, diagnostic)) if outcome.contains(diagnostic) => {
                eprintln!("{}: expected rejection ({ticket}): {outcome}", name);
            }
            Some((ticket, diagnostic)) => failures.push(format!(
                "{name}: expected rejection containing `{diagnostic}` ({ticket}), got: {outcome}"
            )),
        }
    }
    assert!(
        failures.is_empty(),
        "{} program(s) diverge from gcc:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn expected_outputs_match_gcc() {
    if std::process::Command::new("gcc")
        .arg("--version")
        .output()
        .map(|o| !o.status.success())
        .unwrap_or(true)
    {
        eprintln!("gcc not on PATH — skipping .out freshness check");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("crush-gcc-corpus-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    for path in corpus() {
        let bin = tmp.join(path.file_stem().unwrap());
        let ok = std::process::Command::new("gcc")
            .arg("-w")
            .arg("-o")
            .arg(&bin)
            .arg(&path)
            .status()
            .unwrap();
        assert!(ok.success(), "gcc failed on {}", path.display());
        let out = std::process::Command::new(&bin).output().unwrap();
        let expected = std::fs::read_to_string(path.with_extension("out")).unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            expected,
            "{} .out is stale",
            path.display()
        );
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

fn lower_err(src: &str) -> String {
    format!("{:#}", c_to_cast(src, "t.c").unwrap_err())
}

#[test]
fn compound_assignment_to_a_target_with_side_effects_fails_loudly() {
    // `a[i++] += 1` ran `i++` twice: once for the read, once for the write.
    for target in ["a[i++]", "a[next()]", "a[i = 1]"] {
        let e = lower_err(&format!(
            "int next() {{ return 0; }} int main() {{ int a[2] = {{1, 2}}; int i = 0; {target} += 1; return 0; }}"
        ));
        assert!(e.contains(&format!("`+=` on `{target}`")), "{e}");
    }
    // A plain assignment evaluates its target once, and a safe target may be
    // read twice.
    let out = run_crush(
        "int main() { int a[3] = {1, 2, 3}; int i = 0; a[i++] = 7; a[i + 1] += 4; printf(\"%d %d %d %d\\n\", i, a[0], a[1], a[2]); return 0; }",
    )
    .unwrap();
    assert_eq!(out, "1 7 2 7\n");
}

#[test]
fn unsupported_printf_conversion_fails_loudly() {
    assert!(
        lower_err("int main() { double d = 1.5; printf(\"%f\\n\", d); return 0; }")
            .contains("`%f`")
    );
}

#[test]
fn a_double_stored_in_an_int_drops_its_fraction_or_fails_loudly() {
    // `int x = 3.7` held 3.7. A constant converts, as gcc does it.
    let out = run_crush(
        "int f() { return 2.9; } int main() { int x = 3.7; long y; y = -3.7; int a[2] = {1.5, 2}; a[1] = 9.9; printf(\"%d %d %d %d %d\\n\", x / 2, y, a[0], a[1], f()); return 0; }",
    )
    .unwrap();
    assert_eq!(out, "1 -3 1 9 2\n");
    // Anything else that is certainly a double is refused.
    for (body, line) in [
        ("int x = d;", "int x = d;"),
        ("int x; x = d / 2;", "x = d / 2"),
        ("int x = 1; x *= 1.5;", "x *= 1.5"),
        ("int a[1]; a[0] = -d;", "a[0] = -d"),
        ("return d;", "d"),
    ] {
        let e = lower_err(&format!("int main() {{ double d = 1.5; {body} return 0; }}"));
        assert!(
            e.contains("converting a `double` to an integer") && e.contains(&format!("`{line}`")),
            "{body}: {e}"
        );
    }
    // Comparing doubles gives an int, and a double target takes a double.
    let out = run_crush(
        "int main() { double d = 1.5, e; int x = d > 1; e = d * 2; { int d = 4; x = x + d; } printf(\"%d %d\\n\", x, e == 3.0); return 0; }",
    )
    .unwrap();
    assert_eq!(out, "5 1\n");
}

#[test]
fn unsupported_statement_fails_loudly() {
    // `goto` used to be dropped silently.
    let e = lower_err("int main() { int x = 0; goto end; x = 1; end: return x; }");
    assert!(e.contains("not supported"), "{e}");
}

#[test]
fn unsupported_expression_fails_loudly() {
    // `sizeof` used to become null silently.
    let e = lower_err("int main() { int n = sizeof(int); return n; }");
    assert!(e.contains("not supported"), "{e}");
}

#[test]
fn unsupported_case_body_statement_fails_loudly() {
    // The case-body collector used to swallow lowering errors with
    // `let Ok(...)`: `x = (1, 2)` vanished and printed 0 where gcc prints
    // 2 (crush-ast#606).
    let e =
        lower_err("int main() { int x = 0; switch (1) { case 1: x = (1, 2); break; } return x; }");
    assert!(e.contains("comma_expression"), "{e}");
}

#[test]
fn switch_body_statement_fails_loudly() {
    // A statement directly inside a switch body (a declaration, a label)
    // used to be dropped silently (crush-ast#606).
    let e = lower_err("int main() { switch (1) { int y = 2; case 1: break; } return 0; }");
    assert!(e.contains("directly inside a switch body"), "{e}");
}

#[test]
fn cast_expression_fails_loudly() {
    // `(int)` used to be erased: `(int)7.9 / 2` printed 3.95 where gcc
    // prints 3 (crush-ast#606).
    let e = lower_err("int main() { double d = 7.9; int q = (int)d / 2; return q; }");
    assert!(e.contains("C cast expression is not supported yet"), "{e}");
}

#[test]
fn static_local_fails_loudly() {
    // It lowered as a plain local: a counter returned 1 on every call.
    let e =
        lower_err("int next() { static int n = 0; n++; return n; } int main() { return next(); }");
    assert!(e.contains("C `static` local variable"), "{e}");
    // At file scope `static` only limits linkage.
    assert!(
        c_to_cast(
            "static int f() { return 1; } int main() { return f(); }",
            "t.c"
        )
        .is_ok()
    );
}
