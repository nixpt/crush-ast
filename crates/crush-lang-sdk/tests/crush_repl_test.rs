//! Integration tests for the `crush-repl` binary and its
//! `--message-format json` diagnostic mode.
//!
//! Mirrors the existing `crushc_test.rs` / `crush_run_test.rs` /
//! `crush_compile_test.rs` shapes but adapted to the REPL's
//! interactive nature: tests pipe input lines to the REPL via
//! `Stdio::piped()` and append `.quit` as the last line to exit
//! cleanly, then assert on stderr content. JSON records always go to
//! stderr (matching the other three binaries' wire convention); stdout
//! is reserved for prompts + eval results which editors ignore.

use std::io::Write;
use std::process::{Command, Stdio};

fn repl_bin() -> &'static str {
    option_env!("CARGO_BIN_EXE_crush-repl").unwrap_or("crush-repl")
}

/// Spawn the REPL, write trimmed lines + newline to its stdin, then
/// wait for clean exit.
///
/// **REPL-only pattern**: stdout is `Stdio::null()` to avoid the
/// 64KB OS pipe-buffer deadlock with `piped + wait_with_output()`
/// when input scripts grow past 64KB. Assertions live on stderr so
/// dropping stdout capture is invisible. **One-shot binaries
/// (`crushc`/`crush-run`/`crush-compile`) produce bounded stdout** —
/// don't copy this pattern blindly.
fn run_repl_script(args: &[&str], stdin_lines: &[&str]) -> std::process::Output {
    let mut child = Command::new(repl_bin())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn crush-repl");
    {
        let stdin = child.stdin.as_mut().expect("stdin pipe");
        for line in stdin_lines {
            writeln!(stdin, "{}", line).expect("write to stdin");
        }
        // Drop stdin to send EOF — `.quit` already exits, but a broken
        // input path that hangs the loop will still wake up because the
        // OS closes the pipe.
    }
    child
        .wait_with_output()
        .expect("failed to wait for crush-repl")
}

/// Filter stderr down to the records that look like the `{...}` NDJSON
/// envelope the theme layer emits. Lets the test ignore `[E-PP*]` /
/// `[runtime]` colored badge text that may appear in non-JSON modes or
/// in residual noise from other stderr writes.
fn ndjson_lines(stderr: &str) -> Vec<&str> {
    stderr
        .lines()
        .filter(|l| l.trim_start().starts_with('{'))
        .collect()
}

#[test]
fn crush_repl_emits_json_diagnostic_for_parse_error() {
    // `let = 1` is a single-line, bracket-balanced input that fails
    // parsing: the parser expects an identifier after `let`, sees `=`,
    // emits `UnexpectedToken`. Going through `--message-format json` the
    // REPL's run loop intercepts the typed `Vec<ParseError>` (NOT the
    // flattened anyhow path) and emits one NDJSON record per error via
    // `JsonDiagnostic::parse_error(..)`.
    let output = run_repl_script(&["--message-format", "json"], &["let = 1", ".quit"]);
    assert!(output.status.success(), "REPL `.quit` should exit 0");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let json_lines = ndjson_lines(&stderr);
    assert!(
        !json_lines.is_empty(),
        "expected NDJSON record(s) on stderr for parse error, got: {stderr}"
    );
    let parsed: serde_json::Value =
        serde_json::from_str(json_lines[0]).expect("must be valid JSON");
    let code = parsed["code"].as_str().unwrap_or("");
    assert!(
        code.starts_with("E-PP"),
        "expected E-PP* (parse error code), got: {code}"
    );
    assert_eq!(parsed["level"].as_str(), Some("error"));
    assert!(
        parsed["line"].is_number(),
        "parse error must carry line coordinate, got: {parsed}"
    );
    assert!(
        parsed["col"].is_number(),
        "parse error must carry col coordinate, got: {parsed}"
    );
    let msg = parsed["message"].as_str().unwrap_or("");
    assert!(
        !msg.is_empty(),
        "expected non-empty parser message, got: {msg}"
    );
}

#[test]
fn crush_repl_emits_json_diagnostic_for_runtime_error() {
    // `while true { }` is balanced and parses cleanly, then loops
    // forever until the VM step quota trips. With `--max-steps 50` the
    // trip is immediate, surfacing `VmError::StepQuotaExceeded`. The
    // REPL wraps the VmError synthetically in `RuntimeError::Vm` so
    // the JSON dispatch hits `JsonDiagnostic::runtime_error`'s `E-RT05`
    // arm — same code editors see from `crush-run`'s quota-exceeded path.
    let output = run_repl_script(
        &["--message-format", "json", "--max-steps", "50"],
        &["while true { }", ".quit"],
    );
    assert!(output.status.success(), "REPL `.quit` should exit 0");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let json_lines = ndjson_lines(&stderr);
    assert!(
        !json_lines.is_empty(),
        "expected NDJSON record on stderr for runtime error, got: {stderr}"
    );
    let parsed: serde_json::Value =
        serde_json::from_str(json_lines[0]).expect("must be valid JSON");
    assert_eq!(
        parsed["code"].as_str(),
        Some("E-RT05"),
        "step-quota runtime errors must surface as E-RT05"
    );
    assert_eq!(parsed["level"].as_str(), Some("error"));
    // Pin the `Vm`-arm shape (CRUSH-315): the error text is the `message`,
    // like every other code; `hint` stays empty.
    let message = parsed["message"].as_str().unwrap_or("");
    assert!(
        message.contains("instruction quota"),
        "Vm-arm message must carry the VmError display, got: {:?}",
        parsed["message"]
    );
    assert!(parsed["hint"].is_null(), "Vm-arm carries no hint");
}

#[test]
fn crush_repl_emits_json_diagnostic_for_meta_command_error() {
    // Meta-command errors with NO typed `ParseError` payload (`.foo` —
    // unrecognized directive) bubble up as flat anyhow::Error from
    // `handle_meta_command`'s `MetaCommandError::Other` arm. The REPL's
    // JSON dispatch routes those to blanket `E-IO` — same convention
    // used by `crush-compile` for its non-assembler errors.
    let output = run_repl_script(&["--message-format", "json"], &[".bogus", ".quit"]);
    assert!(output.status.success(), "REPL `.quit` should exit 0");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let json_lines = ndjson_lines(&stderr);
    assert!(
        !json_lines.is_empty(),
        "expected NDJSON record on stderr for meta-command error, got: {stderr}"
    );
    let parsed: serde_json::Value =
        serde_json::from_str(json_lines[0]).expect("must be valid JSON");
    assert_eq!(parsed["code"].as_str(), Some("E-IO"));
    assert!(
        parsed["message"]
            .as_str()
            .unwrap_or("")
            .contains("unknown command"),
        "expected `unknown command` text in message, got: {:?}",
        parsed["message"]
    );
}

#[test]
fn crush_repl_emits_json_diagnostic_for_meta_command_parse_error() {
    // `.type "unterminated` triggers the meta path's parse-error arm:
    // `parse_single_expr` propagates the typed `Vec<ParseError>` with
    // the inner source intact, and the REPL loop's meta-arm emits one
    // NDJSON record per error via `JsonDiagnostic::parse_error`. Same
    // dispatch shape as the top-level eval path.
    let output = run_repl_script(
        &["--message-format", "json"],
        &[".type \"unterminated", ".quit"],
    );
    assert!(output.status.success(), "REPL `.quit` should exit 0");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let json_lines = ndjson_lines(&stderr);
    assert!(
        !json_lines.is_empty(),
        "expected NDJSON record on stderr for meta-command parse error, got: {stderr}"
    );
    let parsed: serde_json::Value =
        serde_json::from_str(json_lines[0]).expect("must be valid JSON");
    let code = parsed["code"].as_str().unwrap_or("");
    assert!(
        code.starts_with("E-PP"),
        "meta-command parse errors must surface as E-PP* (got {code}); \
         blanket E-IO would mean the typed-Vec propagation regressed"
    );
    assert_eq!(parsed["level"].as_str(), Some("error"));
    assert!(
        parsed["line"].is_number(),
        "parse-error records must carry line coordinate, got: {parsed}"
    );
    assert!(
        parsed["col"].is_number(),
        "parse-error records must carry col coordinate, got: {parsed}"
    );
    let msg = parsed["message"].as_str().unwrap_or("");
    assert!(
        !msg.is_empty(),
        "expected non-empty parser message, got: {msg}"
    );
}

#[test]
fn crush_repl_meta_command_parse_error_default_mode_remains_text() {
    // Parallel lockdown: in default text mode the same meta-command
    // parse error surfaces as a themed `[E-PP*]` badge, NOT as a JSON
    // record. Confirms the text/json split inside `run`'s meta-arm.
    let output = run_repl_script(&[], &[".type \"unterminated", ".quit"]);
    assert!(output.status.success(), "REPL `.quit` should exit 0");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        ndjson_lines(&stderr).is_empty(),
        "default text mode unexpectedly emitted JSON on meta-command parse error: {stderr}"
    );
    assert!(
        stderr.lines().any(|l| l.contains("[E-PP")),
        "expected themed `[E-PP*]` badge in text mode, got: {stderr}"
    );
}

#[test]
fn crush_repl_meta_command_error_is_public_api() {
    // Compile-time + minimal-runtime lockdown that `MetaCommandError`
    // is reachable at `crush_lang_sdk::repl::MetaCommandError` AND
    // that the `Parse` struct-variant's fields are `pub` (so external
    // hosts can destructure `MetaCommandError::Parse { source, errors }`
    // in their own dispatch envelopes). If a future contributor
    // regresses the type to private OR the fields to private, this
    // test fails to compile — locking the public surface so host
    // authors don't get silently broken.
    use crush_lang_sdk::repl::MetaCommandError;

    // Parse variant: fields must be destructurable from outside the
    // `repl` module. Empty Vec is enough — we don't need a real
    // `crush_frontend::parser::ParseError` to assert field visibility.
    let parse = MetaCommandError::Parse {
        source: "let = ".to_string(),
        errors: Vec::new(),
    };
    match parse {
        MetaCommandError::Parse { source, errors } => {
            assert_eq!(source, "let = ");
            assert!(errors.is_empty());
        }
        MetaCommandError::Other(_) => {
            panic!("expected Parse variant after construct + match");
        }
    }

    // Other variant: wrapped anyhow::Error must be accessible so
    // hosts can walk the source chain in their own dispatch.
    let other = MetaCommandError::Other(anyhow::anyhow!("smoke-test other"));
    match other {
        MetaCommandError::Other(e) => {
            assert_eq!(e.to_string(), "smoke-test other");
        }
        MetaCommandError::Parse { .. } => {
            panic!("expected Other variant after construct + match");
        }
    }
}

#[test]
fn crush_repl_happy_path_json_mode_emits_no_diagnostic() {
    // Successful literal eval — no NDJSON records on stderr. Guards a
    // regression where a future contributor moves an `eprintln!` outside
    // the dispatch arm and accidentally surfaces a stray
    // `{"code":"E-IO",...}` record on successful evals.
    let output = run_repl_script(&["--message-format", "json"], &["42", ".quit"]);
    assert!(output.status.success(), "REPL `.quit` should exit 0");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        ndjson_lines(&stderr).is_empty(),
        "happy-path JSON mode leaked NDJSON record to stderr: {stderr}"
    );
}

#[test]
fn crush_repl_default_message_format_remains_text() {
    // Default text mode preserves themed `[E-PP*]` badges on stderr so
    // users who don't pass `--message-format` see the same
    // human-readable errors as before this PR.
    let output = run_repl_script(&[], &["let = 1", ".quit"]);
    assert!(output.status.success(), "REPL `.quit` should exit 0");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        ndjson_lines(&stderr).is_empty(),
        "default text mode unexpectedly emitted JSON, got: {stderr}"
    );
    assert!(
        stderr.lines().any(|l| l.contains("[E-PP")),
        "expected themed `[E-PP*]` badge in text mode, got: {stderr}"
    );
}

// CRUSH-113: REPL parity with crush-run — stdlib on without a flag,
// withheld by `--no-stdlib`. Output is a few lines, so unlike
// `run_repl_script` this captures stdout.
fn repl_output(args: &[&str], line: &str) -> (String, String) {
    let mut child = Command::new(repl_bin())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn crush-repl");
    writeln!(child.stdin.as_mut().unwrap(), "{line}\n.quit").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn crush_repl_registers_stdlib_by_default() {
    let line = "io.print(conv.to_str(41 + 1))";
    let (stdout, stderr) = repl_output(&[], line);
    assert!(stdout.contains("42"), "stdout: {stdout}\nstderr: {stderr}");
    assert!(!stderr.contains("conv.to_str"), "stderr: {stderr}");

    let (_, stderr) = repl_output(&["--no-stdlib"], line);
    assert!(
        stderr.contains("conv.to_str"),
        "--no-stdlib must withhold conv.*: {stderr}"
    );
}

#[test]
fn repl_config_refuses_stdlib_when_the_build_lacks_it() {
    use crush_lang_sdk::repl::{ReplConfig, ReplState, evaluate_silent};
    let config = ReplConfig {
        stdlib: true,
        ..ReplConfig::default()
    };
    let result = evaluate_silent("1", &mut ReplState::new(), &config);
    if cfg!(feature = "stdlib") {
        assert!(result.error.is_none(), "{:?}", result.error);
    } else {
        let err = result
            .error
            .expect("stdlib without the feature must be refused");
        assert!(err.contains("'stdlib' feature"), "{err}");
    }
}

fn run_repl_lines_output(args: &[&str], stdin_lines: &[&str]) -> (String, String) {
    let mut child = Command::new(repl_bin())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn crush-repl");
    {
        let stdin = child.stdin.as_mut().expect("stdin pipe");
        for line in stdin_lines {
            writeln!(stdin, "{}", line).expect("write to stdin");
        }
    }
    let out = child
        .wait_with_output()
        .expect("failed to wait for crush-repl");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn crush_repl_imports_capsule_with_src_entry_and_path_dependency() {
    let root = tempfile::tempdir().expect("tempdir");
    let lib_dir = root.path().join("my-lib");
    std::fs::create_dir_all(lib_dir.join("src")).unwrap();
    std::fs::write(
        lib_dir.join("capsule.toml"),
        "[capsule]\nname = \"my-lib\"\nentry = \"src/lib.crush\"\n",
    )
    .unwrap();
    std::fs::write(
        lib_dir.join("src/lib.crush"),
        "pub fn greet(who) { return \"hello \" + who }\n",
    )
    .unwrap();

    let app_dir = root.path().join("app");
    std::fs::create_dir_all(app_dir.join("src")).unwrap();
    std::fs::write(
        app_dir.join("capsule.toml"),
        "[capsule]\nname = \"demo-app\"\nentry = \"src/main.crush\"\n\n[[dependencies]]\nname = \"my-lib\"\npath = \"../my-lib\"\n",
    )
    .unwrap();
    std::fs::write(app_dir.join("src/main.crush"), "pub fn ver() { return 7 }\n").unwrap();

    let app_arg = app_dir.to_string_lossy().into_owned();
    let (stdout, stderr) = run_repl_lines_output(
        &["--no-capsule", "--capsule", &app_arg],
        &[
            "import my_lib",
            "import demo_app",
            "io.print(my_lib.greet(\"world\"))",
            "io.print(demo_app.ver())",
            ".quit",
        ],
    );
    assert!(
        stdout.contains("hello world"),
        "expected my_lib.greet output.\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("7"),
        "expected demo_app.ver output.\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

#[test]
fn crush_repl_meta_commands_capsule_load_imports_reset() {
    let root = tempfile::tempdir().expect("tempdir");
    let cap_dir = root.path().join("pkg");
    std::fs::create_dir_all(cap_dir.join("src")).unwrap();
    std::fs::write(
        cap_dir.join("capsule.toml"),
        "[capsule]\nname = \"tiny\"\nentry = \"src/lib.crush\"\n",
    )
    .unwrap();
    std::fs::write(
        cap_dir.join("src/lib.crush"),
        "pub fn triple(n) { return n * 3 }\n",
    )
    .unwrap();
    let script_file = root.path().join("defs.crush");
    std::fs::write(&script_file, "let base = 10\n").unwrap();

    let cap_cmd = format!(".capsule {}", cap_dir.display());
    let load_cmd = format!(".load {}", script_file.display());
    let (stdout, stderr) = run_repl_lines_output(
        &["--no-capsule"],
        &[
            &cap_cmd,
            "import tiny",
            &load_cmd,
            "io.print(tiny.triple(base))",
            ".imports",
            ".reset",
            "base",
            ".quit",
        ],
    );
    assert!(
        stdout.contains("30"),
        "expected tiny.triple(base) == 30.\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("tiny ->"),
        "expected .imports to list tiny capsule.\nstdout:\n{stdout}"
    );
    assert!(
        stderr.contains("Undefined variable: base"),
        "expected .reset to clear `base`.\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

#[test]
fn crush_repl_opt_in_time_and_fs_grants_are_not_ambient() {
    // Without --time, time.now_ms() must be refused.
    let (_, stderr_no_time) = repl_output(&["--no-capsule"], "time.now_ms()");
    assert!(
        stderr_no_time.contains("time.now_ms"),
        "time.now_ms must not be ambient: {stderr_no_time}"
    );

    // With --time, time.now_ms() succeeds and .caps mentions time.
    let (stdout_time, stderr_time) = run_repl_lines_output(
        &["--no-capsule", "--time"],
        &["io.print(time.now_ms() > 0)", ".caps", ".quit"],
    );
    assert!(
        stdout_time.contains("true"),
        "expected time.now_ms() > 0 == true.\nstdout:\n{stdout_time}\nstderr:\n{stderr_time}"
    );
    assert!(
        stdout_time.contains("time (incl. async.sleep)"),
        "expected .caps to show time grant.\nstdout:\n{stdout_time}"
    );

    // With --fs --fs-root <tmp>, fs.read works inside the sandboxed root.
    let tmp = tempfile::tempdir().expect("tempdir");
    std::fs::write(tmp.path().join("note.txt"), "hello-fs").unwrap();
    let root_arg = tmp.path().to_string_lossy().into_owned();
    let (stdout_fs, stderr_fs) = repl_output(
        &["--no-capsule", "--fs", "--fs-root", &root_arg],
        "io.print(fs.read(\"note.txt\"))",
    );
    assert!(
        stdout_fs.contains("hello-fs"),
        "expected fs.read to return file contents.\nstdout:\n{stdout_fs}\nstderr:\n{stderr_fs}"
    );
}

/// Two structs of one name in one file are an error (CRUSH-191), but a REPL
/// session declares a struct anew on a later line.
#[test]
fn a_struct_may_be_declared_again_on_a_later_line() {
    use crush_lang_sdk::repl::{ReplConfig, ReplState, evaluate_silent};
    let mut state = ReplState::new();
    let config = ReplConfig::default();
    let mut eval = |line: &str| evaluate_silent(line, &mut state, &config);
    for line in [
        "struct P { x }",
        "struct P { y }",
        "impl P { fn double(self) { return self.y * 2 } }",
        "let p = P { y: 7 }",
        "struct Q { x }",
    ] {
        assert_eq!(eval(line).error, None, "{line}");
    }
    let r = eval("print(p.double())");
    assert_eq!(r.error, None);
    assert!(
        r.output.as_deref().unwrap_or("").contains("14"),
        "{:?}",
        r.output
    );

    let r = eval("struct R { x }\nstruct R { y }");
    assert!(
        r.error
            .as_deref()
            .unwrap_or("")
            .contains("already declared at line 1"),
        "{:?}",
        r.error
    );
}
