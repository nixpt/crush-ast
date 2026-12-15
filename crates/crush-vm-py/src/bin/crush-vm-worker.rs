//! CRUSH-696: the VM worker the wheel runs inside a zandbox sandbox.
//!
//! Reads requests on its stdin pipe and answers on stdout, until EOF. Before
//! any guest code runs it MOVES the control pipe off fd 0 and points fd 0 at
//! /dev/null, so a guest `io.read` sees an empty stdin (F2), never the host's
//! and never this channel.
#[path = "../proto.rs"]
mod proto;

use std::fs::File;
use std::io::{self, BufReader, Write};
use std::os::fd::FromRawFd;

fn main() -> io::Result<()> {
    // A guest crash must not produce a core file (it holds the guest's
    // memory) and must not stall behind a core-dump handler.
    let no_core = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: setrlimit with a valid pointer.
    unsafe { libc::setrlimit(libc::RLIMIT_CORE, &no_core) };
    // SAFETY: plain fd juggling at process start, single-threaded.
    let ctl = unsafe {
        let ctl = libc::dup(0);
        if ctl < 0 {
            return Err(io::Error::last_os_error());
        }
        let null = libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY);
        if null < 0 || libc::dup2(null, 0) < 0 {
            return Err(io::Error::last_os_error());
        }
        libc::close(null);
        File::from_raw_fd(ctl)
    };
    let mut input = BufReader::new(ctl);
    let mut out = io::stdout().lock();
    loop {
        let blob = match proto::read_part(&mut input) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(e) => return Err(e),
        };
        let req = proto::read_part(&mut input)?;
        let req: serde_json::Value = serde_json::from_slice(&req).unwrap_or_default();
        // This process is PID 1 of its namespace, and PID 1 does not die of a
        // SIGSEGV it caused (the kernel keeps re-delivering it: the guest
        // would spin until the host's deadline). So the guest runs in a
        // forked child: a crash kills only that child, this process reports
        // it and stays up for the next request, and nothing a run leaked
        // (F9) survives into the next one.
        // SAFETY: single-threaded; the child only runs the VM and `_exit`s.
        match unsafe { libc::fork() } {
            -1 => return Err(io::Error::last_os_error()),
            0 => {
                let reply = proto::handle(&blob, &req);
                let ok = proto::write_frame(&mut out, &[reply.to_string().as_bytes()])
                    .and_then(|_| out.flush())
                    .is_ok();
                unsafe { libc::_exit(if ok { 0 } else { 3 }) };
            }
            pid => {
                let mut status = 0;
                // SAFETY: waiting on our own child.
                unsafe { libc::waitpid(pid, &mut status, 0) };
                if libc::WIFSIGNALED(status) {
                    let reply = serde_json::json!({
                        "ok": false, "kind": "crash",
                        "error": format!("the guest crashed the VM (signal {})", libc::WTERMSIG(status)),
                    });
                    proto::write_frame(&mut out, &[reply.to_string().as_bytes()])?;
                    out.flush()?;
                } else if libc::WEXITSTATUS(status) != 0 {
                    let reply = serde_json::json!({
                        "ok": false, "kind": "crash", "error": "the VM child failed to answer",
                    });
                    proto::write_frame(&mut out, &[reply.to_string().as_bytes()])?;
                    out.flush()?;
                }
            }
        }
    }
}
