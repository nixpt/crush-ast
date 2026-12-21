//! #636: the `term.*` capability surface, granted by `--term`.
//!
//! Key input is scripted through the host-queued byte source
//! (`HostCapsBuilder::term_input`), so these tests never touch a real
//! terminal; escape sequences for arrows and the null-on-timeout and
//! null-on-EOF rules are exercised against the same decoder a pipe takes.

use crush_lang_sdk::{HostCapsBuilder, Runtime};
use std::io::Write as _;
use std::process::{Command, Stdio};

fn run_with_term(source: &str, keys: &str) -> Result<String, String> {
    let program =
        crush_lang_sdk::compile::compile_crush_source(source).map_err(|e| e.to_string())?;
    Runtime::new()
        .with_host_caps(HostCapsBuilder::new().term(true).term_input(keys).build())
        .run(&program)
        .map(|r| r.output)
        .map_err(|e| e.to_string())
}

/// Run `source` with `--term` and `stdin` piped in, the way a shell would.
/// Real stdin is the only way to test what `io.read`/`io.read_line` see, so
/// this goes through the built binary rather than the in-process runtime.
fn run_piped(source: &str, stdin: &str) -> String {
    let bin = option_env!("CARGO_BIN_EXE_crush-run").unwrap_or("crush-run");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("term_mix.crush");
    std::fs::write(&path, source).unwrap();
    let mut child = Command::new(bin)
        .args(["run", "--term", path.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn crush-run");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .expect("write keys");
    let out = child.wait_with_output().expect("wait");
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A game loop reading single keys: printable characters, Enter, an arrow
/// escape sequence, Backspace, then end of input.
#[test]
fn read_key_serves_printable_named_and_escape_keys() {
    let out = run_with_term(
        r#"
fn main() {
  let k = term.read_key(0)
  if k == null { print("end") } else { print(k) }
  let k = term.read_key(0)
  if k == null { print("end") } else { print(k) }
  let k = term.read_key(0)
  if k == null { print("end") } else { print(k) }
  let k = term.read_key(0)
  if k == null { print("end") } else { print(k) }
  let k = term.read_key(0)
  if k == null { print("end") } else { print(k) }
  let k = term.read_key(0)
  if k == null { print("end") } else { print(k) }
}
"#,
        "a\r\x1b[A\x7f",
    )
    .expect("runs");
    assert_eq!(out, "a\nEnter\nArrowUp\nBackspace\nend\nend\n");
}

/// Modifier keys come through with lowercase prefixes; 0x03 (the byte a raw
/// terminal sends for Ctrl-C) is "ctrl+c", not a signal.
#[test]
fn read_key_decodes_modifier_keys() {
    let out = run_with_term(
        r#"
fn main() {
  print(term.read_key(0))
  print(term.read_key(0))
  print(term.read_key(0))
}
"#,
        "\x03\x1b[1;5A\x1bOA",
    )
    .expect("runs");
    assert_eq!(out, "ctrl+c\nctrl+ArrowUp\nArrowUp\n");
}

/// Timeout 0 with no queued input returns null (polls, never blocks), and
/// running out of a script is end of input, also null.
#[test]
fn timeout_zero_with_no_input_is_null() {
    let out = run_with_term(
        r#"
fn main() {
  print(term.read_key(0))
  print(term.read_key(-1))
  print(term.read_key(5))
}
"#,
        "",
    )
    .expect("runs");
    assert_eq!(out, "null\nnull\nnull\n");
}

/// `term.size` gives the documented 80×24 default when there is no terminal
/// to ask (tests have none).
#[test]
fn size_reports_the_documented_default() {
    let out = run_with_term(
        r#"
fn main() {
  let sz = term.size()
  print(sz.cols + "x" + sz.rows)
}
"#,
        "",
    )
    .expect("runs");
    assert_eq!(out, "80x24\n");
}

/// `term.raw` is a no-op without a TTY and never errors; `term.size` gives
/// the documented 80×24 default.
#[test]
fn raw_is_a_noop_and_size_defaults_without_a_tty() {
    let out = run_with_term(
        r#"
fn main() {
  term.raw(true)
  term.raw(false)
  let sz = term.size()
  print(sz.cols + "x" + sz.rows)
}
"#,
        "",
    )
    .expect("runs");
    assert_eq!(out, "80x24\n");
}

/// A program must not pass a non-int timeout.
#[test]
fn read_key_rejects_non_int_timeouts() {
    let err = run_with_term(
        r#"
fn main() {
  term.read_key("soon")
}
"#,
        "",
    )
    .expect_err("refused");
    assert!(err.contains("term.read_key: expected int timeout"), "{err}");
}

/// Probe: the builder's queued bytes must reach the registered cap.
#[test]
fn probe_builder_wiring() {
    let caps = HostCapsBuilder::new().term(true).term_input("a").build();
    let names: Vec<String> = caps.names().map(|n| n.to_string()).collect();
    assert!(
        names.iter().any(|n| n == "term.read_key"),
        "term.read_key not registered; names={names:?}"
    );
    let out = run_with_term(
        r#"
fn main() {
  print(term.read_key(0))
}
"#,
        "a",
    )
    .expect("runs");
    assert_eq!(out, "a\n");
}

/// Preflight names `--term` for a program that uses term.* (the same shape
/// as the `--fs` / `--time` refusals), and the grant satisfies it.
#[test]
fn missing_grant_is_named_and_the_grant_satisfies_it() {
    let program = crush_lang_sdk::compile::compile_crush_source("fn main() { term.read_key(0) }")
        .expect("compiles");
    let without =
        crush_lang_sdk::effects::missing_grants(&program, Some(&HostCapsBuilder::new().build()))
            .expect("preflight runs");
    assert_eq!(without.len(), 1, "{without:?}");
    assert_eq!(without[0].capability, "term.read_key");
    assert_eq!(without[0].grant, Some("--term"));

    let with = crush_lang_sdk::effects::missing_grants(
        &program,
        Some(&HostCapsBuilder::new().term(true).build()),
    )
    .expect("preflight runs");
    assert!(with.is_empty(), "{with:?}");
}

/// `io.flush` is ambient (a portable builtin, like `io.write`): it runs with
/// no grant at all.
#[test]
fn io_flush_is_ambient() {
    let program = crush_lang_sdk::compile::compile_crush_source(
        r#"
fn main() {
  io.write("frame ")
  io.flush()
  print("done")
}
"#,
    )
    .expect("compiles");
    let runtime = Runtime::new().with_host_caps(HostCapsBuilder::new().build());
    assert_eq!(runtime.run(&program).expect("runs").output, "frame done\n");
    // And the catalog files io.flush under no grant: it is a VM builtin.
    let catalog = crush_lang_sdk::effects::catalog();
    let flush = catalog
        .iter()
        .find(|c| c.name == "io.flush")
        .expect("io.flush is listed");
    assert_eq!(flush.grant, "portable", "io.flush must stay ambient");
}

// ─────────────────────────────────────────────────────────────────────────────
// #636 review: term.read_key and io.read_line share one stdin reader
// ─────────────────────────────────────────────────────────────────────────────

/// A key read first, then lines: the bytes the decoder stopped at must start
/// the next line rather than being swallowed. Before the shared queue, the
/// second and third reads here came back null.
#[test]
fn a_key_then_lines_keeps_the_rest_of_the_input() {
    let out = run_piped(
        r#"
fn main() {
  print(term.read_key(100))
  print(io.read_line())
  print(io.read_line())
}
"#,
        "ab\nline2\n",
    );
    assert_eq!(out, "a\nb\nline2\n");
}

/// A line read first, then a key: `std::io::Stdin` used to buffer the rest of
/// the input, so the key read saw nothing and returned null.
#[test]
fn a_line_then_a_key_keeps_the_rest_of_the_input() {
    let out = run_piped(
        r#"
fn main() {
  print(io.read_line())
  print(term.read_key(100))
}
"#,
        "first\nZ",
    );
    assert_eq!(out, "first\nZ\n");
}

/// The same sharing with `io.read` (the empty-string-EOF sibling), and a line
/// read *after* keys consumed mid-line.
#[test]
fn keys_mix_with_io_read_too() {
    let out = run_piped(
        r#"
fn main() {
  print(term.read_key(100))
  print(term.read_key(100))
  print(io.read())
}
"#,
        "xyrest\n",
    );
    assert_eq!(out, "x\ny\nrest\n");
}

/// Track A: `term.read_key(timeout_ms)` parks only the calling green thread so
/// a spawned ticker task keeps running while main waits for keyboard input.
#[test]
fn term_read_key_does_not_block_spawned_ticker() {
    let source = r#"
fn ticker() {
  await async.sleep(30)
  print("tick")
}

fn main() {
  let t = spawn ticker()
  let k = term.read_key(250)
  print("key=" + str.concat("", k))
  await t
}
"#;
    let bin = option_env!("CARGO_BIN_EXE_crush-run").unwrap_or("crush-run");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("term_ticker.crush");
    std::fs::write(&path, source).unwrap();
    let mut child = Command::new(bin)
        .args(["run", "--term", "--time", path.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn crush-run");
    // Keep stdin open (no input, no EOF) until the child finishes its timeout.
    let _keep_stdin_open = child.stdin.take();
    let out = child.wait_with_output().expect("wait");
    drop(_keep_stdin_open);
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        stdout, "tick\nkey=null\n",
        "spawned ticker should print before term.read_key(250) times out"
    );
}
