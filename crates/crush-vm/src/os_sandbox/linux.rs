//! The two Linux backends.

use std::collections::HashMap;
use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::OnceLock;

use zandbox::seccomp::Architecture;
use zandbox::{Seccomp, SeccompAction, SeccompProfile};

use super::{Backend, Child, ExecSpec, Profile, SYSTEM_READ};

/// Runtime files name resolution and TLS need, with a net grant.
const NET_READ: &[&str] = &[
    "/etc/resolv.conf",
    "/etc/hosts",
    "/etc/nsswitch.conf",
    "/etc/ssl",
    "/etc/ca-certificates",
];

const DEVICES: &[&str] = &["/dev/null", "/dev/zero", "/dev/urandom"];

/// Refused on top of the seccomp profile: defence in depth.
const BLOCKED: &[&str] = &[
    "unshare",
    "chmod",
    "fchmodat",
    "chown",
    "lchown",
    "fchownat",
    "setxattr",
    "lsetxattr",
    "utimensat",
];

fn denied(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, msg)
}

/// The child's working directory, and a check that the program is inside what
/// the child may read. Shared so both backends answer alike.
fn resolve(spec: &ExecSpec, profile: &Profile, env: &[(String, String)]) -> io::Result<PathBuf> {
    let readable: Vec<PathBuf> = SYSTEM_READ
        .iter()
        .filter_map(|p| Path::new(p).canonicalize().ok())
        .chain(profile.read.iter().cloned())
        .chain(profile.write.iter().cloned())
        .collect();
    let inside = |p: &Path| readable.iter().any(|r| p.starts_with(r));

    let wanted = match &spec.cwd {
        Some(dir) => dir.canonicalize()?,
        None => std::env::current_dir()?.canonicalize()?,
    };
    let cwd = if inside(&wanted) {
        wanted
    } else if spec.cwd.is_some() {
        return Err(denied(format!(
            "cwd {} is outside the program's granted scopes",
            wanted.display()
        )));
    } else {
        PathBuf::from("/")
    };

    let found = if spec.program.contains('/') {
        Some(cwd.join(&spec.program))
    } else {
        env.iter().find(|(k, _)| k == "PATH").and_then(|(_, path)| {
            std::env::split_paths(path)
                .map(|d| d.join(&spec.program))
                .find(|p| p.is_file())
        })
    };
    let program = found
        .filter(|p| p.is_file())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "command not found"))?
        .canonicalize()?;
    if !inside(&program) {
        return Err(denied(format!(
            "{} is outside the program's granted scopes",
            program.display()
        )));
    }
    Ok(cwd)
}

/// Run `true` once through a backend with no grants: the honest availability
/// check, whatever the kernel or a host policy refuses.
fn probe(backend: &dyn Backend) -> Result<(), String> {
    let spec = ExecSpec {
        program: "true".into(),
        ..Default::default()
    };
    let profile = Profile::default();
    let mut child = backend
        .spawn(&spec, &profile, &profile.child_env(&[]))
        .map_err(|e| e.to_string())?;
    let mut err = String::new();
    if let Some(mut pipe) = child.take_stderr() {
        let _ = pipe.read_to_string(&mut err);
    }
    match child.wait() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("test run failed ({status}): {}", err.trim())),
        Err(e) => Err(e.to_string()),
    }
}

pub(super) struct Zandbox;

impl Zandbox {
    fn profile(profile: &Profile, env: &[(String, String)]) -> zandbox::Profile {
        let mut seccomp = Seccomp::new(if profile.net {
            SeccompProfile::Application
        } else {
            SeccompProfile::Default
        })
        // EPERM, so a refused call is an error the child can report.
        .action(SeccompAction::Errno(libc::EPERM as u16));
        // Some names have no syscall on every architecture.
        let arch = Architecture::current();
        for name in BLOCKED {
            if arch.is_some_and(|a| a.syscall_number(name).is_some()) {
                seccomp = seccomp.block(*name);
            }
        }
        let mut z = zandbox::Profile::new()
            .user_ns(true)
            .mount_ns(true)
            .pid_ns(true)
            .ipc_ns(true)
            .uts_ns(true)
            .net_ns(!profile.net)
            .drop_capabilities([])
            .readonly_root(false)
            .seccomp(seccomp)
            .env_clear()
            .strict(true);
        let net: &[&str] = if profile.net { NET_READ } else { &[] };
        for p in SYSTEM_READ.iter().chain(net).chain(DEVICES) {
            if Path::new(p).exists() {
                z = z.allow_read(p);
            }
        }
        // resolv.conf is often a symlink out of /etc.
        if profile.net
            && let Ok(real) = Path::new("/etc/resolv.conf").canonicalize()
        {
            z = z.allow_read(real);
        }
        z = z.allow_write("/dev/null");
        for p in &profile.read {
            z = z.allow_read(p);
        }
        for p in &profile.write {
            z = z.allow_write(p);
        }
        for (k, v) in env {
            z = z.env(k, v);
        }
        z
    }
}

struct ZandboxChild(zandbox::Child);

impl Child for ZandboxChild {
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.0.std_mut().take_stdout()
    }
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        self.0.std_mut().take_stderr()
    }
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.0.try_wait()
    }
    fn wait(&mut self) -> io::Result<ExitStatus> {
        self.0.wait()
    }
    fn kill(&mut self) -> io::Result<()> {
        // The PID namespace takes every descendant with it.
        self.0.kill()
    }
}

impl Backend for Zandbox {
    fn name(&self) -> &'static str {
        "zandbox"
    }

    fn available(&self) -> Result<(), String> {
        static PROBE: OnceLock<Result<(), String>> = OnceLock::new();
        PROBE.get_or_init(|| probe(&Zandbox)).clone()
    }

    fn spawn(
        &self,
        spec: &ExecSpec,
        profile: &Profile,
        env: &[(String, String)],
    ) -> io::Result<Box<dyn Child>> {
        let cwd = resolve(spec, profile, env)?;
        let child = zandbox::Command::new(&spec.program, Self::profile(profile, env))
            .args(&spec.args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| io::Error::other(e.to_string()))?;
        Ok(Box::new(ZandboxChild(child)))
    }
}

pub(super) struct Bwrap;

/// bwrap in its own process group, so a kill reaches what it started even with
/// a buckets release that sets no die-with-parent.
struct BwrapChild {
    child: std::process::Child,
    reaped: bool,
}

impl Child for BwrapChild {
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.child.take_stdout()
    }
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        self.child.take_stderr()
    }
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let status = self.child.try_wait()?;
        self.reaped |= status.is_some();
        Ok(status)
    }
    fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait()?;
        self.reaped = true;
        Ok(status)
    }
    fn kill(&mut self) -> io::Result<()> {
        // Once reaped the group id may belong to someone else.
        if !self.reaped
            && let Ok(pid) = i32::try_from(self.child.id())
        {
            // SAFETY: kill(2) takes no pointers.
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
        self.child.kill()
    }
}

impl Backend for Bwrap {
    fn name(&self) -> &'static str {
        "bwrap"
    }

    fn available(&self) -> Result<(), String> {
        // Checked every time: some buckets releases run the program
        // unsandboxed when bwrap is missing.
        require_bwrap()?;
        static PROBE: OnceLock<Result<(), String>> = OnceLock::new();
        PROBE.get_or_init(|| probe(&Bwrap)).clone()
    }

    fn spawn(
        &self,
        spec: &ExecSpec,
        profile: &Profile,
        env: &[(String, String)],
    ) -> io::Result<Box<dyn Child>> {
        require_bwrap().map_err(denied)?;
        let cwd = resolve(spec, profile, env)?;
        if profile.write.len() > 1 {
            return Err(denied("bwrap: only one writable scope is supported".into()));
        }
        let extra_ro_binds = ["/etc/ld.so.cache", "/etc/alternatives"]
            .iter()
            .map(PathBuf::from)
            .filter(|p| p.exists())
            .chain(
                profile
                    .read
                    .iter()
                    .filter(|p| !profile.write.contains(p))
                    .cloned(),
            )
            .collect();
        let sandbox = buckets::sandbox::SandboxProfile {
            project_dir: profile.write.first().cloned(),
            extra_ro_binds,
            allow_network: profile.net,
            ..Default::default()
        };
        let map: HashMap<String, String> = env.iter().cloned().collect();
        let mut cmd =
            buckets::sandbox::sandboxed_command(&spec.program, &spec.args, &cwd, &map, &sandbox);
        // Older buckets releases pass the whole host environment through bwrap.
        cmd.env_clear()
            .envs(&map)
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Ok(Box::new(BwrapChild {
            child: cmd.spawn()?,
            reaped: false,
        }))
    }
}

fn require_bwrap() -> Result<(), String> {
    let found = std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("bwrap").is_file()));
    if found {
        Ok(())
    } else {
        Err("bwrap not found on PATH".to_string())
    }
}
