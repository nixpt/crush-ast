//! CRUSH-696: contain `@lang` polyglot blocks with zandbox.
//!
//! A polyglot block is arbitrary code in a real interpreter. crush's own
//! capability model stops at the opcode boundary, so the block runs with the
//! host's authority unless the process itself is confined. This module runs
//! the interpreter inside a [`zandbox`] sandbox whose [`Profile`] is DERIVED
//! FROM THE GRANTS the VM resolved for the program (declared in the manifest,
//! registered by the embedder, inside `Quotas::allowed_caps`):
//!
//! | crush grant            | zandbox profile                                   |
//! |------------------------|---------------------------------------------------|
//! | `fs.read*`  + fs root  | landlock read allowlist = the root                |
//! | `fs.write*` + fs root  | landlock write allowlist = the root               |
//! | none of those          | system dirs only: no home, no cwd, no `/workspace`|
//! | no `net.*`             | network namespace (no interface) + no-socket seccomp |
//! | `net.*`                | host network, socket seccomp (no per-host filter) |
//! | `env.*`                | the named host variables are passed through       |
//! | otherwise              | `env_clear` plus the block's own inputs           |
//! | quotas                 | cgroup `memory.max` / `pids.max`, kill at deadline |
//!
//! It is always PID-namespaced, so the deadline kill takes every descendant
//! with it (a `setsid` grandchild included), and strict: when the host cannot
//! provide a requested primitive the block is NOT run, and there is never a
//! fallback to a bare `Command`.
//!
//! Linux only. The feature is `zandbox-polyglot`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use zandbox::{Command, Profile, Seccomp, SeccompAction, SeccompProfile};

use crate::lang_exec::{PolyglotError, PolyglotExecutor, PolyglotRequest};

/// What the embedder configures. The per-block profile is this INTERSECTED
/// with the grants of the request: a root here does nothing for a block whose
/// program was not granted `fs.read`.
#[derive(Debug, Clone)]
pub struct Containment {
    /// The directory `fs.*` grants refer to (the sdk's `fs_root`). With none,
    /// `fs.*` grants confer no path access at all (least authority).
    pub fs_root: Option<PathBuf>,
    /// Read-only system dirs the interpreter needs to start. Never `/home`.
    pub system_read: Vec<PathBuf>,
    /// Host variables a block may see when the program holds `env.get`
    /// (`env.*`). Without the grant, or for names not listed here, nothing
    /// of the host environment crosses.
    pub env_allow: Vec<String>,
    /// Upper bound for the block's memory (cgroup `memory.max`).
    pub memory_max: u64,
    /// Upper bound for the block's task count (cgroup `pids.max`).
    pub pids_max: u64,
    /// A delegated, writable cgroup v2 directory with no processes of its
    /// own. With `None`, `$ZANDBOX_CGROUP_PARENT` is used. With neither, a
    /// strict run refuses: set [`Containment::without_cgroup`] to opt out.
    pub cgroup_parent: Option<PathBuf>,
    /// Run without cgroup limits (an explicit, reported opt-out; the kill at
    /// the deadline and the PID namespace still apply).
    pub no_cgroup: bool,
    /// Fail closed (default `true`). `false` lets zandbox skip a primitive the
    /// kernel lacks and report it; only for development.
    pub strict: bool,
    /// Cap for what the block may print, in bytes.
    pub max_output_bytes: usize,
}

impl Default for Containment {
    fn default() -> Self {
        Self {
            fs_root: None,
            system_read: [
                "/usr",
                "/lib",
                "/lib64",
                "/bin",
                "/sbin",
                "/etc/ld.so.cache",
            ]
            .iter()
            .map(PathBuf::from)
            .collect(),
            env_allow: Vec::new(),
            memory_max: 1 << 30,
            pids_max: 64,
            cgroup_parent: None,
            no_cgroup: false,
            strict: true,
            max_output_bytes: 64 << 20,
        }
    }
}

impl Containment {
    pub fn with_fs_root(mut self, root: impl Into<PathBuf>) -> Self {
        self.fs_root = Some(root.into());
        self
    }
    pub fn with_env_allow<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.env_allow = names.into_iter().map(Into::into).collect();
        self
    }
    pub fn with_cgroup_parent(mut self, parent: impl Into<PathBuf>) -> Self {
        self.cgroup_parent = Some(parent.into());
        self
    }
    /// Opt out of cgroup limits (reported nowhere but here: a loud choice).
    pub fn without_cgroup(mut self) -> Self {
        self.no_cgroup = true;
        self
    }
    pub fn strict(mut self, on: bool) -> Self {
        self.strict = on;
        self
    }
}

/// The decision, kept apart from the syscalls so it is unit-testable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    pub net: bool,
    pub env_pass: Vec<String>,
}

/// The mutating `fs.*` capabilities of the sdk. Every other `fs.*` / `text.*`
/// capability only reads.
const FS_WRITE: &[&str] = &[
    "fs.write",
    "fs.append",
    "fs.mkdir",
    "fs.rm",
    "fs.remove",
    "fs.cp",
    "fs.copy",
    "fs.mv",
    "fs.rename",
    "fs.touch",
    "fs.symlink",
    "fs.chmod",
    "fs.temp_file",
];

pub(crate) fn plan(c: &Containment, grants: &[String]) -> Plan {
    let mut read = Vec::new();
    let mut write = Vec::new();
    let reads = grants
        .iter()
        .any(|g| g.starts_with("fs.") || g.starts_with("text."));
    let writes = grants.iter().any(|g| FS_WRITE.contains(&g.as_str()));
    if let Some(root) = &c.fs_root {
        // A writable root is also readable: landlock write rights do not
        // imply read, and the capability set does.
        if reads || writes {
            read.push(root.clone());
        }
        if writes {
            write.push(root.clone());
        }
    }
    let net = grants.iter().any(|g| g == "net" || g.starts_with("net."));
    let env_pass = if grants.iter().any(|g| g.starts_with("env.")) {
        c.env_allow.clone()
    } else {
        Vec::new()
    };
    Plan {
        read,
        write,
        net,
        env_pass,
    }
}

fn libc_eperm() -> u16 {
    1
}

fn find_on_path(binary: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(binary))
        .find(|p| p.is_file())
}

fn fail(msg: impl Into<String>) -> PolyglotError {
    PolyglotError::Failed(format!("zandbox containment: {}", msg.into()))
}

/// Run one granted block. Pure function of `(Containment, request)`.
pub fn run_contained(
    c: &Containment,
    request: &PolyglotRequest<'_>,
) -> Result<String, PolyglotError> {
    if !request.deps.is_empty() {
        return Err(fail(
            "`@lang[deps]` need package provisioning, which this backend does not do; \
             refusing instead of running without them",
        ));
    }
    let (binary, flag) = crate::scheduler::resolve_lang_binary(request.lang).ok_or_else(|| {
        fail(format!(
            "no executor registered for language '{}'",
            request.lang
        ))
    })?;
    let exe = find_on_path(binary).ok_or_else(|| fail(format!("`{binary}` not found on PATH")))?;
    let exe = exe.canonicalize().unwrap_or(exe);

    let plan = plan(c, request.grants);

    // A private, empty working directory: `python3 -I` ignores it for
    // imports, but node and bash would otherwise see the caller's cwd.
    let scratch = ScratchDir::new().map_err(|e| fail(format!("scratch dir: {e}")))?;

    let mut profile = Profile::new()
        .user_ns(true)
        .mount_ns(true)
        .pid_ns(true)
        .ipc_ns(true)
        .uts_ns(true)
        .net_ns(!plan.net)
        .drop_capabilities([])
        .readonly_root(false)
        // A denied syscall fails with EPERM (a `socket()` raises OSError in
        // the guest) instead of killing the interpreter with SIGSYS.
        .seccomp(
            Seccomp::new(if plan.net {
                SeccompProfile::Application
            } else {
                SeccompProfile::Default
            })
            .action(SeccompAction::Errno(libc_eperm())),
        )
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .strict(c.strict);
    for p in &c.system_read {
        if p.exists() {
            profile = profile.allow_read(p);
        }
    }
    // The interpreter's own prefix (a pyenv/nix/homebrew layout).
    if let Some(prefix) = exe.parent().and_then(Path::parent)
        && prefix != Path::new("/")
    {
        profile = profile.allow_read(prefix);
    }
    profile = profile
        .allow_read(scratch.path())
        .allow_read("/dev/null")
        .allow_read("/dev/urandom")
        .allow_write("/dev/null");
    for p in &plan.read {
        profile = profile.allow_read(p);
    }
    for p in &plan.write {
        profile = profile.allow_write(p);
    }
    if !c.no_cgroup {
        let parent = c
            .cgroup_parent
            .clone()
            .or_else(|| std::env::var_os("ZANDBOX_CGROUP_PARENT").map(PathBuf::from));
        match parent {
            Some(p) => {
                // `memory.max` alone is not a bound on a host with swap: the
                // kernel swaps the excess out instead of OOM-killing (RAN:
                // 512 MiB touched under memory.max=64 MiB survived, 455 MB in
                // swap). Swap limits are hierarchical, so zero it on the
                // delegated parent, which this process owns.
                if let Err(e) = std::fs::write(p.join("memory.swap.max"), "0")
                    && c.strict
                {
                    return Err(fail(format!(
                        "cannot set memory.swap.max=0 on {}: {e}",
                        p.display()
                    )));
                }
                profile = profile
                    .cgroup_parent(p)
                    .memory_max(c.memory_max)
                    .pids_max(c.pids_max);
            }
            None if c.strict => {
                return Err(fail(
                    "no delegated cgroup v2 parent (set Containment::cgroup_parent or \
                     $ZANDBOX_CGROUP_PARENT), or opt out with Containment::without_cgroup()",
                ));
            }
            None => {}
        }
    }
    for (k, v) in request.vars {
        profile = profile.env(k, v);
    }
    for name in &plan.env_pass {
        if let Some(v) = std::env::var_os(name) {
            profile = profile.env(name, v);
        }
    }

    let mut cmd = Command::new(&exe, profile).current_dir(scratch.path());
    if request.lang == "python" || request.lang == "python3" || request.lang == "py" {
        // Isolated mode: no cwd / user-site / PYTHON* influence on imports.
        cmd = cmd.arg("-I");
    }
    cmd = cmd
        .arg(flag)
        .arg(request.code)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| fail(e.to_string()))?;

    let (tx, rx) = mpsc::channel::<(bool, Vec<u8>, bool)>();
    let cap = c.max_output_bytes;
    let spawn_reader = |mut pipe: Box<dyn Read + Send>, is_err: bool| {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut over = false;
            let mut chunk = [0u8; 8192];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if buf.len() + n > cap {
                            over = true;
                            break;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                    }
                }
            }
            let _ = tx.send((is_err, buf, over));
        });
    };
    let out = child.std_mut().stdout.take().expect("piped");
    let err = child.std_mut().stderr.take().expect("piped");
    spawn_reader(Box::new(out), false);
    spawn_reader(Box::new(err), true);
    drop(tx);

    let deadline = Instant::now() + Duration::from_millis(request.deadline_ms);
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) => {}
            Err(e) => return Err(fail(format!("wait: {e}"))),
        }
        if Instant::now() >= deadline {
            timed_out = true;
            // Kills the reaper; PDEATHSIG then takes PID 1, and with it
            // every process in the pid namespace.
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    let _ = child.remove_cgroup();

    // The pipes close when the namespace dies. Bound the wait anyway: a
    // surviving holder must not stretch the wall clock (F7).
    let (mut stdout, mut stderr, mut over) = (Vec::new(), Vec::new(), false);
    let grace = Instant::now() + Duration::from_millis(500);
    for _ in 0..2 {
        let left = grace.saturating_duration_since(Instant::now());
        match rx.recv_timeout(left) {
            Ok((is_err, buf, o)) => {
                over |= o;
                if is_err {
                    stderr = buf;
                } else {
                    stdout = buf;
                }
            }
            Err(_) => break,
        }
    }
    if timed_out {
        return Err(PolyglotError::Timeout);
    }
    if over {
        return Err(fail("block output exceeded the output cap"));
    }
    let status = status.expect("set when not timed out");
    if status.success() {
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    } else {
        use std::os::unix::process::ExitStatusExt;
        let mut msg = String::from_utf8_lossy(&stderr).into_owned();
        if let Some(sig) = status.signal() {
            // SIGSYS (31) is the seccomp filter, SIGKILL (9) the cgroup OOM
            // killer or the deadline: name them, the guest wrote nothing.
            let why = match sig {
                31 => " (a syscall the sandbox does not allow)",
                9 => " (killed: out of memory, or a resource limit)",
                _ => "",
            };
            msg.push_str(&format!("[sandboxed block killed by signal {sig}{why}]"));
        }
        Err(PolyglotError::Guest(msg))
    }
}

struct ScratchDir(PathBuf);
impl ScratchDir {
    fn new() -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let base = std::env::temp_dir();
        for n in 0..64u32 {
            let p = base.join(format!(
                "crush-zb-{}-{}-{n}",
                std::process::id(),
                Instant::now().elapsed().as_nanos() ^ rand_tag()
            ));
            match std::fs::DirBuilder::new().mode(0o700).create(&p) {
                Ok(()) => return Ok(Self(p)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(std::io::Error::other("could not create a scratch dir"))
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn rand_tag() -> u128 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// A [`PolyglotExecutor`] that runs every block contained. Install with
/// [`HostCaps::set_polyglot_executor`](crate::HostCaps::set_polyglot_executor).
#[derive(Debug, Clone, Default)]
pub struct ZandboxExecutor {
    pub containment: Containment,
}

impl ZandboxExecutor {
    pub fn new(containment: Containment) -> Self {
        Self { containment }
    }
}

impl PolyglotExecutor for ZandboxExecutor {
    fn execute(&self, request: &PolyglotRequest<'_>) -> Result<String, PolyglotError> {
        run_contained(&self.containment, request)
    }
}

#[cfg(test)]
mod plan_tests {
    use super::*;

    fn g(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn no_grants_no_paths_no_net() {
        let c = Containment::default().with_fs_root("/data");
        let p = plan(&c, &g(&["polyglot.python", "io.print"]));
        assert!(p.read.is_empty() && p.write.is_empty() && !p.net);
    }

    #[test]
    fn read_grant_reads_root_only() {
        let c = Containment::default().with_fs_root("/data");
        let p = plan(&c, &g(&["fs.read"]));
        assert_eq!(p.read, vec![PathBuf::from("/data")]);
        assert!(p.write.is_empty());
    }

    #[test]
    fn write_grant_writes_root() {
        let c = Containment::default().with_fs_root("/data");
        let p = plan(&c, &g(&["fs.write"]));
        assert_eq!(p.write, vec![PathBuf::from("/data")]);
    }

    #[test]
    fn fs_grant_without_root_confers_nothing() {
        let p = plan(&Containment::default(), &g(&["fs.write", "fs.read"]));
        assert!(p.read.is_empty() && p.write.is_empty());
    }

    #[test]
    fn env_names_cross_only_with_the_grant() {
        let c = Containment::default().with_env_allow(["POLYGLOT_WORK"]);
        assert!(plan(&c, &g(&["io.print"])).env_pass.is_empty());
        assert_eq!(plan(&c, &g(&["env.get"])).env_pass, vec!["POLYGLOT_WORK"]);
    }

    #[test]
    fn coreutils_style_fs_caps_read_and_mutating_ones_write() {
        let c = Containment::default().with_fs_root("/d");
        assert!(plan(&c, &g(&["fs.ls"])).write.is_empty());
        assert_eq!(plan(&c, &g(&["fs.ls"])).read.len(), 1);
        assert_eq!(plan(&c, &g(&["fs.rm"])).write.len(), 1);
    }

    #[test]
    fn net_grant_opens_network() {
        let p = plan(&Containment::default(), &g(&["net.get"]));
        assert!(p.net);
    }
}
