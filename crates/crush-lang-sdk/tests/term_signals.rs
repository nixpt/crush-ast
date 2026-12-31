//! #636 review: a signal from outside must not leave the terminal raw.
//!
//! The test runs this test binary again as a child, with a pseudo-terminal as
//! its stdin/stdout, turns raw mode on, sends the signal from outside, and
//! checks the terminal state once the child is gone. A pty is the only honest
//! way to test this: without a terminal `term.raw(true)` is a documented no-op.
//!
//! The child is the same binary re-invoked with `--exact` and an env marker,
//! so the handler code is the real one, installed by the real `TermGuard`.

#![cfg(all(unix, target_os = "linux", feature = "term"))]

use std::io::BufRead as _;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::ExitStatusExt as _;
use std::process::{Command, Stdio};
use std::time::Duration;

/// A terminal pair: the test keeps `slave` to inspect it, the child gets its
/// own duplicates of it as stdin and stdout.
struct Pty {
    master: OwnedFd,
    slave: OwnedFd,
}

fn pty() -> Pty {
    // SAFETY: plain libc pty calls with checked results.
    unsafe {
        let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        assert!(master >= 0, "posix_openpt failed");
        assert_eq!(libc::grantpt(master), 0, "grantpt failed");
        assert_eq!(libc::unlockpt(master), 0, "unlockpt failed");
        let mut name = [0 as libc::c_char; 128];
        assert_eq!(
            libc::ptsname_r(master, name.as_mut_ptr(), name.len()),
            0,
            "ptsname_r failed"
        );
        let slave = libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY);
        assert!(slave >= 0, "open slave failed");
        Pty {
            master: OwnedFd::from_raw_fd(master),
            slave: OwnedFd::from_raw_fd(slave),
        }
    }
}

fn termios_of(fd: RawFd) -> libc::termios {
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: valid fd and out-parameter.
    assert_eq!(
        unsafe { libc::tcgetattr(fd, &mut t) },
        0,
        "tcgetattr failed"
    );
    t
}

/// Raw mode (`cfmakeraw`) clears ECHO and ICANON; cooked mode has both.
fn is_raw(fd: RawFd) -> bool {
    termios_of(fd).c_lflag & (libc::ECHO | libc::ICANON) == 0
}

/// Run the child far enough for it to be raw, then signal it from outside and
/// require both the terminal state and the exit status to be right.
fn signal_restores(sig: libc::c_int) {
    if std::env::var_os("CRUSH_TERM_PTY_CHILD").is_some() {
        return; // this is the child's own harness pass
    }
    let pty = pty();
    let dup = |fd: RawFd| unsafe { OwnedFd::from_raw_fd(libc::dup(fd)) };
    let mut child = Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", "child_holds_raw_until_signalled", "--nocapture"])
        .env("CRUSH_TERM_PTY_CHILD", "1")
        .stdin(Stdio::from(dup(pty.slave.as_raw_fd())))
        .stdout(Stdio::from(dup(pty.slave.as_raw_fd())))
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn child");
    // Wait for the child to say raw mode is on.
    let mut stderr = std::io::BufReader::new(child.stderr.take().expect("stderr piped"));
    let mut line = String::new();
    loop {
        line.clear();
        let n = stderr.read_line(&mut line).expect("read child stderr");
        assert!(n > 0, "child exited before raw mode was on");
        if line.trim() == "raw" {
            break;
        }
    }
    assert!(
        is_raw(pty.slave.as_raw_fd()),
        "child should have put the terminal in raw mode"
    );
    // SAFETY: the pid is live; a signal is exactly what this test is about.
    unsafe { libc::kill(child.id() as libc::pid_t, sig) };
    let status = child.wait().expect("wait for child");
    assert_eq!(
        status.signal(),
        Some(sig),
        "the child must die by the signal it was sent, not swallow it"
    );
    assert!(
        !is_raw(pty.slave.as_raw_fd()),
        "ECHO and ICANON must be restored after the signal"
    );
}

#[test]
fn signals_restore_the_terminal() {
    // The four a supervisor, `kill` or a closing terminal sends; SIGKILL
    // cannot be handled by anyone.
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGQUIT] {
        signal_restores(sig);
    }
}

/// The handler `sig` has in this process.
fn handler(sig: libc::c_int) -> libc::sighandler_t {
    // SAFETY: a null new action only queries.
    unsafe {
        let mut now: libc::sigaction = std::mem::zeroed();
        assert_eq!(libc::sigaction(sig, std::ptr::null(), &mut now), 0);
        now.sa_sigaction
    }
}

/// #731: nested guards share one set of handlers, and the last one to go puts
/// back what was there before the first.
#[test]
fn the_last_guard_puts_the_previous_signal_handlers_back() {
    if std::env::var_os("CRUSH_TERM_PTY_CHILD").is_some() {
        return;
    }
    let before = handler(libc::SIGTERM);
    let outer = crush_lang_sdk::term::TermGuard::install();
    let ours = handler(libc::SIGTERM);
    assert_ne!(ours, before);
    drop(crush_lang_sdk::term::TermGuard::install());
    assert_eq!(handler(libc::SIGTERM), ours, "the outer guard still holds");
    drop(outer);
    assert_eq!(handler(libc::SIGTERM), before);
}

/// Read what the child wrote to the terminal until `want` shows up, and keep
/// what came after it in `seen` for the next call.
#[cfg(feature = "debug")]
fn read_until(master: RawFd, seen: &mut String, want: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !seen.contains(want) {
        assert!(
            std::time::Instant::now() < deadline,
            "no `{want}` in: {seen}"
        );
        let mut poll = libc::pollfd {
            fd: master,
            events: libc::POLLIN,
            revents: 0,
        };
        let mut buf = [0u8; 1024];
        // SAFETY: a valid pollfd and buffer on a live descriptor.
        let n = unsafe {
            if libc::poll(&mut poll, 1, 100) <= 0 {
                continue;
            }
            libc::read(master, buf.as_mut_ptr().cast(), buf.len())
        };
        assert!(n > 0, "the terminal closed before `{want}`: {seen}");
        seen.push_str(&String::from_utf8_lossy(&buf[..n as usize]));
    }
    let end = seen.find(want).unwrap() + want.len();
    seen.drain(..end);
}

/// #731: `crush-debug --term` stopped inside a raw-mode program still has a
/// usable prompt, the program gets raw mode back when it goes on, and the
/// terminal is normal at the end.
#[cfg(feature = "debug")]
#[test]
fn debugger_prompt_is_cooked_while_the_program_is_raw() {
    if std::env::var_os("CRUSH_TERM_PTY_CHILD").is_some() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("keys.crush");
    std::fs::write(
        &src,
        "fn main() {\n    term.raw(true)\n    let k = term.read_key(-1)\n    print(\"key=\" + k)\n}\n",
    )
    .unwrap();
    let pty = pty();
    let dup = |fd: RawFd| unsafe { OwnedFd::from_raw_fd(libc::dup(fd)) };
    let mut child = Command::new(env!("CARGO_BIN_EXE_crush-debug"))
        .args([src.to_str().unwrap(), "--step", "--term", "--break", "3"])
        .stdin(Stdio::from(dup(pty.slave.as_raw_fd())))
        .stdout(Stdio::from(dup(pty.slave.as_raw_fd())))
        .stderr(Stdio::piped())
        .spawn()
        .expect("run crush-debug");
    let master = pty.master.as_raw_fd();
    let mut seen = String::new();
    let send = |text: &str| {
        // SAFETY: a valid buffer on a live descriptor.
        let n = unsafe { libc::write(master, text.as_ptr().cast(), text.len()) };
        assert_eq!(n, text.len() as isize);
    };
    let wait_for_raw = |want: bool| {
        for _ in 0..300 {
            if is_raw(pty.slave.as_raw_fd()) == want {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("the terminal never got to raw={want}");
    };

    send("continue\n");
    read_until(master, &mut seen, "hit breakpoint");
    read_until(master, &mut seen, "cru-s-debugger> ");
    wait_for_raw(false);
    // `\r` is what the Enter key sends; only a cooked terminal makes it a newline.
    send("continue\r");
    wait_for_raw(true);
    send("x");
    read_until(master, &mut seen, "key=x");
    read_until(master, &mut seen, "cru-s-debugger> ");
    send("quit\r");
    assert!(child.wait().expect("wait for crush-debug").success());
    assert!(!is_raw(pty.slave.as_raw_fd()));
}

/// The child half, run only when the parent set the marker.
#[test]
fn child_holds_raw_until_signalled() {
    if std::env::var_os("CRUSH_TERM_PTY_CHILD").is_none() {
        return;
    }
    use crush_vm::HostCap as _;
    let _guard = crush_lang_sdk::term::TermGuard::install();
    crush_lang_sdk::term::TermRawCap
        .call(vec![crush_vm::vm::Value::Bool(true)])
        .expect("raw mode on");
    eprintln!("raw");
    // Die by the test harness timeout if the signal never arrives.
    std::thread::sleep(Duration::from_secs(60));
}

/// #731: `sys.exit(code)` ends the process with `std::process::exit`, which
/// skips `crush-run`'s term guard, so a program that turned raw mode on and
/// then called `sys.exit` used to leave the terminal raw.
#[test]
fn sys_exit_under_term_restores_the_terminal() {
    if std::env::var_os("CRUSH_TERM_PTY_CHILD").is_some() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("raw_exit.crush");
    std::fs::write(
        &src,
        "fn main() {\n    term.raw(true)\n    sys.exit(3)\n}\n",
    )
    .unwrap();
    let pty = pty();
    let dup = |fd: RawFd| unsafe { OwnedFd::from_raw_fd(libc::dup(fd)) };
    let status = Command::new(env!("CARGO_BIN_EXE_crush-run"))
        .args(["run", src.to_str().unwrap(), "--term"])
        .stdin(Stdio::from(dup(pty.slave.as_raw_fd())))
        .stdout(Stdio::from(dup(pty.slave.as_raw_fd())))
        .stderr(Stdio::piped())
        .status()
        .expect("run crush-run");
    assert_eq!(status.code(), Some(3), "sys.exit's code is the exit status");
    assert!(
        !is_raw(pty.slave.as_raw_fd()),
        "ECHO and ICANON must be restored after sys.exit"
    );
}

/// Run `bin args` on a pty (stdin, stdout and stderr). Each `(wait_for,
/// bytes)` step waits until the output has shown `wait_for` that many times in
/// all (empty: no wait), then types `bytes`. Output is drained throughout so
/// the child never blocks; returns its exit status.
fn run_on_pty(
    pty: &Pty,
    bin: &str,
    args: &[&str],
    envs: &[(&str, &std::path::Path)],
    steps: &[(&str, &[u8])],
) -> std::process::ExitStatus {
    use std::io::{Read as _, Write as _};
    use std::sync::{Arc, Mutex};
    let dup = |fd: RawFd| unsafe { OwnedFd::from_raw_fd(libc::dup(fd)) };
    let mut child = Command::new(bin)
        .args(args)
        .envs(envs.iter().map(|(k, v)| (*k, *v)))
        .stdin(Stdio::from(dup(pty.slave.as_raw_fd())))
        .stdout(Stdio::from(dup(pty.slave.as_raw_fd())))
        .stderr(Stdio::from(dup(pty.slave.as_raw_fd())))
        .spawn()
        .expect("spawn");
    let mut master = std::fs::File::from(dup(pty.master.as_raw_fd()));
    let mut reader = master.try_clone().expect("clone pty master");
    let seen = Arc::new(Mutex::new(String::new()));
    let sink = seen.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
            sink.lock()
                .unwrap()
                .push_str(&String::from_utf8_lossy(&buf[..n]));
        }
    });
    let start = std::time::Instant::now();
    let mut waited: std::collections::HashMap<&str, usize> = Default::default();
    for (wait_for, bytes) in steps {
        if !wait_for.is_empty() {
            let want = {
                let n = waited.entry(wait_for).or_default();
                *n += 1;
                *n
            };
            while seen.lock().unwrap().matches(wait_for).count() < want {
                assert!(
                    start.elapsed() < Duration::from_secs(30),
                    "{bin} never showed {wait_for:?} {want} time(s): {:?}",
                    seen.lock().unwrap()
                );
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        master.write_all(bytes).expect("write to pty");
    }
    loop {
        if let Some(status) = child.try_wait().expect("wait") {
            return status;
        }
        assert!(
            start.elapsed() < Duration::from_secs(30),
            "{bin} did not exit: {:?}",
            seen.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// #738 review: a second `term.raw(true)` used to save the already-raw
/// state as "the original", so the restore at exit left the terminal raw.
#[test]
fn raw_twice_under_term_restores_the_terminal() {
    if std::env::var_os("CRUSH_TERM_PTY_CHILD").is_some() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("raw_twice.crush");
    std::fs::write(
        &src,
        "fn main() {\n    term.raw(true)\n    term.raw(true)\n    print(1)\n}\n",
    )
    .unwrap();
    let pty = pty();
    let status = run_on_pty(
        &pty,
        env!("CARGO_BIN_EXE_crush-run"),
        &["run", src.to_str().unwrap(), "--term"],
        &[],
        &[],
    );
    assert!(status.success());
    assert!(
        !is_raw(pty.slave.as_raw_fd()),
        "ECHO and ICANON must be restored"
    );
}

/// #731/#738: `crush-repl --term` holds a TermGuard for the session, and the
/// REPL re-running `term.raw(true)` on later lines keeps the original state.
#[test]
fn repl_under_term_restores_the_terminal() {
    if std::env::var_os("CRUSH_TERM_PTY_CHILD").is_some() {
        return;
    }
    let pty = pty();
    // The line editor turns bracketed paste on (`ESC[?2004h`) each time it
    // starts reading a line; at each: a line that turns raw mode on, another
    // line, then Ctrl-D (end of input). History goes to a scratch cache dir.
    let cache = tempfile::tempdir().unwrap();
    let status = run_on_pty(
        &pty,
        env!("CARGO_BIN_EXE_crush-repl"),
        &["--term"],
        &[("XDG_CACHE_HOME", cache.path())],
        &[
            ("\x1b[?2004h", b"term.raw(true)\r"),
            ("\x1b[?2004h", b"let x = 1\r"),
            ("\x1b[?2004h", b"\x04"),
        ],
    );
    assert!(status.success(), "crush-repl exit: {status:?}");
    assert!(
        !is_raw(pty.slave.as_raw_fd()),
        "ECHO and ICANON must be restored"
    );
}

/// #738 review: a signalled `--term` run that never used raw mode writes no
/// reset bytes to stdout (a piped stdout used to get `ESC[0m ESC[?25h`).
#[test]
fn signal_without_raw_writes_nothing_to_stdout() {
    if std::env::var_os("CRUSH_TERM_PTY_CHILD").is_some() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("spin.crush");
    std::fs::write(&src, "fn main() {\n    while true { let x = 1 }\n}\n").unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_crush-run"))
        .args([
            "run",
            src.to_str().unwrap(),
            "--term",
            "--max-steps",
            "unlimited",
            "--max-wall-ms",
            "unlimited",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn crush-run");
    std::thread::sleep(Duration::from_millis(800));
    // SAFETY: the pid is live; the signal is what this test is about.
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    let out = child.wait_with_output().expect("wait");
    assert_eq!(out.status.signal(), Some(libc::SIGTERM));
    assert!(
        out.stdout.is_empty(),
        "stray stdout bytes: {:?}",
        out.stdout
    );
}
