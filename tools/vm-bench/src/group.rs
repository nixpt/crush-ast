//! The worker runs in a process group of its own, so that stopping it also
//! stops what it started: an AOT build is a `rustc` or a C compiler, which has
//! children of its own.

use std::process::{Child, Command, ExitStatus};

#[cfg(unix)]
mod imp {
    use std::os::unix::process::CommandExt;
    use std::process::Command;
    use std::sync::atomic::{AtomicI32, Ordering};

    /// The group of the running worker, 0 when there is none.
    static RUNNING: AtomicI32 = AtomicI32::new(0);

    /// A group of its own no longer gets the terminal's Ctrl-C: pass it on.
    extern "C" fn forward(signal: libc::c_int) {
        let group = RUNNING.load(Ordering::SeqCst);
        // SAFETY: killpg, signal and raise are async-signal-safe.
        unsafe {
            if group > 0 {
                libc::killpg(group, libc::SIGKILL);
            }
            libc::signal(signal, libc::SIG_DFL);
            libc::raise(signal);
        }
    }

    pub fn install() {
        let handler = forward as extern "C" fn(libc::c_int) as libc::sighandler_t;
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            // SAFETY: `forward` only does async-signal-safe calls.
            unsafe {
                // Leave a signal ignored that was ignored (`nohup`).
                if libc::signal(signal, handler) == libc::SIG_IGN {
                    libc::signal(signal, libc::SIG_IGN);
                }
            }
        }
    }

    pub fn isolate(command: &mut Command) {
        command.process_group(0);
    }

    pub fn running(pid: u32) {
        RUNNING.store(i32::try_from(pid).unwrap_or(0), Ordering::SeqCst);
    }

    pub fn finished() {
        RUNNING.store(0, Ordering::SeqCst);
    }

    pub fn kill(pid: u32) {
        if let Ok(group) = i32::try_from(pid) {
            // SAFETY: no memory is touched; the group is one we created.
            unsafe { libc::killpg(group, libc::SIGKILL) };
        }
    }
}

/// Call once, before the first worker.
pub fn install_signal_forwarding() {
    #[cfg(unix)]
    imp::install();
}

pub struct Group(Child);

impl Group {
    pub fn spawn(command: &mut Command) -> std::io::Result<Self> {
        #[cfg(unix)]
        imp::isolate(command);
        let child = command.spawn()?;
        #[cfg(unix)]
        imp::running(child.id());
        Ok(Self(child))
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        let status = self.0.try_wait()?;
        #[cfg(unix)]
        if status.is_some() {
            imp::finished();
        }
        Ok(status)
    }

    /// Kill the worker and everything it started, and reap the worker.
    pub fn kill(mut self) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            imp::kill(self.0.id());
            imp::finished();
        }
        #[cfg(not(unix))]
        self.0.kill()?;
        self.0.wait()?;
        Ok(())
    }
}
