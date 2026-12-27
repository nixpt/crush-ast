//! The two Linux backends.

use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::OnceLock;

use zandbox::seccomp::Architecture;
use zandbox::{Seccomp, SeccompAction, SeccompProfile};

use super::{Backend, Child, ExecSpec, Profile, SYSTEM_READ, sockets};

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

/// The syscall allowlist, the same under both backends.
fn seccomp(net: bool) -> Seccomp {
    let mut seccomp = Seccomp::new(if net {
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
    seccomp
}

pub(super) struct Zandbox;

impl Zandbox {
    fn profile(profile: &Profile, env: &[(String, String)]) -> zandbox::Profile {
        let mut z = zandbox::Profile::new()
            .user_ns(true)
            .mount_ns(true)
            .pid_ns(true)
            .ipc_ns(true)
            .uts_ns(true)
            .net_ns(!profile.net)
            .drop_capabilities([])
            .readonly_root(false)
            .seccomp(seccomp(profile.net))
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
        let mut command = zandbox::Command::new(&spec.program, Self::profile(profile, env))
            .args(&spec.args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Without a net grant the syscall allowlist has no sockets at all.
        if profile.net {
            let filter = sockets::filter()?;
            // SAFETY: `apply` only makes syscalls, on data made before fork.
            unsafe {
                command.std_mut().pre_exec(move || sockets::apply(&filter));
            }
        }
        let child = command
            .spawn()
            .map_err(|e| io::Error::other(e.to_string()))?;
        Ok(Box::new(ZandboxChild(child)))
    }
}

pub(super) struct Bwrap;

/// bwrap in its own process group, so a kill reaches bwrap and, through
/// die-with-parent, everything in its sandbox.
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

    fn admits(&self, profile: &Profile) -> Result<(), String> {
        // With no bwrap at all, `available` says so.
        match bwrap_path() {
            Some(path) => outside_write_scopes(path?, &profile.write),
            None => Ok(()),
        }
    }

    fn available(&self) -> Result<(), String> {
        static PROBE: OnceLock<Result<(), String>> = OnceLock::new();
        PROBE.get_or_init(|| probe(&Bwrap)).clone()
    }

    fn spawn(
        &self,
        spec: &ExecSpec,
        profile: &Profile,
        env: &[(String, String)],
    ) -> io::Result<Box<dyn Child>> {
        // Before `installed_bwrap`, which runs it.
        self.admits(profile).map_err(denied)?;
        let bwrap = installed_bwrap().map_err(denied)?;
        let cwd = resolve(spec, profile, env)?;

        // Options go through a descriptor, so variables are not on a command
        // line other users can read.
        let options = bwrap_options(bwrap, profile, &cwd, env);
        let mut args = Vec::new();
        for option in &options {
            if option.contains(&0) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "nul byte in a path or variable",
                ));
            }
            args.extend_from_slice(option);
            args.push(0);
        }
        let args = memfd(&args)?;
        let allowlist = seccomp(true)
            .compile(Architecture::current().ok_or_else(|| denied("no syscall table".into()))?)
            .map_err(io::Error::other)?;
        let allowlist = memfd(&bpf_bytes(&allowlist.program))?;
        let sockets = memfd(&bpf_bytes(&sockets::filter()?))?;
        let fds: [RawFd; 3] = [args.as_raw_fd(), allowlist.as_raw_fd(), sockets.as_raw_fd()];

        let mut cmd = Command::new(&bwrap.path);
        cmd.arg("--args")
            .arg(fds[0].to_string())
            .arg("--add-seccomp-fd")
            .arg(fds[1].to_string())
            .arg("--add-seccomp-fd")
            .arg(fds[2].to_string())
            .arg("--")
            .arg(&spec.program)
            .args(&spec.args)
            // bwrap itself gets nothing the program chose.
            .env_clear()
            .process_group(0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // SAFETY: fcntl on descriptors open until after the spawn.
        unsafe {
            cmd.pre_exec(move || {
                for fd in fds {
                    if libc::fcntl(fd, libc::F_SETFD, 0) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }
        Ok(Box::new(BwrapChild {
            child: cmd.spawn()?,
            reaped: false,
        }))
    }
}

struct Installed {
    path: PathBuf,
    /// An older bwrap has no `--disable-userns` and leaves nested user
    /// namespaces open to the child.
    disable_userns: bool,
}

/// The `bwrap` of the host's `PATH` with every link resolved, found once:
/// nothing a program sets later picks another. Nothing is run here. `None` when
/// there is none, an error when it cannot be resolved.
fn bwrap_path() -> Option<Result<&'static Path, String>> {
    static FOUND: OnceLock<Option<Result<PathBuf, String>>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            let path = std::env::var_os("PATH")?;
            // A relative entry would depend on the working directory.
            let found = std::env::split_paths(&path)
                .filter(|d| d.is_absolute())
                .map(|d| d.join("bwrap"))
                .find(|p| p.is_file())?;
            Some(
                found
                    .canonicalize()
                    .map_err(|e| format!("cannot resolve bwrap: {e}")),
            )
        })
        .as_ref()
        .map(|found| found.as_deref().map_err(Clone::clone))
}

/// Refuse a resolved `path` the program may write, or one of whose ancestors it
/// may: `starts_with` matches whole leading components, so it covers both.
/// Only this program's scopes are known: a later program without the write
/// scope still trusts a `PATH` bwrap that an earlier one overwrote.
fn outside_write_scopes(path: &Path, scopes: &[PathBuf]) -> Result<(), String> {
    for scope in scopes {
        let scope = scope
            .canonicalize()
            .map_err(|e| format!("cannot resolve a writable scope: {e}"))?;
        if path.starts_with(&scope) {
            return Err("bwrap is inside a writable scope".into());
        }
    }
    Ok(())
}

fn installed_bwrap() -> Result<&'static Installed, String> {
    static FOUND: OnceLock<Option<Installed>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            let path = bwrap_path()?.ok()?.to_path_buf();
            let help = Command::new(&path)
                .arg("--help")
                .env_clear()
                .stdin(Stdio::null())
                .output()
                .map(|o| [o.stdout, o.stderr].concat())
                .unwrap_or_default();
            // A setuid bwrap makes no user namespace to close.
            let setuid = std::fs::metadata(&path).is_ok_and(|m| m.mode() & 0o4000 != 0);
            let disable_userns = !setuid
                && String::from_utf8_lossy(&help)
                    .split_whitespace()
                    .any(|w| w == "--disable-userns");
            Some(Installed {
                path,
                disable_userns,
            })
        })
        .as_ref()
        .ok_or_else(|| "bwrap not found on PATH".to_string())
}

/// Everything before the `--`: the mounts, namespaces and environment.
fn bwrap_options(
    bwrap: &Installed,
    profile: &Profile,
    cwd: &Path,
    env: &[(String, String)],
) -> Vec<Vec<u8>> {
    fn push(out: &mut Vec<Vec<u8>>, parts: &[&[u8]]) {
        out.extend(parts.iter().map(|p| p.to_vec()));
    }
    fn bind(out: &mut Vec<Vec<u8>>, flag: &str, path: &Path) {
        let path = path.as_os_str().as_bytes();
        push(out, &[flag.as_bytes(), path, path]);
    }
    let mut out = Vec::new();
    for flag in [
        "--die-with-parent",
        "--new-session",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--unshare-cgroup-try",
        "--clearenv",
    ] {
        push(&mut out, &[flag.as_bytes()]);
    }
    if !profile.net {
        push(&mut out, &[b"--unshare-net"]);
    }
    if bwrap.disable_userns {
        push(&mut out, &[b"--unshare-user", b"--disable-userns"]);
    }
    push(&mut out, &[b"--cap-drop", b"ALL"]);
    let net: &[&str] = if profile.net { NET_READ } else { &[] };
    for p in SYSTEM_READ.iter().chain(net).map(Path::new) {
        if p.exists() {
            bind(&mut out, "--ro-bind", p);
        }
    }
    push(
        &mut out,
        &[b"--proc", b"/proc", b"--dev", b"/dev", b"--tmpfs", b"/tmp"],
    );
    for p in profile.read.iter().filter(|p| !profile.write.contains(p)) {
        bind(&mut out, "--ro-bind", p);
    }
    for p in &profile.write {
        bind(&mut out, "--bind", p);
    }
    for (k, v) in env {
        push(&mut out, &[b"--setenv", k.as_bytes(), v.as_bytes()]);
    }
    push(&mut out, &[b"--chdir", cwd.as_os_str().as_bytes()]);
    out
}

/// The `struct sock_filter[]` bytes bwrap reads.
fn bpf_bytes(program: &[libc::sock_filter]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(program.len() * 8);
    for ins in program {
        bytes.extend_from_slice(&ins.code.to_ne_bytes());
        bytes.push(ins.jt);
        bytes.push(ins.jf);
        bytes.extend_from_slice(&ins.k.to_ne_bytes());
    }
    bytes
}

/// An anonymous file holding `data`, rewound, above the stdio descriptors.
fn memfd(data: &[u8]) -> io::Result<OwnedFd> {
    // SAFETY: a NUL-terminated name and valid flags.
    let fd = unsafe { libc::memfd_create(c"crush-bwrap".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: memfd_create just returned it.
    let mut file = File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    file.write_all(data)?;
    file.rewind()?;
    // SAFETY: duplicating our own descriptor.
    let high = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if high < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a fresh descriptor we own.
    Ok(unsafe { OwnedFd::from_raw_fd(high) })
}
