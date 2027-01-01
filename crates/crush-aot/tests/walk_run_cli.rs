//! `crush-walk-run` CLI behaviour: output printed before a runtime error is
//! kept, and a runtime error exits non-zero (CRUSH-184).

use std::process::Command;

/// Run `crush-walk-run` on `source` (written to a temp file with extension
/// `ext`) and return the process output.
fn run_walk_run(name: &str, ext: &str, source: &str) -> std::process::Output {
    run_walk_run_with(name, ext, source, &[])
}

fn run_walk_run_with(name: &str, ext: &str, source: &str, args: &[&str]) -> std::process::Output {
    let path = std::env::temp_dir().join(format!(
        "crush_walk_run_{}_{name}.{ext}",
        std::process::id()
    ));
    std::fs::write(&path, source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_crush-walk-run"))
        .args(args)
        .arg(&path)
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    out
}

#[test]
fn prior_output_is_kept_and_a_runtime_error_exits_nonzero() {
    // Prints 1, 2, 3, then reads past the end.
    let out = run_walk_run(
        "loop_error",
        "py",
        "xs = [1, 2, 3]\ni = 0\nwhile i < 10:\n    print(xs[i])\n    i = i + 1\n",
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("1\n2\n3\n"),
        "output printed before the error must survive, got stdout: {stdout:?}"
    );
    assert!(
        !out.status.success(),
        "a runtime error must exit non-zero, got {:?}",
        out.status.code()
    );
}

#[test]
fn a_successful_run_exits_zero() {
    let out = run_walk_run("ok", "py", "print(\"ok\")\n");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "ok\n");
    assert!(out.status.success());
}

/// `--js-lowering boa` links the files a `.js` program imports (CRUSH-686).
/// The default frontend is unchanged and refuses the import.
#[test]
fn js_lowering_boa_links_imported_files() {
    let main = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../crush-lang-js/tests/module_corpus/scene/main.js");
    let expected = std::fs::read_to_string(main.with_extension("out")).unwrap();
    let walk_run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_crush-walk-run"))
            .args(args)
            .arg(&main)
            .output()
            .unwrap()
    };
    let out = walk_run(&["--js-lowering", "boa"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout), expected);
    assert!(!walk_run(&[]).status.success());

    let py = run_walk_run_with("boa_py", "py", "print(1)\n", &["--js-lowering", "boa"]);
    assert!(!py.status.success());
    assert!(String::from_utf8_lossy(&py.stderr).contains("reads `.js`"));
}
