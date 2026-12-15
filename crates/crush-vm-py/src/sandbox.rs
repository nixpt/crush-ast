//! CRUSH-696 prototype: run the guest VM in a zandbox-contained child.
//!
//! Two shapes, both exec a purpose-built worker (`crush-vm-worker`), so the
//! child holds none of the host's memory:
//! - [`run_once`]: spawn, run one blob, reap. The worker is fresh per call.
//! - [`Worker`]: one sandboxed process serving many blobs; recycled after
//!   a crash, a timeout or `max_calls`.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value as J, json};
use zandbox::{Command, Profile, Seccomp, SeccompAction, SeccompProfile};

use crate::proto;

#[derive(Debug, Clone)]
pub struct Cfg {
    pub worker: PathBuf,
    /// Delegated cgroup v2 parent; `None` runs without cgroup limits (the
    /// deadline kill and the PID namespace still apply).
    pub cgroup_parent: Option<PathBuf>,
    pub memory_max: u64,
    pub pids_max: u64,
    pub strict: bool,
}

#[derive(Debug)]
pub enum Fail {
    Spawn(String),
    /// The worker died or closed the pipe: a guest crash the host survived.
    Died(String),
    Timeout,
}
impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Spawn(m) => write!(f, "sandbox: cannot start the worker: {m}"),
            Fail::Died(m) => write!(f, "sandbox: worker died: {m}"),
            Fail::Timeout => f.write_str("sandbox: worker exceeded the wall-clock deadline"),
        }
    }
}

fn profile(cfg: &Cfg) -> Profile {
    let mut p = Profile::new()
        .user_ns(true)
        .mount_ns(true)
        .pid_ns(true)
        .net_ns(true)
        .ipc_ns(true)
        .uts_ns(true)
        .drop_capabilities([])
        .readonly_root(false)
        .seccomp(Seccomp::new(SeccompProfile::Default).action(SeccompAction::Errno(1)))
        .env_clear()
        .strict(cfg.strict);
    for d in ["/usr", "/lib", "/lib64", "/etc/ld.so.cache", "/dev/null"] {
        if Path::new(d).exists() {
            p = p.allow_read(d);
        }
    }
    if let Some(dir) = cfg.worker.parent() {
        p = p.allow_read(dir);
    }
    if let Some(cg) = &cfg.cgroup_parent {
        // Swap limits are hierarchical; see CRUSH-696 note (memory.max alone
        // lets a host with swap page the excess out instead of killing).
        let _ = std::fs::write(cg.join("memory.swap.max"), "0");
        p = p
            .cgroup_parent(cg)
            .memory_max(cfg.memory_max)
            .pids_max(cfg.pids_max);
    }
    p
}

pub struct Worker {
    cfg: Cfg,
    child: Option<zandbox::Child>,
    stdin: Option<std::process::ChildStdin>,
    replies: Option<mpsc::Receiver<Option<Vec<u8>>>>,
    pub calls: u64,
}

impl Worker {
    pub fn new(cfg: Cfg) -> Self {
        Self {
            cfg,
            child: None,
            stdin: None,
            replies: None,
            calls: 0,
        }
    }

    fn ensure(&mut self) -> Result<(), Fail> {
        if self.child.is_some() {
            return Ok(());
        }
        let mut child = Command::new(&self.cfg.worker, profile(&self.cfg))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| Fail::Spawn(e.to_string()))?;
        self.stdin = child.std_mut().stdin.take();
        let mut out = child.std_mut().stdout.take().expect("piped");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            loop {
                match proto::read_part(&mut out) {
                    Ok(b) => {
                        if tx.send(Some(b)).is_err() {
                            return;
                        }
                    }
                    Err(_) => {
                        let _ = tx.send(None);
                        return;
                    }
                }
            }
        });
        self.replies = Some(rx);
        self.child = Some(child);
        Ok(())
    }

    pub fn kill(&mut self) -> String {
        self.stdin = None;
        self.replies = None;
        match self.child.take() {
            Some(mut c) => {
                // A worker that is already dying has its own status (SIGSEGV
                // from a guest crash): give it a moment to be reaped before
                // the SIGKILL that would overwrite it.
                let mut st = None;
                for _ in 0..50 {
                    if let Ok(Some(s)) = c.try_wait() {
                        st = Some(s);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                if st.is_none() {
                    let _ = c.kill();
                    st = c.wait().ok();
                }
                let _ = c.remove_cgroup();
                describe(st)
            }
            None => String::new(),
        }
    }

    /// Send one blob and wait up to `wall_ms` (+ a small grace for the
    /// worker's own wall quota to answer first).
    pub fn call(&mut self, blob: &[u8], req: &J, wall_ms: u64) -> Result<J, Fail> {
        self.ensure()?;
        self.calls += 1;
        let body = req.to_string();
        let sent = self
            .stdin
            .as_mut()
            .expect("piped")
            .write_all(&frame(blob, body.as_bytes()));
        if sent.is_err() {
            let why = self.kill();
            return Err(Fail::Died(why));
        }
        let rx = self.replies.as_ref().expect("set by ensure");
        match rx.recv_timeout(Duration::from_millis(wall_ms + 250)) {
            Ok(Some(bytes)) => Ok(serde_json::from_slice(&bytes)
                .unwrap_or(json!({"ok": false, "error": "bad reply"}))),
            Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                let why = self.kill();
                Err(Fail::Died(why))
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.kill();
                Err(Fail::Timeout)
            }
        }
    }
}

fn frame(blob: &[u8], json: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(blob.len() + json.len() + 8);
    proto::write_frame(&mut buf, &[blob, json]).expect("vec write");
    buf
}

fn describe(st: Option<std::process::ExitStatus>) -> String {
    use std::os::unix::process::ExitStatusExt;
    match st {
        Some(s) => match (s.code(), s.signal()) {
            (_, Some(sig)) => format!("killed by signal {sig}"),
            (Some(c), _) => format!("exit status {c}"),
            _ => "unknown".into(),
        },
        None => "unknown".into(),
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.kill();
    }
}

/// One fresh sandboxed worker for one blob.
pub fn run_once(cfg: &Cfg, blob: &[u8], req: &J, wall_ms: u64) -> Result<J, Fail> {
    let mut w = Worker::new(cfg.clone());
    w.call(blob, req, wall_ms)
}
