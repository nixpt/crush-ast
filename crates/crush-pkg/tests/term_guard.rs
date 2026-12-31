//! #731/#738: `crush-pkg --term` holds a TermGuard for the run, so a program
//! that turns raw mode on and then fails (or calls `sys.exit`) leaves a
//! usable terminal. Needs a pseudo-terminal: without one `term.raw(true)` is
//! a documented no-op.

#![cfg(target_os = "linux")]

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::process::{Command, Stdio};

fn pty() -> (OwnedFd, OwnedFd) {
    // SAFETY: plain libc pty calls with checked results.
    unsafe {
        let master = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        assert!(master >= 0, "posix_openpt failed");
        assert_eq!(libc::grantpt(master), 0, "grantpt failed");
        assert_eq!(libc::unlockpt(master), 0, "unlockpt failed");
        let mut name = [0 as libc::c_char; 128];
        assert_eq!(libc::ptsname_r(master, name.as_mut_ptr(), name.len()), 0);
        let slave = libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY);
        assert!(slave >= 0, "open slave failed");
        (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave))
    }
}

/// Raw mode (`cfmakeraw`) clears ECHO and ICANON; cooked mode has both.
fn is_raw(fd: RawFd) -> bool {
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: valid fd and out-parameter.
    assert_eq!(
        unsafe { libc::tcgetattr(fd, &mut t) },
        0,
        "tcgetattr failed"
    );
    t.c_lflag & (libc::ECHO | libc::ICANON) == 0
}

fn run_capsule(body: &str) -> (std::process::ExitStatus, bool) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("capsule.toml"),
        "[capsule]\nname = \"rawdemo\"\nversion = \"0.1.0\"\nentry = \"src/main.crush\"\nlanguage = \"crush\"\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/main.crush"), body).unwrap();
    let (master, slave) = pty();
    let dup = |fd: RawFd| unsafe { OwnedFd::from_raw_fd(libc::dup(fd)) };
    let mut child = Command::new(env!("CARGO_BIN_EXE_crush-pkg"))
        .arg("--term")
        .current_dir(dir.path())
        .stdin(Stdio::from(dup(slave.as_raw_fd())))
        .stdout(Stdio::from(dup(slave.as_raw_fd())))
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn crush-pkg");
    // Drain the terminal so the child never blocks on a full pty buffer.
    let mut reader = std::fs::File::from(dup(master.as_raw_fd()));
    std::thread::spawn(move || {
        use std::io::Read as _;
        let mut buf = [0u8; 4096];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 {
                break;
            }
        }
    });
    let status = child.wait().expect("wait for crush-pkg");
    (status, is_raw(slave.as_raw_fd()))
}

#[test]
fn runtime_error_under_term_restores_the_terminal() {
    let (status, raw) =
        run_capsule("fn main() {\n    term.raw(true)\n    let xs = [1]\n    print(xs[5])\n}\n");
    assert!(!status.success(), "the program fails on purpose");
    assert!(!raw, "ECHO and ICANON must be restored after the error");
}

#[test]
fn sys_exit_under_term_restores_the_terminal() {
    let (status, raw) = run_capsule("fn main() {\n    term.raw(true)\n    sys.exit(3)\n}\n");
    assert_eq!(status.code(), Some(3));
    assert!(!raw, "ECHO and ICANON must be restored after sys.exit");
}
