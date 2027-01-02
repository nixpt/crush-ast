//! Integration tests for the `crush-run` binary and its
//! `--message-format json` diagnostic mode.

use std::process::Command;

fn crush_run_bin() -> &'static str {
    option_env!("CARGO_BIN_EXE_crush-run").unwrap_or("crush-run")
}

fn run_crush_run(args: &[&str]) -> std::process::Output {
    Command::new(crush_run_bin())
        .args(args)
        .output()
        .expect("failed to execute crush-run")
}

#[test]
fn crush_run_emits_json_diagnostic_for_vm_runtime_error() {
    // A source with an infinite loop + a tight step quota produces a
    // RuntimeError::Vm(VmError::StepQuota(..)) which surfaces as
    // {code: "E-RT05", message: "instruction quota exceeded...", hint: "raise
    // the step limit with --max-steps ..."}
    // with the program's path in `file` (CRUSH-315: the text used to be in
    // `hint` with an empty `message`, unlike every other code).
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("loop.crush");
    std::fs::write(&src, "fn main() { while true { let x = 1 } }\n").unwrap();

    let output = run_crush_run(&[
        "run",
        "--message-format",
        "json",
        src.to_str().unwrap(),
        "--max-steps",
        "5",
    ]);
    assert!(
        !output.status.success(),
        "expected non-zero exit on step-quota violation"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr.lines().filter(|l| !l.is_empty()).count(),
        1,
        "expected exactly one NDJSON record, got stderr: {stderr}"
    );
    let parsed: serde_json::Value =
        serde_json::from_str(stderr.lines().next().unwrap()).expect("must be valid JSON");
    assert_eq!(parsed["code"].as_str(), Some("E-RT05"));
    assert_eq!(parsed["level"].as_str(), Some("error"));
    assert!(
        parsed["file"]
            .as_str()
            .is_some_and(|f| f.ends_with("loop.crush")),
        "a runtime error names the program that ran, got: {}",
        parsed["file"]
    );
    assert!(
        parsed["line"].is_null(),
        "the VM does not report source lines"
    );
    assert!(parsed["col"].is_null());
    let message = parsed["message"].as_str().unwrap_or("");
    assert!(
        message.contains("instruction quota"),
        "expected message to carry the VmError display, got: {message}"
    );
    // #723: the record names the flag that lifts the limit.
    assert_eq!(
        parsed["hint"].as_str(),
        Some("raise the step limit with --max-steps N, or --max-steps unlimited")
    );
}

#[test]
fn crush_run_emits_json_diagnostic_for_io_fallback() {
    // A missing file produces a std::io::Error via the `?`-propagation in
    // `run_file`, not a typed RuntimeError. The dispatch path falls back
    // to JsonDiagnostic::generic_error with CODE_IO so editors still see a
    // uniform NDJSON stream.
    let output = run_crush_run(&[
        "run",
        "--message-format",
        "json",
        "/nonexistent/crush-ast-path/missing.crush",
    ]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr.lines().filter(|l| !l.is_empty()).count(),
        1,
        "expected exactly one NDJSON record, got stderr: {stderr}"
    );
    let parsed: serde_json::Value =
        serde_json::from_str(stderr.lines().next().unwrap()).expect("must be valid JSON");
    assert_eq!(parsed["code"].as_str(), Some("E-IO"));
    assert_eq!(parsed["level"].as_str(), Some("error"));
    assert!(
        parsed["file"]
            .as_str()
            .is_some_and(|f| f.ends_with("missing.crush")),
        "the record names the file that could not be run, got: {}",
        parsed["file"]
    );
    assert!(parsed["line"].is_null());
    assert!(parsed["col"].is_null());
}

#[test]
fn crush_run_default_message_format_remains_text() {
    // Default text mode preserves the themed `[runtime]` badge so users
    // who don't pass `--message-format` see the same chain-walked output
    // as before this PR.
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("loop.crush");
    std::fs::write(&src, "fn main() { while true { let x = 1 } }\n").unwrap();

    let output = run_crush_run(&["run", src.to_str().unwrap(), "--max-steps", "5"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.trim_start().starts_with('{'),
        "default mode unexpectedly emitted JSON: {stderr}"
    );
    assert!(
        stderr.contains("[runtime]") || stderr.contains("runtime"),
        "default text mode should keep runtime-themed error, got: {stderr}"
    );
}

/// #723 review: the hint comes from the VM's quota error, not the message
/// text, so a program that throws the same words gets none; the JSON record
/// carries the wall-clock hint too.
#[test]
fn crush_run_quota_hint_only_for_real_quota_errors() {
    let dir = tempfile::tempdir().unwrap();
    let thrown = dir.path().join("thrown.crush");
    std::fs::write(
        &thrown,
        "fn main() {\n    throw \"instruction quota exceeded (5)\"\n}\n",
    )
    .unwrap();
    let out = run_crush_run(&["run", thrown.to_str().unwrap()]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("instruction quota exceeded (5)"),
        "{stderr}"
    );
    assert!(
        !stderr.contains("hint:"),
        "a thrown string is not a quota: {stderr}"
    );

    let src = dir.path().join("loop.crush");
    std::fs::write(&src, "fn main() { while true { let x = 1 } }\n").unwrap();
    let out = run_crush_run(&[
        "run",
        "--message-format",
        "json",
        src.to_str().unwrap(),
        "--max-steps",
        "unlimited",
        "--max-wall-ms",
        "1",
    ]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    let parsed: serde_json::Value =
        serde_json::from_str(stderr.lines().next().unwrap()).expect("must be valid JSON");
    assert!(
        parsed["message"]
            .as_str()
            .unwrap_or("")
            .contains("wall-clock quota exceeded"),
        "{stderr}"
    );
    assert_eq!(
        parsed["hint"].as_str(),
        Some("raise the time limit with --max-wall-ms MS, or --max-wall-ms unlimited")
    );
}

/// #723: a run stopped by a default quota says which flag raises it.
#[test]
fn crush_run_quota_errors_name_the_flag_that_raises_them() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("loop.crush");
    std::fs::write(&src, "fn main() { while true { let x = 1 } }\n").unwrap();

    let steps = run_crush_run(&["run", src.to_str().unwrap(), "--max-steps", "5"]);
    assert!(!steps.status.success());
    let stderr = String::from_utf8_lossy(&steps.stderr);
    assert!(
        stderr.contains("instruction quota exceeded (5)"),
        "{stderr}"
    );
    assert!(
        stderr.contains("hint: raise the step limit with --max-steps N, or --max-steps unlimited"),
        "{stderr}"
    );

    let wall = run_crush_run(&[
        "run",
        src.to_str().unwrap(),
        "--max-steps",
        "unlimited",
        "--max-wall-ms",
        "1",
    ]);
    assert!(!wall.status.success());
    let stderr = String::from_utf8_lossy(&wall.stderr);
    assert!(stderr.contains("wall-clock quota exceeded"), "{stderr}");
    assert!(
        stderr.contains(
            "hint: raise the time limit with --max-wall-ms MS, or --max-wall-ms unlimited"
        ),
        "{stderr}"
    );
}

#[test]
fn crush_run_emits_rt01_for_invalid_cvm1_blob() {
    // `.cvm1` path now routes through `Runtime::run_blob`, which maps
    // `Program::from_blob` failures (bad magic, unsupported version,
    // truncated, bad manifest) to `RuntimeError::LoadBlob` → `E-RT01`
    // in JSON mode. Previously the binary called `Program::from_blob`
    // directly, so the bare `CrushError` fell past the downcast and
    // landed as the generic `E-IO` code — `E-RT01` was unreachable
    // from this CLI.
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("bad.cvm1");
    // 4 bytes ≠ the CVM1 magic header (`"CVM1"`) → `BadMagic` error.
    std::fs::write(&src, b"BADM\x00\x00\x00\x00").unwrap();

    let output = run_crush_run(&["run", "--message-format", "json", src.to_str().unwrap()]);
    assert!(
        !output.status.success(),
        "expected non-zero exit on invalid CVM1 blob"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr.lines().filter(|l| !l.is_empty()).count(),
        1,
        "expected exactly one NDJSON record, got stderr: {stderr}"
    );
    let parsed: serde_json::Value =
        serde_json::from_str(stderr.lines().next().unwrap()).expect("must be valid JSON");
    assert_eq!(parsed["code"].as_str(), Some("E-RT01"));
    assert_eq!(parsed["level"].as_str(), Some("error"));
    assert!(
        parsed["file"].as_str().is_some(),
        "the record names the blob"
    );
    assert!(parsed["line"].is_null());
    assert!(parsed["col"].is_null());
    // `LoadBlob` carries no inner source right now (`Program::from_blob`'s
    // `CrushError` is collapsed into `RuntimeError::LoadBlob.to_string()`
    // rather than chained via `#[source]`). Pinning this contract catches
    // a future contributor who wires `Error::source()` into
    // `JsonDiagnostic::runtime_error` and silently leaks the underlying
    // `BadMagic`/`Truncated` text into both `message` and `hint`.
    assert!(
        parsed["hint"].is_null(),
        "E-RT01 records must not surface an inner-source hint; got: {}",
        parsed["hint"]
    );
    // `LoadBlob` keeps the underlying `BadMagic` text in `message`.
    assert!(
        !parsed["message"].as_str().unwrap_or("").is_empty(),
        "expected non-empty LoadBlob message, got: {}",
        parsed["message"]
    );
}

#[test]
fn crush_run_accepts_valid_cvm1_blob_for_regression() {
    // Happy-path regression guard for the `.cvm1` arm refactor: a real
    // CVM1 blob built via the public `crush_vm::assemble` + `to_blob`
    // API must still load *and* execute through `Runtime::run_blob`.
    // If quotas, host caps, or the load+execute wiring regressed, this
    // test fails before any other dispatch path would notice.
    let program = crush_vm::assemble(
        ".func main\nPUSH_STR \"hi\"\nCAP_CALL \"io.print\" 1\nHALT\n",
        Some(&["io.print"]),
        Some("hello"),
    )
    .expect("assemble should succeed");
    let blob = program.to_blob();

    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("hello.cvm1");
    std::fs::write(&src, &blob).unwrap();

    let output = run_crush_run(&["run", "--cap", "io.print", src.to_str().unwrap()]);
    assert!(
        output.status.success(),
        "expected happy-path exit 0\nstderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout),
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("hi"),
        "expected stdout to contain 'hi' from io.print, got: {stdout}"
    );
}

// #304: `crush-pkg build` writes `target/<name>.cvm`; the same CVM1 blob runs
// under that name (it used to be refused as an unsupported extension).
#[test]
fn crush_run_accepts_crush_pkg_cvm_name() {
    let program = crush_vm::assemble(
        ".func main\nPUSH_STR \"hi\"\nCAP_CALL \"io.print\" 1\nHALT\n",
        Some(&["io.print"]),
        Some("hello"),
    )
    .expect("assemble should succeed");
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("hello.cvm");
    std::fs::write(&src, program.to_blob()).unwrap();

    let output = run_crush_run(&["run", "--cap", "io.print", src.to_str().unwrap()]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("hi"));
}

#[test]
fn crush_run_reads_piped_stdin_through_source_pipeline() {
    use std::io::Write;
    use std::process::Stdio;

    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("read.crush");
    std::fs::write(
        &src,
        "fn main() { let line = io.read(); io.print(line); return 0; }\n",
    )
    .unwrap();

    let mut child = Command::new(crush_run_bin())
        .args(["run", "--cap", "io.read", src.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to execute crush-run");
    child
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(b"piped input\n")
        .expect("write piped input");
    let output = child.wait_with_output().expect("wait for crush-run");

    assert!(
        output.status.success(),
        "io.read source pipeline failed\nstderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout),
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "piped input\n");
}

// CRUSH-239: `io.read_line()` is null only at end of input, so a loop over
// piped stdin survives a blank line in the middle; `io.read()` ("" at EOF) cannot.
#[test]
fn crush_run_io_read_line_distinguishes_blank_line_from_eof() {
    use std::io::Write;
    use std::process::Stdio;

    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("lines.crush");
    std::fs::write(
        &src,
        "fn main() {\n  let n = 0\n  let line = io.read_line()\n  while line != null {\n    n = n + 1\n    io.print(\"[\" + line + \"]\")\n    line = io.read_line()\n  }\n  io.print(n)\n  return 0\n}\n",
    )
    .unwrap();

    let mut child = Command::new(crush_run_bin())
        .args(["run", "--cap", "io.read_line", src.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to execute crush-run");
    child
        .stdin
        .take()
        .expect("stdin pipe")
        .write_all(b"a\n\nb\n")
        .expect("write piped input");
    let output = child.wait_with_output().expect("wait for crush-run");

    assert!(
        output.status.success(),
        "stderr: {}\nstdout: {}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout),
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with("[a]\n[]\n[b]\n3\n"), "got: {stdout:?}");
}

// CRUSH-113: the stdlib is on by default — a conv.* call needs no flag —
// and `--no-stdlib` takes it away again.
#[test]
fn crush_run_registers_stdlib_by_default() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("conv.crush");
    std::fs::write(&src, "fn main() { io.print(conv.to_str(42)); return 0; }\n").unwrap();

    let output = run_crush_run(&["run", src.to_str().unwrap()]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert_eq!(stdout.trim(), "42");

    // The old flag still parses and changes nothing.
    let output = run_crush_run(&["run", "--stdlib", src.to_str().unwrap()]);
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "42");

    let output = run_crush_run(&["run", "--no-stdlib", src.to_str().unwrap()]);
    assert!(
        !output.status.success(),
        "--no-stdlib must withhold conv.to_str"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("conv.to_str"), "stderr: {stderr}");
}

#[test]
fn crush_run_caps_lists_stdlib_as_default() {
    let output = run_crush_run(&["caps"]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("on by default; --no-stdlib to disable"),
        "{stdout}"
    );
}

// CRUSH-151: the fs coreutils run end to end under `--fs`, `fs.cd` stays
// inside `--fs-root`, and without the grant they do not exist.
#[test]
fn crush_run_fs_coreutils_stay_in_the_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    std::fs::create_dir(&root).unwrap();
    let write = |name: &str, body: &str| {
        let path = dir.path().join(name);
        std::fs::write(&path, body).unwrap();
        path.to_str().unwrap().to_string()
    };
    let ok = write(
        "ok.crush",
        r#"fs.mkdir("a/b", true)
fs.cd("a")
fs.touch("b/x.txt")
io.print(fs.pwd())
io.print(fs.find(".", "*.txt"))
fs.cd("..")
io.print(fs.pwd())
"#,
    );
    // crush-run drops stdout when the program fails, so the escape attempt
    // is its own program.
    let escape = write("escape.crush", "fs.cd(\"a\")\nfs.cd(\"../..\")\n");
    let fs_args = |src: &str| {
        let args = ["run", "--fs", "--fs-root", root.to_str().unwrap(), src];
        run_crush_run(&args)
    };

    let output = fs_args(&ok);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(stdout.starts_with("a\n[b/x.txt]\n.\n"), "stdout: {stdout}");
    assert!(root.join("a/b/x.txt").exists());

    let output = fs_args(&escape);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "cd above the root must fail");
    assert!(stderr.contains("escapes sandbox"), "stderr: {stderr}");

    // Without --fs the run is refused before anything executes (CRUSH-243).
    let output = run_crush_run(&["run", &ok]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("nothing was run"), "stderr: {stderr}");
    assert!(
        stderr.contains("--fs: ") && stderr.contains("fs.mkdir"),
        "stderr: {stderr}"
    );
}

#[test]
fn crush_run_caps_lists_fs_coreutils() {
    let stdout = String::from_utf8_lossy(&run_crush_run(&["caps"]).stdout).into_owned();
    for cap in [
        "fs.ls",
        "fs.cat",
        "fs.pwd",
        "fs.cd",
        "fs.mkdir",
        "fs.rm",
        "fs.cp",
        "fs.mv",
        "fs.touch",
        "fs.find",
        "fs.append",
        "fs.is_dir",
        "fs.is_file",
        "fs.stat",
    ] {
        assert!(
            stdout.contains(&format!("  {cap} ")),
            "{cap} missing from caps:\n{stdout}"
        );
    }
}

// CRUSH-155: `caps --json` lists every capability with its effects and grant.
#[test]
fn crush_run_caps_json_lists_effects_and_grants() {
    let output = run_crush_run(&["caps", "--json"]);
    assert!(output.status.success());
    let list: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).unwrap();
    let find = |name: &str| {
        list.iter()
            .find(|c| c["name"] == name)
            .unwrap_or_else(|| panic!("{name} missing"))
            .clone()
    };
    assert_eq!(find("fs.rm")["effects"], serde_json::json!(["fs/write"]));
    assert_eq!(
        find("fs.append")["effects"],
        serde_json::json!(["fs/write"])
    );
    assert_eq!(find("fs.stat")["effects"], serde_json::json!(["fs/read"]));
    assert_eq!(find("fs.rm")["grant"], "--fs");
    assert_eq!(find("conv.to_str")["effects"], serde_json::json!([]));
    assert_eq!(find("io.print")["grant"], "portable");
    assert_eq!(find("time.sleep")["argc"], 1);
    assert!(
        list.iter().all(|c| c["effects"].is_array()),
        "every capability declares its effects"
    );
}

// ── CRUSH-243: declared capabilities, checked before running ───────────────

fn temp_program(body: &str) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tool.crush");
    std::fs::write(&path, body).unwrap();
    let path = path.to_str().unwrap().to_string();
    (dir, path)
}

const TOOL: &str = r#"@capabilities [fs.cat, time.now]
fn main() {
  io.print("starting")
  let t = time.now()
  io.print(str.len(fs.cat("tool.crush")))
  return 0
}
"#;

#[test]
fn crush_run_caps_file_shows_what_a_program_needs_without_running_it() {
    let (_dir, path) = temp_program(TOOL);
    let output = run_crush_run(&["caps", &path]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.contains("declares: fs.cat, time.now"), "{stdout}");
    assert!(stdout.contains("--fs-read-only: fs.cat"), "{stdout}");
    assert!(stdout.contains("--time: time.now"), "{stdout}");
    assert!(stdout.contains("also uses (ambient): io.print"), "{stdout}");
    assert!(
        !stdout.contains("starting"),
        "caps must not run the program: {stdout}"
    );

    let json = run_crush_run(&["caps", "--json", &path]);
    let v: serde_json::Value = serde_json::from_slice(&json.stdout).expect("json");
    assert_eq!(v["declared"], serde_json::json!(["fs.cat", "time.now"]));
    let fs_cat = v["uses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "fs.cat")
        .unwrap();
    assert_eq!(fs_cat["grant"], "--fs-read-only");
    assert_eq!(fs_cat["ambient"], false);
}

#[test]
fn crush_run_fs_read_only_and_cap_fs_grants_issue_652() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_str().unwrap();
    let ro_path = dir.path().join("ro.crush");
    std::fs::write(
        &ro_path,
        r#"fn main() {
  let entries = fs.list(".")
  io.print(len(entries))
  return 0
}
"#,
    )
    .unwrap();
    let rw_path = dir.path().join("rw.crush");
    std::fs::write(
        &rw_path,
        r#"fn main() {
  io.print("should-not-run")
  let entries = fs.list(".")
  fs.write("out.txt", "nope")
  io.print(len(entries))
  return 0
}
"#,
    )
    .unwrap();

    // 1. --fs-read-only runs read-only program
    let ro_out = run_crush_run(&[
        "run",
        "--fs-read-only",
        "--fs-root",
        root,
        ro_path.to_str().unwrap(),
    ]);
    assert!(
        ro_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ro_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&ro_out.stdout).trim(), "2");

    // 2. --cap fs.list alone registers fs.list and runs read-only program
    let cap_out = run_crush_run(&[
        "run",
        "--cap",
        "fs.list",
        "--fs-root",
        root,
        ro_path.to_str().unwrap(),
    ]);
    assert!(
        cap_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&cap_out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&cap_out.stdout).trim(), "2");

    // 3. --fs-read-only refuses write cap at preflight with read-only note
    let rw_ro = run_crush_run(&[
        "run",
        "--fs-read-only",
        "--fs-root",
        root,
        rw_path.to_str().unwrap(),
    ]);
    assert!(!rw_ro.status.success());
    let rw_ro_stdout = String::from_utf8_lossy(&rw_ro.stdout);
    let rw_ro_stderr = String::from_utf8_lossy(&rw_ro.stderr);
    assert!(!rw_ro_stdout.contains("should-not-run"), "{rw_ro_stdout}");
    assert!(
        rw_ro_stderr.contains("--fs: fs.write (this run is read-only)"),
        "{rw_ro_stderr}"
    );
    assert!(!dir.path().join("out.txt").exists());

    // 4. --cap fs.list refuses write cap at preflight with read-only note
    let rw_cap = run_crush_run(&[
        "run",
        "--cap",
        "fs.list",
        "--fs-root",
        root,
        rw_path.to_str().unwrap(),
    ]);
    assert!(!rw_cap.status.success());
    let rw_cap_stderr = String::from_utf8_lossy(&rw_cap.stderr);
    assert!(
        rw_cap_stderr.contains("--fs: fs.write (this run is read-only)"),
        "{rw_cap_stderr}"
    );

    // 5. `crush-run caps` distinguishes read vs write grants
    let caps_out = run_crush_run(&["caps", rw_path.to_str().unwrap()]);
    assert!(caps_out.status.success());
    let caps_stdout = String::from_utf8_lossy(&caps_out.stdout);
    assert!(
        caps_stdout.contains("--fs-read-only: fs.list"),
        "{caps_stdout}"
    );
    assert!(caps_stdout.contains("--fs: fs.write"), "{caps_stdout}");
}

#[test]
fn crush_run_refuses_ungranted_capabilities_before_running_anything() {
    let (dir, path) = temp_program(TOOL);
    let output = run_crush_run(&["run", &path]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(!stdout.contains("starting"), "nothing may run: {stdout}");
    assert!(stderr.contains("[capabilities]"), "{stderr}");
    assert!(
        stderr.contains("--fs-read-only: fs.cat") && stderr.contains("--time: time.now"),
        "{stderr}"
    );

    // One grant short: still refused, naming only the missing one.
    let output = run_crush_run(&["run", "--fs", &path]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("--time: time.now") && !stderr.contains("fs.cat"),
        "{stderr}"
    );

    let root = dir.path().to_str().unwrap();
    let output = run_crush_run(&["run", "--fs", "--fs-root", root, "--time", &path]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(stdout.starts_with("starting\n"), "{stdout}");
}

#[test]
fn crush_run_rejects_a_capability_the_program_did_not_declare() {
    let (_dir, path) = temp_program(
        "@capabilities [fs.cat]\nfn main() { io.print(env.get(\"HOME\")); return 0 }\n",
    );
    let output = run_crush_run(&["run", "--fs", "--env", &path]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("[compile]"), "{stderr}");
    assert!(
        stderr.contains("not declared in @capabilities: env.get"),
        "{stderr}"
    );
}

#[test]
fn crush_run_empty_declaration_allows_only_ambient_capabilities() {
    let (_dir, pure) =
        temp_program("@capabilities []\nfn main() { io.print(str.len(\"abc\")); return 0 }\n");
    let output = run_crush_run(&["run", &pure]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).starts_with("3\n"));

    let (_dir, poly) = temp_program("@capabilities []\nfn main() { @python { x = 1 } return 0 }\n");
    let output = run_crush_run(&["run", "--polyglot", &poly]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("not declared in @capabilities: polyglot.python"),
        "{stderr}"
    );
}

// ── Scripting basics: arguments, exit status, output that survives errors ───

#[test]
fn crush_run_passes_script_arguments_to_sys_args() {
    let (_dir, path) = temp_program(
        "fn main() {\n  let a = sys.args()\n  io.print(len(a))\n  io.print(a[1])\n  io.print(a[2])\n  return 0\n}\n",
    );
    // Flags may follow the arguments; `--` passes one that starts with `-`.
    let output = run_crush_run(&[
        "run",
        &path,
        "one",
        "two words",
        "--max-steps",
        "1000",
        "--",
        "--three",
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "3\ntwo words\n--three\n"
    );
}

#[test]
fn crush_run_exits_with_the_status_given_to_sys_exit() {
    let (_dir, path) = temp_program(
        "fn main() {\n  io.print(\"before\")\n  sys.exit(3)\n  io.print(\"after\")\n  return 0\n}\n",
    );
    let output = run_crush_run(&["run", &path]);
    assert_eq!(output.status.code(), Some(3));
    assert_eq!(String::from_utf8_lossy(&output.stdout), "before\n");
    assert!(!String::from_utf8_lossy(&output.stderr).contains("[runtime]"));

    let (_dir, bad) = temp_program("fn main() { sys.exit(300) }\n");
    let output = run_crush_run(&["run", &bad]);
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("from 0 to 255"));
}

#[test]
fn crush_run_keeps_output_printed_before_a_runtime_error() {
    let (dir, path) = temp_program(
        "fn main() {\n  io.print(\"step 1\")\n  io.print(\"step 2\")\n  let x = fs.cat(\"missing.txt\")\n  return 0\n}\n",
    );
    let root = dir.path().to_str().unwrap();
    let output = run_crush_run(&["run", "--fs", "--fs-root", root, &path]);
    assert!(!output.status.success());
    // It used to print nothing: output was only written once the program ended.
    assert_eq!(String::from_utf8_lossy(&output.stdout), "step 1\nstep 2\n");
}

#[test]
fn crush_run_streams_output_while_the_program_runs() {
    use std::io::{BufRead, BufReader};
    let (_dir, path) = temp_program(
        "fn main() {\n  io.print(\"first\")\n  time.sleep(1500)\n  io.print(\"second\")\n  return 0\n}\n",
    );
    let mut child = Command::new(crush_run_bin())
        .args(["run", "--time", &path])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn crush-run");
    let start = std::time::Instant::now();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert_eq!(lines.next().unwrap().unwrap(), "first");
    let first_at = start.elapsed();
    assert_eq!(lines.next().unwrap().unwrap(), "second");
    child.wait().unwrap();
    assert!(
        first_at < std::time::Duration::from_millis(1200),
        "the first line arrived after {first_at:?}, i.e. only when the program ended"
    );
}

// #389: a `.cvm1` blob streams its output as it runs, like the source path
// (the blob arm used to be suspected of buffering into `VmResult` and dropping it).
#[test]
fn crush_run_streams_output_of_a_cvm1_blob_while_it_runs() {
    use std::io::{BufRead, BufReader};
    let program = crush_vm::assemble(
        ".func main\nPUSH_STR \"first\"\nCAP_CALL \"io.print\" 1\nPUSH 1500\nCAP_CALL \"time.sleep\" 1\nPOP\nPUSH_STR \"second\"\nCAP_CALL \"io.print\" 1\nHALT\n",
        Some(&["io.print", "time.sleep"]),
        Some("stream"),
    )
    .expect("assemble should succeed");
    let dir = tempfile::tempdir().unwrap();
    let blob = dir.path().join("stream.cvm1");
    std::fs::write(&blob, program.to_blob()).unwrap();
    let mut child = Command::new(crush_run_bin())
        .args(["run", "--time", blob.to_str().unwrap()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn crush-run");
    let start = std::time::Instant::now();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    assert_eq!(lines.next().unwrap().unwrap(), "first");
    let first_at = start.elapsed();
    assert_eq!(lines.next().unwrap().unwrap(), "second");
    child.wait().unwrap();
    assert!(
        first_at < std::time::Duration::from_millis(1200),
        "the first line arrived after {first_at:?}, i.e. only when the program ended"
    );
}

#[test]
fn crush_run_fs_write_as_a_statement_and_as_a_value() {
    let (dir, path) = temp_program(
        "fn main() {\n  fs.write(\"a.txt\", \"one\")\n  let r = fs.write(\"b.txt\", \"two\")\n  io.print(r)\n  io.print(fs.cat(\"a.txt\") + fs.cat(\"b.txt\"))\n  return 0\n}\n",
    );
    let root = dir.path().to_str().unwrap();
    let output = run_crush_run(&["run", "--fs", "--fs-root", root, &path]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "null\nonetwo\n");
}

// CRUSH-391 (GitHub issue #370): the repro from the issue — `a.pop()`,
// `io.eprint`, `str.ord` — was rejected up front by the capability check
// ("not available in this host"). All three run now: `e` lands on stderr,
// `65` on stdout, and pop removes and returns the last element.
#[test]
fn crush_run_issue_370_repro_pop_eprint_str_ord() {
    let (_dir, path) = temp_program(
        "fn main() {\n    let a = [1, 2]\n    let x = a.pop()\n    io.eprint(\"e\")\n    print(str.ord(\"A\"))\n}\n",
    );
    let output = run_crush_run(&["run", &path]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stdout, "65\n", "str.ord(\"A\") is 65, on stdout");
    assert!(
        stdout.lines().all(|l| l != "e"),
        "the eprint text must not leak to stdout"
    );
    assert_eq!(
        stderr, "e\n",
        "io.eprint writes to stderr (and only stderr)"
    );
}

// CRUSH-391: pop's contract end to end — the element is the value, the array
// shrinks, an empty array pops null.
#[test]
fn crush_run_method_pop_removes_and_returns_the_last_element() {
    let (_dir, path) = temp_program(
        "fn main() {\n    let a = [1, 2, 3]\n    let x = a.pop()\n    print(x)\n    print(len(a))\n    print(a.pop())\n    let empty = []\n    print(empty.pop())\n}\n",
    );
    let output = run_crush_run(&["run", &path]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout), "3\n2\n2\nnull\n");
}

// CRUSH-391: the built-ins show up in the `caps` listing, and the issue's
// repro program needs no grants — everything it uses is ambient.
#[test]
fn crush_run_caps_lists_pop_and_str_ord_chr_as_ambient() {
    let output = run_crush_run(&["caps"]);
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        text.contains("str.ord/chr"),
        "caps should list str.ord/chr, got: {text}"
    );
    assert!(
        text.contains("push/pop"),
        "caps should list push/pop, got: {text}"
    );

    let (_dir, path) = temp_program(
        "fn main() {\n    let a = [1, 2]\n    let x = a.pop()\n    io.eprint(\"e\")\n    print(str.ord(\"A\"))\n}\n",
    );
    let output = run_crush_run(&["caps", &path]);
    let text = String::from_utf8_lossy(&output.stdout);
    for name in ["pop", "str.ord", "io.eprint"] {
        assert!(
            text.contains(name),
            "{name} should appear in the program's caps listing, got: {text}"
        );
    }
    assert!(
        text.contains("needs no grants"),
        "every capability the repro uses is ambient, got: {text}"
    );
    assert!(
        !text.contains("not available in this host"),
        "none of the repro's capabilities may be refused any more, got: {text}"
    );
}

/// `--max-wall-ms` (#505): a bounded run is killed at its own budget, `0`
/// stays fail-closed, `unlimited` runs blocking caps without overflowing a
/// deadline, and a bad value is a usage error.
#[test]
fn crush_run_max_wall_ms_bounds_lifts_and_validates() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("sleep.crush");
    std::fs::write(&src, "fn main() { time.sleep(400)\n print(\"woke\") }\n").unwrap();
    let path = src.to_str().unwrap();
    let run = |wall: &str| {
        Command::new(crush_run_bin())
            .args(["run", "--time", "--max-wall-ms", wall, path])
            .stdin(std::process::Stdio::null())
            .output()
            .expect("failed to execute crush-run")
    };

    let bounded = run("150");
    assert!(
        !bounded.status.success(),
        "a 400 ms sleep must not fit 150 ms"
    );
    let err = String::from_utf8_lossy(&bounded.stderr);
    assert!(err.contains("150ms wall-clock quota"), "stderr: {err}");

    let zero = run("0");
    assert!(!zero.status.success(), "0 is no budget, not unlimited");

    for wall in ["unlimited", "UNLIMITED", "5000"] {
        let ok = run(wall);
        assert!(
            ok.status.success(),
            "--max-wall-ms {wall}: {}",
            String::from_utf8_lossy(&ok.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&ok.stdout), "woke\n");
    }

    let bad = run("forever");
    assert!(!bad.status.success());
    let err = String::from_utf8_lossy(&bad.stderr);
    assert!(err.contains("`unlimited`"), "stderr: {err}");
}

/// #723: plain `crush-run run` sets no instruction quota, so a program that
/// needs well over `Quotas::default()`'s 1M steps finishes; `--max-steps N`
/// still sets one, and `--max-steps unlimited` (#505) is accepted.
#[test]
fn crush_run_has_no_default_step_quota() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("count.crush");
    std::fs::write(
        &src,
        "fn main() { let i = 0\n while i < 1500000 { i = i + 1 }\n print(i) }\n",
    )
    .unwrap();
    let path = src.to_str().unwrap();
    for args in [
        vec!["run", path],
        vec!["run", "--max-steps", "unlimited", path],
    ] {
        let out = run_crush_run(&args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&out.stdout), "1500000\n");
    }
    let capped = run_crush_run(&["run", "--max-steps", "1000000", path]);
    assert!(
        !capped.status.success(),
        "an explicit --max-steps still applies"
    );
    assert!(
        String::from_utf8_lossy(&capped.stderr).contains("instruction quota exceeded (1000000)"),
        "{}",
        String::from_utf8_lossy(&capped.stderr)
    );
}
