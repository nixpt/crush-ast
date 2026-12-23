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
    _master: OwnedFd,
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
            _master: OwnedFd::from_raw_fd(master),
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
    std::fs::write(&src, "fn main() {\n    term.raw(true)\n    sys.exit(3)\n}\n").unwrap();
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
