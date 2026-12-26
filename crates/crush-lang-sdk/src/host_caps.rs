//! Common host-provided capabilities for the CRUSH runtime.
//!
//! These capabilities extend the portable CVM1 instruction set with
//! filesystem, environment, and time operations. They are registered
//! explicitly by the host via [`HostCaps`](crush_vm::HostCaps).

use crush_index::CrushIndex;
use std::collections::HashMap;
use std::sync::Arc;
#[cfg(feature = "stdlib")]
use std::sync::Mutex;

use crate::exec_sandbox::ExecPolicy;
use crush_vm::os_sandbox::ExecSpec;
use crush_vm::vm::Value;
use crush_vm::{HostCap, HostCapSpec, HostCaps};

/// Builder for a standard set of host capabilities.
#[derive(Default)]
pub struct HostCapsBuilder {
    fs: bool,
    fs_read_only: bool,
    fs_caps: Vec<String>,
    polyglot: Vec<&'static str>,
    env: bool,
    time: bool,
    bus: bool,
    task: bool,
    #[cfg(feature = "term")]
    term: bool,
    #[cfg(feature = "term")]
    term_input: Option<crate::term::TermInput>,
    akg: bool,
    process: bool,
    crypto: bool,
    #[cfg(feature = "gpu")]
    gpu: bool,
    #[cfg(feature = "gpu")]
    gpu_program: Option<Arc<casm::Program>>,
    #[cfg(feature = "graphics")]
    graphics: bool,
    #[cfg(feature = "net")]
    net: bool,
    #[cfg(feature = "tcp")]
    tcp: bool,
    #[cfg(feature = "tcp")]
    tcp_listen: bool,
    #[cfg(feature = "net")]
    net_max_response_bytes: usize,
    #[cfg(feature = "db")]
    db_path: Option<String>,
    #[cfg(feature = "stdlib")]
    stdlib: bool,
    fs_root: Option<String>,
    /// CRUSH-737: how child processes are confined.
    os_sandbox: crush_vm::os_sandbox::Mode,
    allow_unsandboxed_exec: bool,
    /// Where the files are (`fs_memory`); the host's disk when unset.
    fs_backend: Option<Arc<dyn crate::fs_backend::FsBackend>>,
    env_vars: HashMap<String, String>,
    /// Pre-built codebase index for `codebase.*` caps.
    codebase_index: Option<Arc<CrushIndex>>,
    /// CRUSH-32: register the `ai_native.*` capability surface (default off).
    ai_native: bool,
    /// What `sys.args()` returns: the arguments the program was started with.
    script_args: Vec<String>,
    /// CRUSH-158: host backends behind `ai_native.query` / `.agent_delegation`.
    query_provider: Option<Arc<dyn crate::ai_native::providers::QueryProvider>>,
    delegation_backend: Option<Arc<dyn crate::ai_native::providers::DelegationBackend>>,
    /// CRUSH-271: the embedder's runner for granted `@lang` blocks.
    polyglot_executor: Option<Arc<dyn crush_vm::PolyglotExecutor>>,
}

impl HostCapsBuilder {
    /// Create a new builder with all capabilities disabled.
    pub fn new() -> Self {
        Self::default()
    }

    /// The arguments `sys.args()` returns (default: none). Like stdin, they
    /// are input from whoever started the program, so `sys.args` is always
    /// registered and needs no grant.
    pub fn args(mut self, args: Vec<String>) -> Self {
        self.script_args = args;
        self
    }

    /// Grant polyglot execution for the given languages (canonical: "python", "javascript",
    /// "bash"). Each becomes a `polyglot.<lang>` gate in the registry. Without this, @lang blocks
    /// refuse to spawn — polyglot is NOT ambient.
    pub fn polyglot(mut self, langs: &[&'static str]) -> Self {
        self.polyglot = langs.to_vec();
        self
    }

    /// Run granted `@lang` blocks through `executor` instead of the built-in
    /// local-interpreter runner (CRUSH-271). It does not grant anything: the
    /// languages still need [`polyglot`](Self::polyglot), and a block without
    /// its grant is refused before the executor is called.
    pub fn polyglot_executor(mut self, executor: Arc<dyn crush_vm::PolyglotExecutor>) -> Self {
        self.polyglot_executor = Some(executor);
        self
    }

    /// Enable filesystem capabilities: `fs.read`, `fs.write`, `fs.append`,
    /// `fs.exists`, `fs.is_dir`, `fs.is_file`, `fs.stat`, `fs.list`, the
    /// coreutils `fs.ls/cat/pwd/cd/mkdir/rm/cp/mv/touch/find`, and the
    /// `text.*` file tools — all confined to [`fs_root`](Self::fs_root).
    pub fn fs(mut self, enable: bool) -> Self {
        self.fs = enable;
        self
    }

    /// Enable only read-only filesystem capabilities (`fs.read`, `fs.read_bytes`,
    /// `fs.readlink`, `fs.exists`, `fs.is_dir`, `fs.is_file`, `fs.stat`,
    /// `fs.list`, `fs.ls`, `fs.cat`, `fs.pwd`, `fs.cd`, `fs.find`, and
    /// `text.head/tail/wc/cut/grep`), confined to [`fs_root`](Self::fs_root) (#652).
    pub fn fs_read_only(mut self, enable: bool) -> Self {
        self.fs_read_only = enable;
        self
    }

    /// Enable specific named filesystem capabilities (e.g. `fs.read`, `fs.list`,
    /// `fs-read`, `text.grep`), confined to [`fs_root`](Self::fs_root) (#652).
    /// Non-filesystem capability names are ignored so CLI `--cap` lists can be
    /// forwarded directly.
    pub fn fs_caps<I, S>(mut self, caps: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.fs_caps.extend(caps.into_iter().map(Into::into));
        self
    }

    /// Restrict filesystem access to paths under `root`.
    pub fn fs_root(mut self, root: impl Into<String>) -> Self {
        self.fs_root = Some(root.into());
        self
    }

    /// Enable the filesystem capabilities ([`fs`](Self::fs)) over an empty
    /// in-memory tree instead of the host's disk: the same caps, the same
    /// sandbox rules and the same results and error messages as an empty
    /// `fs_root` directory, for a host with no disk to give (a browser). The
    /// files live as long as the registry this builds.
    pub fn fs_memory(self) -> Self {
        self.fs_memory_with_clock(crate::fs_backend::system_clock)
    }

    /// [`fs_memory`](Self::fs_memory) with the files' modification times read
    /// from `clock`, for a host with no system clock: on
    /// `wasm32-unknown-unknown` `SystemTime::now()` panics, so crush-web
    /// passes JavaScript's `Date.now()` (#534).
    pub fn fs_memory_with_clock(mut self, clock: crate::fs_backend::Clock) -> Self {
        self.fs = true;
        self.fs_root = Some("/".to_string());
        self.fs_backend = Some(Arc::new(crate::fs_backend::MemFs::with_clock(clock)));
        self
    }

    /// Enable environment variable access (`env.get`, `env.all`, `env.home_dir`).
    /// The grant exposes the host process environment, with any
    /// [`with_env_var`](Self::with_env_var) values layered on top.
    pub fn env(mut self, enable: bool) -> Self {
        self.env = enable;
        self
    }

    /// Inject a specific environment variable value.
    pub fn with_env_var(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env_vars.insert(key.into(), value.into());
        self
    }

    /// Enable time capabilities (`time.now`, `time.now_ms`, `time.now_iso`,
    /// `time.elapsed`, `time.sleep`, and its alias `async.sleep`).
    pub fn time(mut self, enable: bool) -> Self {
        self.time = enable;
        self
    }

    /// Enable message-bus capabilities (`message_bus.publish`, `message_bus.subscribe`, `message_bus.recv`).
    pub fn bus(mut self, enable: bool) -> Self {
        self.bus = enable;
        self
    }

    /// Enable task-management capabilities (`task.start`, `task.stop`, `task.list`).
    pub fn task(mut self, enable: bool) -> Self {
        self.task = enable;
        self
    }

    /// Enable terminal capabilities (`term.read_key`, `term.raw`,
    /// `term.size`) for games and TUIs (#636), granted by `--term`. Key
    /// names are browser-style, matching crush-gui's `ui.*` key events. The
    /// host, not the caps, owns the restore guarantee: wrap the run in a
    /// [`crate::term::TermGuard`] so raw mode ends and the cursor shows on
    /// normal exit, error and panic.
    #[cfg(feature = "term")]
    pub fn term(mut self, enable: bool) -> Self {
        self.term = enable;
        self
    }

    /// Queue scripted key bytes [`term.read_key`](Self::term) consumes
    /// before stdin — how tests and keyboard-owning hosts feed keys. With
    /// this unset, `term.read_key` reads process stdin (crossterm on a
    /// terminal, byte decoding on a pipe).
    #[cfg(feature = "term")]
    pub fn term_input(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.term_input = Some(std::sync::Arc::new(std::sync::Mutex::new(bytes.into())));
        self
    }

    /// Enable knowledge-graph capabilities (`akg.write`, `akg.read`, `akg.search`).
    pub fn akg(mut self, enable: bool) -> Self {
        self.akg = enable;
        self
    }

    /// Enable process capabilities (`process.exec`).
    pub fn process(mut self, enable: bool) -> Self {
        self.process = enable;
        self
    }

    /// Enable `gpu.launch` (CRUSH-zorro-3). Kernels come from the program given to
    /// [`Self::gpu_program`]; without one, every launch fails with "no function".
    #[cfg(feature = "gpu")]
    pub fn gpu(mut self, enable: bool) -> Self {
        self.gpu = enable;
        self
    }

    /// The program whose kernel functions `gpu.launch` may compile and run: the
    /// CASM of the program being executed.
    #[cfg(feature = "gpu")]
    pub fn gpu_program(mut self, program: Arc<casm::Program>) -> Self {
        self.gpu_program = Some(program);
        self
    }

    /// Enable cryptography capabilities (`crypto.sha256`, `crypto.random`).
    pub fn crypto(mut self, enable: bool) -> Self {
        self.crypto = enable;
        self
    }

    /// Enable graphics capabilities (`graphics.canvas`, `graphics.rect`,
    /// `graphics.circle`, `graphics.text`, `graphics.to_svg`).
    #[cfg(feature = "graphics")]
    pub fn graphics(mut self, enable: bool) -> Self {
        self.graphics = enable;
        self
    }

    /// Enable network capabilities (`net.http_get`, `net.http_post`).
    #[cfg(feature = "net")]
    pub fn net(mut self, enable: bool) -> Self {
        self.net = enable;
        self
    }

    /// Enable raw TCP client sockets: `tcp.connect`, `tcp.tls_wrap` and the
    /// `tcp.send`/`tcp.recv`/`tcp.close`/`tcp.ping` that act on a connection
    /// (CRUSH-318). Not implied by [`net`](Self::net), which is HTTP only.
    #[cfg(feature = "tcp")]
    pub fn tcp(mut self, enable: bool) -> Self {
        self.tcp = enable;
        self
    }

    /// Enable raw TCP *server* sockets: `tcp.listen` and `tcp.accept` (plus
    /// `tcp.send`/`tcp.recv`/`tcp.close`/`tcp.ping` for the connections they
    /// hand out). A stronger grant than [`tcp`](Self::tcp): the program becomes
    /// reachable from other hosts. Does not grant outbound `tcp.connect`.
    #[cfg(feature = "tcp")]
    pub fn tcp_listen(mut self, enable: bool) -> Self {
        self.tcp_listen = enable;
        self
    }

    /// Set the maximum HTTP response size in bytes.
    #[cfg(feature = "net")]
    pub fn net_max_response_bytes(mut self, n: usize) -> Self {
        self.net_max_response_bytes = n;
        self
    }

    /// Enable database capabilities (`db.query`, `db.execute`) on the given path.
    #[cfg(feature = "db")]
    pub fn db(mut self, path: impl Into<String>) -> Self {
        self.db_path = Some(path.into());
        self
    }

    /// Enable standard library capabilities (str.*, math.*, etc.).
    #[cfg(feature = "stdlib")]
    pub fn stdlib(mut self, enable: bool) -> Self {
        self.stdlib = enable;
        self
    }

    /// Inject a pre-built `CrushIndex` to enable `codebase.*` capabilities.
    ///
    /// Build the index by calling `CrushIndex::add_program` for each compiled
    /// Crush module, then pass it here before calling `build()`.
    pub fn codebase(mut self, index: CrushIndex) -> Self {
        self.codebase_index = Some(Arc::new(index));
        self
    }

    /// Which OS sandbox `process.exec` and `task.start` children run in.
    /// The default picks one and refuses to start a child when none is
    /// available, as in a build without the backends.
    pub fn os_sandbox(mut self, mode: crush_vm::os_sandbox::Mode) -> Self {
        self.os_sandbox = mode;
        self
    }

    /// Let child processes run unconfined when no sandbox backend is
    /// available, or when the mode is `Off`.
    pub fn allow_unsandboxed_exec(mut self, allow: bool) -> Self {
        self.allow_unsandboxed_exec = allow;
        self
    }

    /// Build the [`HostCaps`] registry.
    /// **CRUSH-32**: register the `ai_native.*` capability surface. All 10
    /// gates (`ai_native.query`, `ai_native.synthesize`,
    /// `ai_native.agent_delegation`, `ai_native.semantic_match`,
    /// `ai_native.learning_loop`, `ai_native.context_aware`,
    /// `ai_native.toolchain`, `ai_native.goal_declaration`,
    /// `ai_native.progress_update`, `ai_native.knowledge_sharing`) are
    /// registered as deterministic stubs returning
    /// `Value::Map({ok: true, kind: "<name>", echo: <args>})`, except
    /// `ai_native.toolchain`, which is the real strategy engine (CRUSH-157):
    /// it runs each step through the capabilities this builder granted, and
    /// nothing else. Real AI backends will replace the stubs in later
    /// milestones, but the surface shape and gate names are stable.
    pub fn ai_native(mut self, enable: bool) -> Self {
        self.ai_native = enable;
        self
    }

    /// **CRUSH-158**: answer `ai_native.query` with `provider` instead of the
    /// echo stub. Takes effect only together with [`Self::ai_native`]`(true)`
    /// — supplying a backend is not a grant.
    pub fn query_provider(
        mut self,
        provider: Arc<dyn crate::ai_native::providers::QueryProvider>,
    ) -> Self {
        self.query_provider = Some(provider);
        self
    }

    /// **CRUSH-158**: run `ai_native.agent_delegation` on `backend` instead
    /// of the echo stub. Like [`Self::query_provider`], needs `ai_native(true)`.
    pub fn delegation_backend(
        mut self,
        backend: Arc<dyn crate::ai_native::providers::DelegationBackend>,
    ) -> Self {
        self.delegation_backend = Some(backend);
        self
    }

    pub fn build(self) -> HostCaps {
        let mut caps = HostCaps::new();
        caps.register(Box::new(crush_caison::vm_cap::CaisonParseCap::new()));
        // Deprecated pre-rename name; removed in 0.5 (CRUSH-149).
        caps.register(Box::new(
            crush_caison::vm_cap::CaisonParseCap::deprecated_alias(),
        ));
        // Scripting basics, always registered: neither reaches outside the VM.
        caps.register(Box::new(SysArgsCap {
            args: self.script_args.clone(),
        }));
        caps.register(Box::new(SysExitCap));
        caps.register(Box::new(IoIsTtyCap));
        caps.grant_polyglot(&self.polyglot);
        if let Some(executor) = self.polyglot_executor.clone() {
            caps.set_polyglot_executor(executor);
        }
        if self.fs {
            // One sandbox, so `fs.cd` moves the working directory every
            // file cap in this registry resolves against.
            let root = self.fs_root.as_deref().unwrap_or(".");
            let fs = match self.fs_backend.clone() {
                Some(backend) => FsSandbox::with_backend(root, backend),
                None => FsSandbox::new(root),
            };
            register_fs_caps(&mut caps, &fs);
        } else if self.fs_read_only || !self.fs_caps.is_empty() {
            let root = self.fs_root.as_deref().unwrap_or(".");
            let fs = match self.fs_backend.clone() {
                Some(backend) => FsSandbox::with_backend(root, backend),
                None => FsSandbox::new(root),
            };
            if self.fs_read_only {
                register_fs_read_caps(&mut caps, &fs);
            }
            if !self.fs_caps.is_empty() {
                let mut all_fs = HostCaps::new();
                register_fs_caps(&mut all_fs, &fs);
                for handler in all_fs.into_handlers() {
                    let name = handler.spec().name;
                    if self
                        .fs_caps
                        .iter()
                        .any(|entry| crate::effects::covers(entry, &name))
                    {
                        caps.register_shared(handler);
                    }
                }
            }
        }
        let exec_policy = {
            let mut env: Vec<(String, String)> = self
                .env_vars
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            env.sort();
            ExecPolicy {
                mode: self.os_sandbox,
                allow_unsandboxed: self.allow_unsandboxed_exec,
                // An in-memory filesystem is nothing a child can see.
                fs_root: match self.fs_backend {
                    Some(_) => None,
                    None => Some(self.fs_root.as_deref().unwrap_or(".").into()),
                },
                env,
            }
        };
        if self.env {
            caps.register(Box::new(EnvAllCap {
                overrides: self.env_vars.clone(),
            }));
            caps.register(Box::new(EnvHomeDirCap {
                overrides: self.env_vars.clone(),
            }));
            caps.register(Box::new(EnvTempDirCap {
                overrides: self.env_vars.clone(),
            }));
            caps.register(Box::new(EnvGetCap::new(self.env_vars)));
        }
        if self.time {
            caps.register(Box::new(TimeNowCap));
            caps.register(Box::new(TimeNowMsCap));
            caps.register(Box::new(TimeNowIsoCap));
            caps.register(Box::new(TimeElapsedCap));
            caps.register(Box::new(TimeSleepCap));
            caps.register(Box::new(AsyncSleepCap));
        }
        if self.bus {
            crate::bus::register(&mut caps);
        }
        if self.task {
            crate::task::register_with(&mut caps, exec_policy.clone());
        }
        #[cfg(feature = "term")]
        if self.term {
            crate::term::register(&mut caps, self.term_input.clone());
        }
        if self.akg {
            crate::akg::register(&mut caps);
        }
        if self.process {
            caps.register(Box::new(SandboxedProcessExecCap(exec_policy)));
            caps.register(Box::new(SysPidCap));
        }
        if self.crypto {
            caps.register(Box::new(CryptoSha256Cap));
            caps.register(Box::new(CryptoSha512Cap));
            caps.register(Box::new(CryptoHmacSha256Cap));
            caps.register(Box::new(CryptoConstantTimeEqCap));
            caps.register(Box::new(CryptoRandomCap));
        }
        #[cfg(feature = "gpu")]
        if self.gpu {
            crate::gpu::register(&mut caps, self.gpu_program.clone());
        }
        #[cfg(feature = "graphics")]
        if self.graphics {
            crate::graphics::register(&mut caps);
        }
        #[cfg(feature = "net")]
        if self.net {
            crate::net::register(&mut caps, self.net_max_response_bytes.max(1));
        }
        #[cfg(feature = "tcp")]
        if self.tcp || self.tcp_listen {
            // One connection table, so an id from `tcp.accept` works in `tcp.recv`.
            let state = crush_net::new_state();
            crush_net::register_io(&mut caps, std::sync::Arc::clone(&state));
            if self.tcp {
                crush_net::register_client(&mut caps, std::sync::Arc::clone(&state));
            }
            if self.tcp_listen {
                crush_net::register_listen(&mut caps, state);
            }
        }
        #[cfg(feature = "db")]
        if let Some(path) = self.db_path {
            if let Err(e) = crate::db::register(&mut caps, &path) {
                eprintln!("crush-lang-sdk: failed to register db capabilities: {e}");
            }
        }
        // The stdlib is pure: declared with no effects as a family.
        #[cfg(feature = "stdlib")]
        if self.stdlib {
            let mut stdlib = HostCaps::new();
            crate::stdlib::register_with_rng(
                &mut stdlib,
                Arc::new(Mutex::new(crate::stdlib::RngState::new(0))),
            );
            crate::effects::register_all(&mut caps, stdlib, &[]);
        }
        if let Some(idx) = self.codebase_index {
            crate::codebase::register(&mut caps, idx);
        }
        if self.ai_native {
            crate::ai_native::register_with(
                &mut caps,
                self.query_provider,
                self.delegation_backend,
            );
        }
        crate::effects::declare(caps)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Filesystem helpers
// ─────────────────────────────────────────────────────────────────────────────

/// Resolve `path` against `cwd` (relative to `root`) and confine it to
/// `root`. With `follow` false the last component is not resolved through a
/// symlink, so `fs.rm`/`fs.mv` act on a link rather than on what it names.
fn resolve_in(
    backend: &dyn crate::fs_backend::FsBackend,
    root: &str,
    cwd: &std::path::Path,
    path: &Value,
    follow: bool,
) -> Result<std::path::PathBuf, String> {
    use std::path::{Component, Path};

    let s = crate::caps::value_as_text(path);
    let p = Path::new(&s);
    // has_root, as is_absolute on unix: on wasm32-unknown-unknown (crush-web's
    // in-memory fs) std calls `/x` relative, and `/etc/x` would be refused
    // only later, as an escape, with a different message.
    if p.has_root() {
        return Err(format!("absolute paths are not allowed: {s}"));
    }
    let escapes = || Unconfined::Escapes.message(&s);
    let root = Path::new(root);
    let root_canonical = backend
        .canonicalize(root)
        .unwrap_or_else(|_| root.to_path_buf());

    // Resolve `.` / `..` lexically first. A path that does not exist yet
    // (an `fs.write` target) cannot be canonicalized, and `Path::starts_with`
    // compares components, so `<root>/../x` used to pass the check below and
    // let `fs.write("../x", ..)` write outside the sandbox.
    let mut relative = cwd.to_path_buf();
    for component in p.components() {
        match component {
            Component::CurDir => {}
            Component::Normal(part) => relative.push(part),
            Component::ParentDir => {
                if !relative.pop() {
                    return Err(escapes());
                }
            }
            Component::RootDir | Component::Prefix(_) => return Err(escapes()),
        }
    }

    // Not following the last component: confine its parent, keep the name.
    if !follow && let Some(name) = relative.file_name().map(|n| n.to_os_string()) {
        let parent = relative.parent().unwrap_or(Path::new("")).to_path_buf();
        let dir = confine(backend, &root_canonical, &parent).map_err(|e| e.message(&s))?;
        return Ok(dir.join(name));
    }
    confine(backend, &root_canonical, &relative).map_err(|e| e.message(&s))
}

/// Why [`confine`] refused a path.
enum Unconfined {
    Escapes,
    Loop,
}

impl Unconfined {
    fn message(&self, path: &str) -> String {
        match self {
            Unconfined::Escapes => format!("path escapes sandbox root: {path}"),
            Unconfined::Loop => format!("too many levels of symbolic links: {path}"),
        }
    }
}

/// Most symlinks one path may pass through, as the kernel's `ELOOP` limit.
const MAX_SYMLINKS: usize = 40;

/// Join `relative` onto the canonical root and resolve it one component at a
/// time, following every symlink — dangling ones included — and refuse the
/// result unless it is inside the root.
///
/// `canonicalize` cannot be used for this: it fails on a dangling link, and
/// treating that link as a new file under its (in-root) parent let
/// `fs.write` follow it out of the root (CRUSH-180). Here the resolved prefix
/// never contains a symlink, so `..` after it is exact, and a link's target
/// is resolved whether or not it exists. Components past the first missing
/// one cannot be links and are kept as they are.
fn confine(
    backend: &dyn crate::fs_backend::FsBackend,
    root_canonical: &std::path::Path,
    relative: &std::path::Path,
) -> Result<std::path::PathBuf, Unconfined> {
    use std::ffi::OsString;
    use std::path::{Component, Path};

    // Pending components, last one first, so a link's target can be pushed
    // in front of what remains.
    fn queue(path: &Path, pending: &mut Vec<Option<OsString>>) {
        for c in path.components().rev() {
            match c {
                Component::Normal(part) => pending.push(Some(part.to_os_string())),
                Component::ParentDir => pending.push(None),
                Component::CurDir => {}
                // An absolute target restarts from `/`; the root check below
                // decides whether it is allowed.
                Component::RootDir | Component::Prefix(_) => {
                    pending.push(Some(c.as_os_str().to_os_string()))
                }
            }
        }
    }

    let mut resolved = root_canonical.to_path_buf();
    let mut pending = Vec::new();
    queue(relative, &mut pending);
    let mut links = 0;
    while let Some(next) = pending.pop() {
        let Some(part) = next else {
            resolved.pop();
            continue;
        };
        let candidate = resolved.join(&part); // an absolute `part` replaces it
        match backend.symlink_kind(&candidate) {
            Ok(crate::fs_backend::Kind::Symlink) => {
                links += 1;
                if links > MAX_SYMLINKS {
                    return Err(Unconfined::Loop);
                }
                let target = backend
                    .read_link(&candidate)
                    .map_err(|_| Unconfined::Escapes)?;
                queue(&target, &mut pending);
            }
            // Present and not a link, or missing (so nothing below it can be
            // a link either): it is part of the resolved path as written.
            _ => resolved = candidate,
        }
    }
    if resolved.starts_with(root_canonical) {
        Ok(resolved)
    } else {
        Err(Unconfined::Escapes)
    }
}

/// Open a path [`FsSandbox::resolve`] returned for writing, creating it if it
/// does not exist. `truncate` empties an existing file; otherwise it is kept.
///
/// The path was symlink-free when it was resolved. This narrows the window
/// for its last component to be swapped for a link afterwards: a new file is
/// created with `O_EXCL`, which never follows a link, and an existing one is
/// opened without truncation and checked to be the same file the path names
/// (`lstat` vs `fstat`) before anything is written to it.
pub(crate) fn open_for_write(
    path: &std::path::Path,
    truncate: bool,
) -> std::io::Result<std::fs::File> {
    open_for_write_opts(path, false, truncate)
}

/// Open `path` for writing (and optionally reading) without ever following a
/// symlink (CRUSH-180): uses `O_NOFOLLOW` on Unix, `create_new` when missing,
/// and an `lstat`/`fstat` `(dev, ino)` identity check before any truncation.
pub(crate) fn open_for_write_opts(
    path: &std::path::Path,
    read: bool,
    truncate: bool,
) -> std::io::Result<std::fs::File> {
    use std::io::{Error, ErrorKind};
    let mut create_opts = std::fs::OpenOptions::new();
    create_opts.read(read).write(true).create_new(true);
    let mut existing_opts = std::fs::OpenOptions::new();
    existing_opts.read(read).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        create_opts.custom_flags(libc::O_NOFOLLOW);
        existing_opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => create_opts.open(path)?,
        Err(e) => return Err(e),
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(Error::other("refusing to write through a symlink"));
        }
        Ok(_) => existing_opts.open(path)?,
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata()?;
        let named = std::fs::symlink_metadata(path)?;
        if named.file_type().is_symlink()
            || (opened.dev(), opened.ino()) != (named.dev(), named.ino())
        {
            return Err(Error::other("path changed while it was being opened"));
        }
    }
    if truncate {
        file.set_len(0)?;
    }
    Ok(file)
}

/// Open `path` for reading without following a symlink (closes the read-side
/// TOCTOU window via `O_NOFOLLOW` + `lstat`/`fstat` identity check).
pub(crate) fn open_for_read_nofollow(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata()?;
        let named = std::fs::symlink_metadata(path)?;
        if named.file_type().is_symlink()
            || (opened.dev(), opened.ino()) != (named.dev(), named.ino())
        {
            return Err(std::io::Error::other(
                "path changed while it was being opened",
            ));
        }
    }
    Ok(file)
}

/// The `--fs` sandbox one registry's file caps share: the root, plus the
/// working directory `fs.cd` moves (CRUSH-151, decision C-5). The working
/// directory is per-registry — local to the VM the registry serves — always
/// inside the root, and never the host process's cwd.
#[derive(Clone)]
pub(crate) struct FsSandbox {
    root: String,
    /// Relative to the canonical root; empty = the root itself.
    cwd: Arc<std::sync::Mutex<std::path::PathBuf>>,
    /// Where the files are: the host's disk, or memory (`fs_memory`).
    backend: Arc<dyn crate::fs_backend::FsBackend>,
}

impl FsSandbox {
    pub(crate) fn new(root: &str) -> Self {
        Self::with_backend(root, Arc::new(crate::fs_backend::DiskFs))
    }

    pub(crate) fn with_backend(root: &str, backend: Arc<dyn crate::fs_backend::FsBackend>) -> Self {
        Self {
            root: root.to_string(),
            cwd: Arc::default(),
            backend,
        }
    }

    /// The storage every file cap of this sandbox goes through.
    pub(crate) fn backend(&self) -> &dyn crate::fs_backend::FsBackend {
        &*self.backend
    }

    /// Canonical path of the sandbox root itself.
    pub(crate) fn canonical_root(&self) -> Result<std::path::PathBuf, String> {
        self.backend
            .canonicalize(std::path::Path::new(&self.root))
            .map_err(|e| format!("fs: cannot resolve root '{}': {e}", self.root))
    }

    /// Whether `path` names a directory (following symlinks), as `Path::is_dir`.
    pub(crate) fn is_dir(&self, path: &std::path::Path) -> bool {
        matches!(self.backend.kind(path), Ok(crate::fs_backend::Kind::Dir))
    }

    /// Whether `path` names a regular file (following symlinks), as `Path::is_file`.
    pub(crate) fn is_file(&self, path: &std::path::Path) -> bool {
        matches!(self.backend.kind(path), Ok(crate::fs_backend::Kind::File))
    }

    fn cwd(&self) -> std::path::PathBuf {
        self.cwd.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn root_canonical(&self) -> std::path::PathBuf {
        let root = std::path::Path::new(&self.root);
        self.backend
            .canonicalize(root)
            .unwrap_or_else(|_| root.to_path_buf())
    }

    /// Resolve a program path against the working directory, inside the root.
    pub(crate) fn resolve(&self, path: &Value) -> Result<std::path::PathBuf, String> {
        resolve_in(&*self.backend, &self.root, &self.cwd(), path, true)
    }

    /// Like [`resolve`](Self::resolve), but a symlink in the last component
    /// is the target itself rather than what it points to.
    pub(crate) fn resolve_nofollow(&self, path: &Value) -> Result<std::path::PathBuf, String> {
        resolve_in(&*self.backend, &self.root, &self.cwd(), path, false)
    }

    /// `fs.cd`: move the working directory to an existing directory.
    pub(crate) fn cd(&self, path: &Value) -> Result<(), String> {
        let target = self.resolve(path)?;
        if !self.is_dir(&target) {
            return Err(format!("fs.cd {}: not a directory", self.display(&target)));
        }
        let relative = target
            .strip_prefix(self.root_canonical())
            .map_err(|_| format!("fs.cd {}: outside the sandbox", self.display(&target)))?
            .to_path_buf();
        *self.cwd.lock().unwrap_or_else(|e| e.into_inner()) = relative;
        Ok(())
    }

    /// `fs.pwd`: the working directory relative to the root, `.` at the root.
    pub(crate) fn pwd(&self) -> String {
        let cwd = self.cwd();
        if cwd.as_os_str().is_empty() {
            ".".to_string()
        } else {
            cwd.to_string_lossy().into_owned()
        }
    }

    /// A resolved path as the program sees it (relative to the root), so
    /// error messages never print the host's absolute path.
    pub(crate) fn display(&self, path: &std::path::Path) -> String {
        match path.strip_prefix(self.root_canonical()) {
            Ok(p) if p.as_os_str().is_empty() => ".".to_string(),
            Ok(p) => p.to_string_lossy().into_owned(),
            Err(_) => path.to_string_lossy().into_owned(),
        }
    }

    /// Refuse to remove or move the root, the working directory, or any
    /// directory containing it — the sandbox would lose its footing.
    pub(crate) fn refuse_working_dir(
        &self,
        cap: &str,
        path: &std::path::Path,
    ) -> Result<(), String> {
        let cwd = self.root_canonical().join(self.cwd());
        if cwd.starts_with(path) {
            return Err(format!(
                "{cap} {}: refusing to remove or move the sandbox root or the working directory",
                self.display(path)
            ));
        }
        Ok(())
    }
}

pub struct FsReadCap {
    fs: FsSandbox,
}

impl FsReadCap {
    /// A stand-alone cap confined to `root`, with its own working directory
    /// (the builder shares one sandbox across all file caps instead).
    pub fn new(root: &str) -> Self {
        Self {
            fs: FsSandbox::new(root),
        }
    }
}

impl HostCap for FsReadCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.read".to_string(),
            argc: Some(1),
            returns: true,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let path = self.fs.resolve(&args[0])?;
        let data = self
            .fs
            .backend()
            .read_to_string(&path)
            .map_err(|e| format!("fs.read {}: {e}", self.fs.display(&path)))?;
        Ok(Some(Value::Str(data)))
    }
}

/// `fs.read_bytes(path)`: read raw bytes from a file inside the sandbox
/// without UTF-8 decoding.
pub struct FsReadBytesCap {
    fs: FsSandbox,
}

impl FsReadBytesCap {
    pub fn new(root: &str) -> Self {
        Self {
            fs: FsSandbox::new(root),
        }
    }
}

impl HostCap for FsReadBytesCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.read_bytes".to_string(),
            argc: Some(1),
            returns: true,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let path = self.fs.resolve(&args[0])?;
        let data = self
            .fs
            .backend()
            .read_bytes(&path)
            .map_err(|e| format!("fs.read_bytes {}: {e}", self.fs.display(&path)))?;
        Ok(Some(Value::Bytes(data)))
    }
}

pub struct FsWriteCap {
    fs: FsSandbox,
}

impl FsWriteCap {
    /// A stand-alone cap confined to `root`, with its own working directory
    /// (the builder shares one sandbox across all file caps instead).
    pub fn new(root: &str) -> Self {
        Self {
            fs: FsSandbox::new(root),
        }
    }
}

impl HostCap for FsWriteCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.write".to_string(),
            argc: Some(2),
            returns: false,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let path = self.fs.resolve(&args[0])?;
        let data = fs_write_payload("fs.write", &args[1])?;
        self.fs
            .backend()
            .write(&path, &data)
            .map_err(|e| format!("fs.write {}: {e}", self.fs.display(&path)))?;
        Ok(None)
    }
}

/// `fs.append(path, data)`: like [`FsWriteCap`], but keeps what is already in
/// the file and adds `data` after it (CRUSH-240). Creates the file if it does
/// not exist. `>>` in a Crush script, and a log line at a time.
pub struct FsAppendCap {
    fs: FsSandbox,
}

impl FsAppendCap {
    /// A stand-alone cap confined to `root`, with its own working directory
    /// (the builder shares one sandbox across all file caps instead).
    pub fn new(root: &str) -> Self {
        Self {
            fs: FsSandbox::new(root),
        }
    }
}

impl HostCap for FsAppendCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.append".to_string(),
            argc: Some(2),
            returns: false,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let path = self.fs.resolve(&args[0])?;
        let data = fs_write_payload("fs.append", &args[1])?;
        self.fs
            .backend()
            .append(&path, &data)
            .map_err(|e| format!("fs.append {}: {e}", self.fs.display(&path)))?;
        Ok(None)
    }
}

/// The bytes `fs.write` and `fs.append` put in the file (#302): a string as
/// UTF-8, `bytes` and buffers raw (the same reading `bytes.*` / `binary.*`
/// give them, so a buffer cell outside 0..=255 is an error), and any other
/// data value as its text form. A value whose text form is only a placeholder
/// (`<fn f>`, `<handle 3>`, …) is refused instead of being written.
fn fs_write_payload(cap: &str, value: &Value) -> Result<Vec<u8>, String> {
    match value {
        Value::Str(s) => Ok(s.as_bytes().to_vec()),
        Value::Bytes(_) | Value::Vector(_) => crate::stdlib::bytes::byte_view(cap, value),
        Value::Func(_) | Value::Handle(_) | Value::Foreign(_) | Value::Cell(_) | Value::Kind(_) => {
            Err(format!(
                "{cap}: a {} has no file form; write a string, bytes or a buffer",
                value.type_name()
            ))
        }
        other => Ok(crate::caps::value_as_text(other).into_bytes()),
    }
}

pub struct FsExistsCap {
    fs: FsSandbox,
}

impl FsExistsCap {
    /// A stand-alone cap confined to `root`, with its own working directory
    /// (the builder shares one sandbox across all file caps instead).
    pub fn new(root: &str) -> Self {
        Self {
            fs: FsSandbox::new(root),
        }
    }
}

impl HostCap for FsExistsCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.exists".to_string(),
            argc: Some(1),
            returns: true,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let path = self.fs.resolve(&args[0])?;
        Ok(Some(Value::Int(if self.fs.backend().kind(&path).is_ok() {
            1
        } else {
            0
        })))
    }
}

/// Register the whole filesystem capability group into `caps`, confined to
/// `root`: the file caps (`fs.read`, `fs.write`, `fs.append`, `fs.exists`,
/// `fs.is_dir`, `fs.is_file`, `fs.stat`, `fs.list`) plus the `fs.*` /
/// `text.*` coreutils. `HostCapsBuilder::fs(true)`
/// builds this group for hosts that want a builder; this is for a host that
/// already owns its registry — `crush-walk-run`, whose shell programs need the
/// coreutils for `>`, `<`, `cat`, `cp`, …
pub fn register_fs(caps: &mut HostCaps, root: &str) {
    register_fs_caps(caps, &FsSandbox::new(root));
}

fn register_fs_read_caps(caps: &mut HostCaps, fs: &FsSandbox) {
    caps.register(Box::new(FsReadCap { fs: fs.clone() }));
    caps.register(Box::new(FsReadBytesCap { fs: fs.clone() }));
    caps.register(Box::new(FsReadlinkCap { fs: fs.clone() }));
    caps.register(Box::new(FsExistsCap { fs: fs.clone() }));
    caps.register(Box::new(FsIsDirCap { fs: fs.clone() }));
    caps.register(Box::new(FsIsFileCap { fs: fs.clone() }));
    caps.register(Box::new(FsStatCap { fs: fs.clone() }));
    caps.register(Box::new(FsListCap { fs: fs.clone() }));
    crate::fs_tools::register_read_only(caps, fs);
    crate::text_tools::register(caps, fs);
}

fn register_fs_caps(caps: &mut HostCaps, fs: &FsSandbox) {
    register_fs_read_caps(caps, fs);
    caps.register(Box::new(FsTempFileCap { fs: fs.clone() }));
    caps.register(Box::new(FsSymlinkCap { fs: fs.clone() }));
    caps.register(Box::new(FsChmodCap { fs: fs.clone() }));
    caps.register(Box::new(FsWriteCap { fs: fs.clone() }));
    caps.register(Box::new(FsAppendCap { fs: fs.clone() }));
    crate::fs_tools::register_write(caps, fs);
    crate::fs_handles::register(caps, fs);
}

/// `fs.readlink(path) -> str`: read the target of a symbolic link inside the
/// sandbox (without following the symlink itself).
pub struct FsReadlinkCap {
    fs: FsSandbox,
}

impl HostCap for FsReadlinkCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.readlink".to_string(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let path = self.fs.resolve_nofollow(&args[0])?;
        let target = self
            .fs
            .backend()
            .read_link(&path)
            .map_err(|e| format!("fs.readlink {}: {e}", self.fs.display(&path)))?;
        Ok(Some(Value::Str(target.to_string_lossy().into_owned())))
    }
}

/// `fs.temp_file(prefix?) -> str`: create a unique empty file inside the
/// sandbox and return its sandbox-relative name.
pub struct FsTempFileCap {
    fs: FsSandbox,
}

impl HostCap for FsTempFileCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.temp_file".to_string(),
            argc: None,
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        use std::collections::hash_map::RandomState;
        use std::hash::{BuildHasher, Hasher};
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let prefix = match args.as_slice() {
            [] => "tmp",
            [Value::Str(s)] => s.as_str(),
            [other] => {
                return Err(format!(
                    "fs.temp_file: prefix must be string, got {}",
                    other.type_name()
                ));
            }
            _ => {
                return Err(format!(
                    "fs.temp_file: expected 0 or 1 argument, got {}",
                    args.len()
                ));
            }
        };
        if prefix.contains('/') || prefix.contains('\\') || prefix.contains("..") {
            return Err("fs.temp_file: prefix must not contain path separators".into());
        }
        for _ in 0..32 {
            let mut h = RandomState::new().build_hasher();
            h.write_u64(SEQ.fetch_add(1, Ordering::Relaxed));
            let rand = h.finish();
            let name = format!("{prefix}-{rand:016x}.tmp");
            let path = self.fs.resolve_nofollow(&Value::Str(name.clone()))?;
            match self.fs.backend().create_new_empty(&path) {
                Ok(()) => return Ok(Some(Value::Str(name))),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(format!("fs.temp_file: {e}")),
            }
        }
        Err("fs.temp_file: failed to allocate unique temporary filename".into())
    }
}

/// Compute a relative path from `base_dir` to `target` so symlinks never embed
/// the host's canonical absolute sandbox root.
fn relative_path(base_dir: &std::path::Path, target: &std::path::Path) -> std::path::PathBuf {
    let base: Vec<_> = base_dir.components().collect();
    let tgt: Vec<_> = target.components().collect();
    let common = base
        .iter()
        .zip(tgt.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut out = std::path::PathBuf::new();
    for _ in common..base.len() {
        out.push("..");
    }
    for comp in &tgt[common..] {
        out.push(comp.as_os_str());
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// `fs.symlink(target, link_path) -> null`: create a symbolic link inside the
/// sandbox (unix only). Stores a relative target so `fs.readlink` does not
/// leak the host root path.
pub struct FsSymlinkCap {
    fs: FsSandbox,
}

impl HostCap for FsSymlinkCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.symlink".to_string(),
            argc: Some(2),
            returns: false,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let target = self.fs.resolve(&args[0])?;
        let link = self.fs.resolve_nofollow(&args[1])?;
        let link_parent = link
            .parent()
            .ok_or_else(|| "fs.symlink: invalid link path".to_string())?;
        let rel_target = relative_path(link_parent, &target);
        self.fs
            .backend()
            .symlink(&rel_target, &link)
            .map_err(|e| format!("fs.symlink {}: {e}", self.fs.display(&link)))?;
        Ok(None)
    }
}

/// `fs.chmod(path, mode) -> null`: set unix permission bits (`0..=0o777`)
/// inside the sandbox. Refuses special bits (setuid/setgid/sticky), symlinks,
/// and the sandbox root itself.
pub struct FsChmodCap {
    fs: FsSandbox,
}

impl HostCap for FsChmodCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.chmod".to_string(),
            argc: Some(2),
            returns: false,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let path = self.fs.resolve_nofollow(&args[0])?;
        let root = self.fs.canonical_root()?;
        if path == root {
            return Err("fs.chmod: refusing to change permissions on sandbox root".into());
        }
        let mode = match &args[1] {
            Value::Int(n) if *n >= 0 && *n <= 0o777 => *n as u32,
            Value::Int(n) => {
                return Err(format!(
                    "fs.chmod: mode 0o{n:o} out of range (only 0..=0o777 allowed; setuid/setgid/sticky bits are refused)"
                ));
            }
            other => {
                return Err(format!(
                    "fs.chmod: mode must be int in 0..=0o777, got {other}"
                ));
            }
        };
        self.fs
            .backend()
            .set_permissions(&path, mode)
            .map_err(|e| format!("fs.chmod {}: {e}", self.fs.display(&path)))?;
        Ok(None)
    }
}

/// `env.temp_dir() -> str`: OS temporary directory path, honoring
/// `HostCapsBuilder::with_env_var` overrides (`TMPDIR` / `TEMP` / `TMP`).
pub struct EnvTempDirCap {
    overrides: HashMap<String, String>,
}
impl HostCap for EnvTempDirCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "env.temp_dir".to_string(),
            argc: Some(0),
            returns: true,
        }
    }
    fn call(&self, _args: Vec<Value>) -> Result<Option<Value>, String> {
        for key in ["TMPDIR", "TEMP", "TMP"] {
            if let Some(val) = self.overrides.get(key)
                && !val.is_empty()
            {
                return Ok(Some(Value::Str(val.clone())));
            }
        }
        Ok(Some(Value::Str(
            std::env::temp_dir().to_string_lossy().into_owned(),
        )))
    }
}

/// `sys.pid() -> int`: current OS process ID (`--process`).
pub struct SysPidCap;
impl HostCap for SysPidCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "sys.pid".to_string(),
            argc: Some(0),
            returns: true,
        }
    }
    fn call(&self, _args: Vec<Value>) -> Result<Option<Value>, String> {
        Ok(Some(Value::Int(i64::from(std::process::id()))))
    }
}

/// `fs.is_dir(path)`: 1 when `path` is a directory *inside* the sandbox, else
/// 0 (also 0 when it does not exist). Read-only metadata, like `fs.exists`, but
/// it answers the one question a pathname walk needs before it descends into a
/// match: does listing this path mean anything? `fs.list` on a file is an
/// error, so a caller that globs `*/*.txt` cannot just try.
pub struct FsIsDirCap {
    fs: FsSandbox,
}

impl FsIsDirCap {
    /// A stand-alone cap confined to `root`, with its own working directory
    /// (the builder shares one sandbox across all file caps instead).
    pub fn new(root: &str) -> Self {
        Self {
            fs: FsSandbox::new(root),
        }
    }
}

impl HostCap for FsIsDirCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.is_dir".to_string(),
            argc: Some(1),
            returns: true,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let path = self.fs.resolve(&args[0])?;
        let is_dir = matches!(
            self.fs.backend().kind(&path),
            Ok(crate::fs_backend::Kind::Dir)
        );
        Ok(Some(Value::Int(if is_dir { 1 } else { 0 })))
    }
}

/// `fs.is_file(path)`: 1 when `path` is a regular file *inside* the sandbox,
/// else 0 (also 0 for a directory or a path that does not exist). The other
/// half of [`FsIsDirCap`] (CRUSH-240): `fs.find` returns files and
/// directories alike, and this is how a script tells them apart.
pub struct FsIsFileCap {
    fs: FsSandbox,
}

impl FsIsFileCap {
    /// A stand-alone cap confined to `root`, with its own working directory
    /// (the builder shares one sandbox across all file caps instead).
    pub fn new(root: &str) -> Self {
        Self {
            fs: FsSandbox::new(root),
        }
    }
}

impl HostCap for FsIsFileCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.is_file".to_string(),
            argc: Some(1),
            returns: true,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let path = self.fs.resolve(&args[0])?;
        let is_file = matches!(
            self.fs.backend().kind(&path),
            Ok(crate::fs_backend::Kind::File)
        );
        Ok(Some(Value::Int(if is_file { 1 } else { 0 })))
    }
}

/// `fs.stat(path)`: what `stat(2)` says about a path inside the sandbox, as a
/// map with three keys (CRUSH-240):
///
/// - `"type"`: `"file"`, `"dir"`, `"symlink"` or `"other"` (a socket, a
///   device, …). Symlinks are followed, as `stat` follows them — a link to a
///   file reports `"file"`; use `fs.find`'s type filter to see the links
///   themselves.
/// - `"size"`: the length in bytes for a regular file, and `0` for anything
///   else: the size a directory reports differs between filesystems, so it is
///   not passed through.
/// - `"modified"`: seconds since the Unix epoch (UTC), the same unit as
///   `time.now`.
///
/// A missing path is an error, as `fs.cat` on it is; `fs.exists` answers 0 for
/// it instead. Read-only metadata, so `fs/read`, not `fs/write`.
pub struct FsStatCap {
    fs: FsSandbox,
}

impl FsStatCap {
    /// A stand-alone cap confined to `root`, with its own working directory
    /// (the builder shares one sandbox across all file caps instead).
    pub fn new(root: &str) -> Self {
        Self {
            fs: FsSandbox::new(root),
        }
    }
}

impl HostCap for FsStatCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.stat".to_string(),
            argc: Some(1),
            returns: true,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let path = self.fs.resolve(&args[0])?;
        let meta = self
            .fs
            .backend()
            .metadata(&path)
            .map_err(|e| format!("fs.stat {}: {e}", self.fs.display(&path)))?;
        let kind = match meta.kind {
            crate::fs_backend::Kind::File => "file",
            crate::fs_backend::Kind::Dir => "dir",
            crate::fs_backend::Kind::Symlink => "symlink",
            crate::fs_backend::Kind::Other => "other",
        };
        let size = if meta.kind == crate::fs_backend::Kind::File {
            meta.size as i64
        } else {
            0
        };
        Ok(Some(Value::new_map([
            ("type".to_string(), Value::Str(kind.to_string())),
            ("size".to_string(), Value::Int(size)),
            (
                "modified".to_string(),
                Value::Int(epoch_seconds(meta.modified)),
            ),
        ])))
    }
}

/// `SystemTime` as seconds since the Unix epoch, rounded towards the past for
/// a time before it.
fn epoch_seconds(time: std::time::SystemTime) -> i64 {
    match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(after) => after.as_secs() as i64,
        Err(before) => -(before.duration().as_secs() as i64),
    }
}

pub struct FsListCap {
    fs: FsSandbox,
}

impl FsListCap {
    /// A stand-alone cap confined to `root`, with its own working directory
    /// (the builder shares one sandbox across all file caps instead).
    pub fn new(root: &str) -> Self {
        Self {
            fs: FsSandbox::new(root),
        }
    }
}

impl HostCap for FsListCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "fs.list".to_string(),
            argc: Some(1),
            returns: true,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let path = self.fs.resolve(&args[0])?;
        crate::fs_tools::list_dir("fs.list", &path, &self.fs).map(Some)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Environment helpers
// ─────────────────────────────────────────────────────────────────────────────

/// `sys.args()`: the program's arguments, as an array of strings.
pub struct SysArgsCap {
    args: Vec<String>,
}

impl HostCap for SysArgsCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "sys.args".to_string(),
            argc: Some(0),
            returns: true,
        }
    }

    fn call(&self, _args: Vec<Value>) -> Result<Option<Value>, String> {
        Ok(Some(Value::new_array(
            self.args.iter().cloned().map(Value::Str).collect(),
        )))
    }
}

/// `io.is_tty(stream?)`: whether `"stdout"` (default), `"stderr"`, or
/// `"stdin"` is attached to an interactive terminal.
pub struct IoIsTtyCap;
impl HostCap for IoIsTtyCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "io.is_tty".to_string(),
            argc: None,
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        use std::io::IsTerminal;
        let which = match args.as_slice() {
            [] => "stdout",
            [Value::Str(s)] => s.as_str(),
            [other] => {
                return Err(format!(
                    "io.is_tty: expected stream name ('stdout'|'stderr'|'stdin'), got {}",
                    other.type_name()
                ));
            }
            _ => {
                return Err(format!(
                    "io.is_tty: expected 0 or 1 argument, got {}",
                    args.len()
                ));
            }
        };
        let is_tty = match which {
            "stdout" => std::io::stdout().is_terminal(),
            "stderr" => std::io::stderr().is_terminal(),
            "stdin" => std::io::stdin().is_terminal(),
            other => {
                return Err(format!(
                    "io.is_tty: unknown stream '{other}' (expected 'stdout', 'stderr', or 'stdin')"
                ));
            }
        };
        Ok(Some(Value::Bool(is_tty)))
    }
}

/// `sys.exit(code)`: stop the program with an exit status (0–255). Ends the
/// run with `VmError::Exit`; output printed before it is kept.
pub struct SysExitCap;

impl HostCap for SysExitCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "sys.exit".to_string(),
            argc: Some(1),
            returns: false,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        match self.call_with_deadline(args, 0) {
            Err(crush_vm::host::HostCapError::Message(m)) => Err(m),
            _ => Err("sys.exit ends the program".to_string()),
        }
    }

    fn call_with_deadline(
        &self,
        args: Vec<Value>,
        _deadline_ms: u64,
    ) -> Result<Option<Value>, crush_vm::host::HostCapError> {
        match &args[0] {
            Value::Int(code) if (0..=255).contains(code) => {
                Err(crush_vm::host::HostCapError::Exit(*code as i32))
            }
            other => Err(crush_vm::host::HostCapError::Message(format!(
                "sys.exit expects an int from 0 to 255, got {}",
                crate::caps::value_as_text(other)
            ))),
        }
    }
}

pub struct EnvGetCap {
    overrides: HashMap<String, String>,
}

impl EnvGetCap {
    pub fn new(overrides: HashMap<String, String>) -> Self {
        Self { overrides }
    }
}

impl HostCap for EnvGetCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "env.get".to_string(),
            argc: Some(1),
            returns: true,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let key = crate::caps::value_as_text(&args[0]);
        if let Some(v) = self.overrides.get(&key) {
            return Ok(Some(Value::Str(v.clone())));
        }
        match std::env::var(&key) {
            Ok(v) => Ok(Some(Value::Str(v))),
            Err(_) => Ok(Some(Value::Null)),
        }
    }
}

/// `env.all()` — every variable the `--env` grant exposes, as a map: the
/// host environment with the builder's injected values on top (CRUSH-153).
/// Variables whose name or value is not valid Unicode are skipped.
pub struct EnvAllCap {
    overrides: HashMap<String, String>,
}

impl HostCap for EnvAllCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "env.all".to_string(),
            argc: Some(0),
            returns: true,
        }
    }

    fn call(&self, _args: Vec<Value>) -> Result<Option<Value>, String> {
        let mut all: HashMap<String, Value> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, Value::Str(v.into_string().ok()?))))
            .collect();
        for (k, v) in &self.overrides {
            all.insert(k.clone(), Value::Str(v.clone()));
        }
        // Environment variables have no inherent order: sort by name so the
        // (insertion-ordered) map iterates the same way on every run.
        let mut all: Vec<(String, Value)> = all.into_iter().collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(Some(Value::new_map(all)))
    }
}

/// `env.home_dir()` — the user's home directory (`HOME`, or `USERPROFILE` on
/// Windows) as the `--env` grant sees it, or null when unset.
pub struct EnvHomeDirCap {
    overrides: HashMap<String, String>,
}

impl HostCap for EnvHomeDirCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "env.home_dir".to_string(),
            argc: Some(0),
            returns: true,
        }
    }

    fn call(&self, _args: Vec<Value>) -> Result<Option<Value>, String> {
        let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
        let home = self
            .overrides
            .get(key)
            .cloned()
            .or_else(|| std::env::var(key).ok());
        Ok(Some(home.map_or(Value::Null, Value::Str)))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Time helpers
// ─────────────────────────────────────────────────────────────────────────────

pub struct TimeNowCap;

impl HostCap for TimeNowCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "time.now".to_string(),
            argc: Some(0),
            returns: true,
        }
    }

    fn call(&self, _args: Vec<Value>) -> Result<Option<Value>, String> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?;
        Ok(Some(Value::Int(now.as_secs() as i64)))
    }
}

// The rest of the clock family, ported from exosphere's stdlib `time_cap.rs`
// (W10 / CRUSH-122). nanovm's `time.now` returned milliseconds; this crate's
// `time.now` (above) has always returned seconds, so the millisecond clock is
// `time.now_ms` and `time.elapsed` / `time.sleep` work in milliseconds, as in
// nanovm. The pure half (`time.format` / `time.parse`) is in the stdlib.

fn now_ms() -> Result<i64, String> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?;
    i64::try_from(now.as_millis()).map_err(|e| e.to_string())
}

macro_rules! time_cap {
    ($name:ident, $full:expr, $argc:expr, $body:expr) => {
        pub struct $name;
        impl HostCap for $name {
            fn spec(&self) -> HostCapSpec {
                HostCapSpec {
                    name: $full.to_string(),
                    argc: Some($argc),
                    returns: true,
                }
            }
            fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
                #[allow(clippy::redundant_closure_call)]
                ($body)(&args)
            }
        }
    };
}

time_cap!(TimeNowMsCap, "time.now_ms", 0, |_args: &[Value]| {
    Ok(Some(Value::Int(now_ms()?)))
});

time_cap!(TimeNowIsoCap, "time.now_iso", 0, |_args: &[Value]| {
    Ok(Some(Value::Str(kaal::compat::Utc::now().to_rfc3339())))
});

// Milliseconds since `start_ms` (a `time.now_ms` value).
time_cap!(TimeElapsedCap, "time.elapsed", 1, |args: &[Value]| {
    match &args[0] {
        Value::Int(start) => Ok(Some(Value::Int(now_ms()? - start))),
        other => Err(format!(
            "time.elapsed: expected int milliseconds, got {other}"
        )),
    }
});

/// `time.sleep(ms)` — blocks the calling thread (nanovm's `time.sleep` and
/// `async.sleep` were this same synchronous sleep under two names). A sleep
/// longer than the VM's wall-time quota stops at the quota and reports
/// `CapTimeout` rather than hanging the program.
/// `time.sleep(ms)` — block for `ms` milliseconds (`--time`).
pub struct TimeSleepCap;

/// `async.sleep(ms)` — the exosphere / nanovm name for the same blocking
/// sleep (`--time`, CRUSH-152). It does not yield to the scheduler; both
/// names run [`sleep_ms`].
pub struct AsyncSleepCap;

/// The one sleep implementation behind `time.sleep` and `async.sleep`: block
/// for the requested milliseconds, or — when the VM's wall-clock deadline is
/// shorter — sleep until the deadline and report a timeout.
fn sleep_ms(
    cap: &str,
    args: &[Value],
    deadline_ms: Option<u64>,
) -> Result<Option<Value>, crush_vm::host::HostCapError> {
    let ms = match args.first() {
        Some(Value::Int(ms)) if *ms >= 0 => *ms as u64,
        other => {
            return Err(format!(
                "{cap}: expected non-negative int milliseconds, got {}",
                other.map_or("nothing".to_string(), |v| v.to_string())
            )
            .into());
        }
    };
    if let Some(deadline) = deadline_ms
        && ms > deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(deadline));
        return Err(crush_vm::host::HostCapError::Timeout);
    }
    std::thread::sleep(std::time::Duration::from_millis(ms));
    Ok(Some(Value::Null))
}

struct PendingSleepOp {
    wake_at: std::time::Instant,
    timed_out_by_wall: bool,
}

impl crush_vm::PendingCapOp for PendingSleepOp {
    fn poll(&mut self) -> crush_vm::PendingPoll {
        if std::time::Instant::now() >= self.wake_at {
            if self.timed_out_by_wall {
                crush_vm::PendingPoll::Ready(Err(crush_vm::host::HostCapError::Timeout))
            } else {
                crush_vm::PendingPoll::Ready(Ok(Some(Value::Null)))
            }
        } else {
            crush_vm::PendingPoll::Pending {
                wake_at: Some(self.wake_at),
            }
        }
    }
}

fn start_sleep_async(cap: &str, args: &[Value], deadline_ms: u64) -> crush_vm::HostCapPoll {
    let ms = match args.first() {
        Some(Value::Int(ms)) if *ms >= 0 => *ms as u64,
        other => {
            return crush_vm::HostCapPoll::Ready(Err(format!(
                "{cap}: expected non-negative int milliseconds, got {}",
                other.map_or("nothing".to_string(), |v| v.to_string())
            )
            .into()));
        }
    };
    if ms == 0 {
        return crush_vm::HostCapPoll::Ready(Ok(Some(Value::Null)));
    }
    let timed_out_by_wall = ms > deadline_ms;
    let wait_ms = if timed_out_by_wall { deadline_ms } else { ms };
    let wake_at = std::time::Instant::now() + std::time::Duration::from_millis(wait_ms);
    crush_vm::HostCapPoll::Pending {
        op: Box::new(PendingSleepOp {
            wake_at,
            timed_out_by_wall,
        }),
        wake_at: Some(wake_at),
    }
}

macro_rules! sleep_cap {
    ($ty:ident, $name:expr) => {
        impl HostCap for $ty {
            fn spec(&self) -> HostCapSpec {
                HostCapSpec {
                    name: $name.to_string(),
                    argc: Some(1),
                    returns: true,
                }
            }

            fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
                // No deadline, so the only error is a bad argument.
                sleep_ms($name, &args, None).map_err(|e| match e {
                    crush_vm::host::HostCapError::Message(m)
                    | crush_vm::host::HostCapError::TimedOut { message: m, .. } => m,
                    crush_vm::host::HostCapError::Timeout => format!("{}: timed out", $name),
                    crush_vm::host::HostCapError::Exit(code) => format!("{}: exit {code}", $name),
                })
            }

            fn call_with_deadline(
                &self,
                args: Vec<Value>,
                deadline_ms: u64,
            ) -> Result<Option<Value>, crush_vm::host::HostCapError> {
                sleep_ms($name, &args, Some(deadline_ms))
            }

            fn start_async(&self, args: Vec<Value>, deadline_ms: u64) -> crush_vm::HostCapPoll {
                start_sleep_async($name, &args, deadline_ms)
            }
        }
    };
}

sleep_cap!(TimeSleepCap, "time.sleep");
sleep_cap!(AsyncSleepCap, "async.sleep");

// ─────────────────────────────────────────────────────────────────────────────
// Process helpers
// ─────────────────────────────────────────────────────────────────────────────

/// Prefix of the error `exec_with_wall_limit` returns on expiry; `ProcessExecCap::call_with_deadline`
/// turns it into `HostCapError::Timeout` so the VM names the limit.
const EXEC_TIMEOUT_MARK: &str = "wall-clock limit expired";

/// Run `spec` under `policy`, killing it if the VM run's remaining wall-clock
/// budget (`crush_vm::wall`, CRUSH-186) runs out. Outside a VM run there is no
/// budget and this blocks until the child exits.
fn exec_with_wall_limit(
    policy: &ExecPolicy,
    spec: &ExecSpec,
    env: &[(String, String)],
) -> Result<std::process::Output, ExecFailure> {
    use std::io::Read;
    let cmd = &spec.program;
    let err = |e: std::io::Error| ExecFailure::Failed(format!("process.exec {cmd}: {e}"));
    let budget = crush_vm::wall::remaining();
    let mut child = policy
        .spawn(spec, env)
        .map_err(|why| ExecFailure::Refused(format!("process.exec {cmd}: {why}")))?
        .map_err(err)?;
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(child.take_stdout());
    let errp = drain(child.take_stderr());
    let deadline = budget.map(|b| std::time::Instant::now() + b);
    let status = loop {
        let Some(deadline) = deadline else {
            break child.wait().map_err(err)?;
        };
        if let Some(status) = child.try_wait().map_err(err)? {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ExecFailure::Failed(format!(
                "{EXEC_TIMEOUT_MARK}: process.exec {cmd} killed"
            )));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    Ok(std::process::Output {
        status,
        stdout: out.join().unwrap_or_default(),
        stderr: errp.join().unwrap_or_default(),
    })
}

/// Why `process.exec` has no child output.
enum ExecFailure {
    /// Nothing may be started: the run fails.
    Refused(String),
    /// This command failed: reported in the result map.
    Failed(String),
}

/// `process.exec` with the default sandbox policy (see
/// [`HostCapsBuilder::os_sandbox`]); a registry built by [`HostCapsBuilder`]
/// carries the embedder's own.
pub struct ProcessExecCap;

impl HostCap for ProcessExecCap {
    fn spec(&self) -> HostCapSpec {
        SandboxedProcessExecCap(ExecPolicy::default()).spec()
    }

    fn call_with_deadline(
        &self,
        args: Vec<Value>,
        deadline_ms: u64,
    ) -> Result<Option<Value>, crush_vm::host::HostCapError> {
        SandboxedProcessExecCap(ExecPolicy::default()).call_with_deadline(args, deadline_ms)
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        SandboxedProcessExecCap(ExecPolicy::default()).call(args)
    }
}

struct SandboxedProcessExecCap(ExecPolicy);

impl HostCap for SandboxedProcessExecCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "process.exec".to_string(),
            argc: None,
            returns: true,
        }
    }

    fn call_with_deadline(
        &self,
        args: Vec<Value>,
        _deadline_ms: u64,
    ) -> Result<Option<Value>, crush_vm::host::HostCapError> {
        self.call(args).map_err(|m| {
            if m.contains(EXEC_TIMEOUT_MARK) {
                crush_vm::host::HostCapError::Timeout
            } else {
                crush_vm::host::HostCapError::Message(m)
            }
        })
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        if args.len() < 2 || args.len() > 3 {
            return Err(format!(
                "process.exec: expected 2 or 3 arguments (cmd, args, opts?), got {}",
                args.len()
            ));
        }
        let cmd = crate::caps::value_as_text(&args[0]);
        let exec_args: Vec<String> = match &args[1] {
            Value::Array(a) => a.borrow().iter().map(crate::caps::value_as_text).collect(),
            v => vec![crate::caps::value_as_text(v)],
        };
        let mut cwd: Option<String> = None;
        let mut env: Vec<(String, String)> = Vec::new();
        if let Some(opt) = args.get(2)
            && !matches!(opt, Value::Null)
        {
            let Value::Map(m) = opt else {
                return Err(format!(
                    "process.exec: opts must be a map or null, got {}",
                    opt.type_name()
                ));
            };
            for (k, v) in m.borrow().iter() {
                match (k.as_str(), v) {
                    ("cwd", Value::Str(s)) => cwd = Some(s.clone()),
                    ("cwd", Value::Null) => {}
                    ("cwd", other) => {
                        return Err(format!(
                            "process.exec: opts.cwd must be string, got {}",
                            other.type_name()
                        ));
                    }
                    ("env", Value::Map(em)) => {
                        for (ek, ev) in em.borrow().iter() {
                            env.push((ek.clone(), crate::caps::value_as_text(ev)));
                        }
                    }
                    ("env", Value::Null) => {}
                    ("env", other) => {
                        return Err(format!(
                            "process.exec: opts.env must be a map, got {}",
                            other.type_name()
                        ));
                    }
                    (unknown, _) => {
                        return Err(format!(
                            "process.exec: unknown opts key '{unknown}' (known: cwd, env)"
                        ));
                    }
                }
            }
        }

        let spec = ExecSpec {
            program: cmd,
            args: exec_args,
            cwd: cwd.map(Into::into),
        };
        let (exit_code, stdout, stderr) = match exec_with_wall_limit(&self.0, &spec, &env) {
            Ok(output) => (
                i64::from(output.status.code().unwrap_or(-1)),
                String::from_utf8_lossy(&output.stdout).into_owned(),
                String::from_utf8_lossy(&output.stderr).into_owned(),
            ),
            Err(ExecFailure::Refused(e)) => return Err(e),
            Err(ExecFailure::Failed(e)) if e.contains(EXEC_TIMEOUT_MARK) => return Err(e),
            Err(ExecFailure::Failed(e)) => (-1, String::new(), e),
        };

        // Key order (exit_code, stdout, stderr) is insertion-ordered, so the
        // printed form is deterministic.
        Ok(Some(Value::new_map(vec![
            ("exit_code".to_string(), Value::Int(exit_code)),
            ("stdout".to_string(), Value::Str(stdout)),
            ("stderr".to_string(), Value::Str(stderr)),
        ])))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Crypto helpers
// ─────────────────────────────────────────────────────────────────────────────

pub struct CryptoSha256Cap;

fn crypto_bytes(val: &Value) -> Vec<u8> {
    match val {
        Value::Bytes(b) => b.clone(),
        other => crate::caps::value_as_text(other).into_bytes(),
    }
}

/// `crypto.sha512(data) -> hex str`: SHA-512 digest of `Str` or `Bytes`.
pub struct CryptoSha512Cap;
impl HostCap for CryptoSha512Cap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "crypto.sha512".to_string(),
            argc: Some(1),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        use sha2::{Digest, Sha512};
        let mut h = Sha512::new();
        h.update(crypto_bytes(&args[0]));
        let digest = h.finalize();
        Ok(Some(Value::Str(
            digest.iter().map(|b| format!("{b:02x}")).collect(),
        )))
    }
}

/// `crypto.hmac_sha256(key, data) -> hex str`: RFC 2104 HMAC-SHA256.
pub struct CryptoHmacSha256Cap;
impl HostCap for CryptoHmacSha256Cap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "crypto.hmac_sha256".to_string(),
            argc: Some(2),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        use sha2::{Digest, Sha256};
        const BLOCK: usize = 64;
        let raw_key = crypto_bytes(&args[0]);
        let msg = crypto_bytes(&args[1]);
        let mut key_block = [0u8; BLOCK];
        if raw_key.len() > BLOCK {
            let hashed = Sha256::digest(&raw_key);
            key_block[..32].copy_from_slice(&hashed);
        } else {
            key_block[..raw_key.len()].copy_from_slice(&raw_key);
        }
        let mut ipad = [0x36u8; BLOCK];
        let mut opad = [0x5cu8; BLOCK];
        for i in 0..BLOCK {
            ipad[i] ^= key_block[i];
            opad[i] ^= key_block[i];
        }
        let mut inner = Sha256::new();
        inner.update(ipad);
        inner.update(&msg);
        let inner_hash = inner.finalize();

        let mut outer = Sha256::new();
        outer.update(opad);
        outer.update(inner_hash);
        let mac = outer.finalize();
        Ok(Some(Value::Str(
            mac.iter().map(|b| format!("{b:02x}")).collect(),
        )))
    }
}

/// `crypto.constant_time_eq(a, b) -> bool`: constant-time byte equality.
pub struct CryptoConstantTimeEqCap;
impl HostCap for CryptoConstantTimeEqCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "crypto.constant_time_eq".to_string(),
            argc: Some(2),
            returns: true,
        }
    }
    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let a = crypto_bytes(&args[0]);
        let b = crypto_bytes(&args[1]);
        if a.len() != b.len() {
            return Ok(Some(Value::Bool(false)));
        }
        let mut diff = 0u8;
        for (x, y) in a.iter().zip(b.iter()) {
            diff |= x ^ y;
        }
        Ok(Some(Value::Bool(diff == 0)))
    }
}

impl HostCap for CryptoSha256Cap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "crypto.sha256".to_string(),
            argc: Some(1),
            returns: true,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        use sha2::{Digest, Sha256};
        let data = crate::caps::value_as_text(&args[0]);
        let hash = Sha256::digest(data.as_bytes());
        let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
        Ok(Some(Value::Str(hex)))
    }
}

pub struct CryptoRandomCap;

impl HostCap for CryptoRandomCap {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: "crypto.random".to_string(),
            argc: Some(1),
            returns: true,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        let n = match &args[0] {
            Value::Int(i) => *i,
            v => crate::caps::value_as_text(v)
                .parse::<i64>()
                .map_err(|e| format!("crypto.random: invalid count: {e}"))?,
        };
        if n < 0 {
            return Err("crypto.random: count must be non-negative".to_string());
        }
        if n > 4096 {
            return Err("crypto.random: count exceeds 4096 byte limit".to_string());
        }
        let mut buf = vec![0u8; n as usize];
        use rand::Rng;
        rand::thread_rng().fill(&mut buf[..]);
        Ok(Some(Value::Str(base64::Engine::encode(
            &base64::engine::GeneralPurpose::new(
                &base64::alphabet::STANDARD,
                base64::engine::GeneralPurposeConfig::default(),
            ),
            &buf,
        ))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_registers_caps() {
        let caps = HostCapsBuilder::new()
            .fs(true)
            .env(true)
            .time(true)
            .process(true)
            .crypto(true)
            .build();

        assert!(caps.get("fs.read").is_some());
        assert!(caps.get("fs.is_dir").is_some());
        assert!(caps.get("fs.is_file").is_some());
        assert!(caps.get("fs.stat").is_some());
        assert!(caps.get("fs.append").is_some());
        assert!(caps.get("env.get").is_some());
        assert!(caps.get("time.now").is_some());
        assert!(caps.get("time.now_ms").is_some());
        assert!(caps.get("time.sleep").is_some());
        assert!(caps.get("text.wc").is_some());
        assert!(caps.get("process.exec").is_some());
        assert!(caps.get("crypto.sha256").is_some());
        assert!(caps.get("crypto.random").is_some());
        assert!(caps.get("missing").is_none());
    }

    #[test]
    fn sandbox_rejects_parent_escapes_for_paths_that_do_not_exist_yet() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let root_str = root.to_str().unwrap();
        let write = FsWriteCap::new(root_str);
        let text = |s: &str| Value::Str(s.to_string());

        for escape in ["../escaped.txt", "a/../../escaped.txt", "./../escaped.txt"] {
            let err = write.call(vec![text(escape), text("x")]).unwrap_err();
            assert!(err.contains("escapes sandbox"), "{escape}: {err}");
        }
        assert!(!dir.path().join("escaped.txt").exists());

        // new files inside the root still work, including via `..` that stays inside
        write.call(vec![text("new.txt"), text("ok")]).unwrap();
        std::fs::create_dir(root.join("sub")).unwrap();
        write
            .call(vec![text("sub/../new2.txt"), text("ok")])
            .unwrap();
        assert!(root.join("new.txt").exists() && root.join("new2.txt").exists());
    }

    // #302: bytes and buffers land raw; they used to be written as their
    // display text (`<2 bytes>`, `Vector[202, 254, 0, 0]`).
    #[test]
    fn fs_write_writes_bytes_and_buffers_raw() {
        let dir = tempfile::tempdir().unwrap();
        let write = FsWriteCap::new(dir.path().to_str().unwrap());
        let path = |s: &str| Value::Str(s.to_string());

        write
            .call(vec![
                path("b.bin"),
                Value::Bytes(vec![0x41, 0x00, 0xC8, 0xFF]),
            ])
            .unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("b.bin")).unwrap(),
            [0x41, 0x00, 0xC8, 0xFF]
        );

        let cells = [0xCA, 0xFE, 0, 0].map(Value::Int).to_vec();
        let buf = Value::Vector(std::rc::Rc::new(std::cell::RefCell::new(cells)));
        write.call(vec![path("v.bin"), buf]).unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("v.bin")).unwrap(),
            [0xCA, 0xFE, 0, 0]
        );

        // strings and other data values keep their text form
        write.call(vec![path("s.txt"), path("é")]).unwrap();
        assert_eq!(
            std::fs::read(dir.path().join("s.txt")).unwrap(),
            "é".as_bytes()
        );
        write.call(vec![path("n.txt"), Value::Int(42)]).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("n.txt")).unwrap(),
            "42"
        );
    }

    #[test]
    fn fs_write_refuses_what_has_no_file_form() {
        let dir = tempfile::tempdir().unwrap();
        let write = FsWriteCap::new(dir.path().to_str().unwrap());
        let path = |s: &str| Value::Str(s.to_string());

        let bad = Value::Vector(std::rc::Rc::new(std::cell::RefCell::new(vec![Value::Int(
            300,
        )])));
        let err = write.call(vec![path("bad.bin"), bad]).unwrap_err();
        assert!(
            err.contains("fs.write") && err.contains("not a byte"),
            "{err}"
        );

        let err = write
            .call(vec![path("h.txt"), Value::Handle(3)])
            .unwrap_err();
        assert!(err.contains("has no file form"), "{err}");
        assert!(!dir.path().join("bad.bin").exists() && !dir.path().join("h.txt").exists());
    }

    /// CRUSH-240: `fs.append` creates and extends, with the same payload rules
    /// as `fs.write`, and is confined to the sandbox like every other fs cap.
    #[test]
    fn fs_append_extends_and_stays_in_the_sandbox() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("out")).unwrap();
        let append = FsAppendCap::new(root.to_str().unwrap());
        let path = |s: &str| Value::Str(s.to_string());

        append.call(vec![path("log.txt"), path("one\n")]).unwrap();
        append.call(vec![path("log.txt"), path("two\n")]).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("log.txt")).unwrap(),
            "one\ntwo\n"
        );

        // Bytes and other data values land the way `fs.write` puts them.
        append
            .call(vec![path("log.txt"), Value::Bytes(vec![b'!'])])
            .unwrap();
        append.call(vec![path("log.txt"), Value::Int(3)]).unwrap();
        assert_eq!(
            std::fs::read_to_string(root.join("log.txt")).unwrap(),
            "one\ntwo\n!3"
        );

        // Placeholders are refused, naming this cap.
        let err = append
            .call(vec![path("h.txt"), Value::Handle(3)])
            .unwrap_err();
        assert!(
            err.contains("fs.append") && err.contains("has no file form"),
            "{err}"
        );
        assert!(!root.join("h.txt").exists());

        // `..` and a symlink out of the root are both refused.
        for escape in ["../out.txt", "out/new.txt"] {
            let err = append.call(vec![path(escape), path("x")]).unwrap_err();
            assert!(err.contains("escapes sandbox"), "{escape}: {err}");
        }
        let mut outside: Vec<_> = std::fs::read_dir(&outside)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        outside.sort();
        assert!(
            outside.is_empty(),
            "something was created outside: {outside:?}"
        );
        let missing = append
            .call(vec![path("nodir/log.txt"), path("x")])
            .unwrap_err();
        assert!(missing.starts_with("fs.append nodir/log.txt:"), "{missing}");
    }

    #[test]
    fn sandbox_follows_symlinks_for_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let outside = dir.path().join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();

        let write = FsWriteCap::new(root.to_str().unwrap());
        let err = write
            .call(vec![
                Value::Str("link/new.txt".into()),
                Value::Str("x".into()),
            ])
            .unwrap_err();
        assert!(err.contains("escapes sandbox"), "{err}");
        assert!(!outside.join("new.txt").exists());
    }

    #[test]
    fn open_for_write_never_follows_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        std::fs::write(&target, "keep").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(open_for_write(&link, true).is_err());
        let dangling = dir.path().join("dangling");
        std::os::unix::fs::symlink(dir.path().join("new.txt"), &dangling).unwrap();
        assert!(open_for_write(&dangling, true).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        assert!(!dir.path().join("new.txt").exists());

        open_for_write(&target, true).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "");
    }

    #[test]
    fn time_sleep_respects_the_wall_time_deadline() {
        use crush_vm::host::HostCapError;
        let cap = TimeSleepCap;
        assert!(matches!(
            cap.call_with_deadline(vec![Value::Int(1)], 1_000),
            Ok(Some(Value::Null))
        ));
        assert!(matches!(
            cap.call_with_deadline(vec![Value::Int(60_000)], 5),
            Err(HostCapError::Timeout)
        ));
        assert!(cap.call(vec![Value::Int(-1)]).is_err());
    }

    #[test]
    fn env_all_and_home_dir_follow_the_env_grant() {
        let caps = HostCapsBuilder::new()
            .env(true)
            .with_env_var("CRUSH_153_INJECTED", "yes")
            .with_env_var("HOME", "/sandbox/home")
            .build();
        let Some(Value::Map(all)) = caps.get("env.all").unwrap().call(vec![]).unwrap() else {
            panic!("env.all must return a map");
        };
        let all = all.borrow();
        assert_eq!(all["CRUSH_153_INJECTED"], Value::Str("yes".into()));
        assert_eq!(all["HOME"], Value::Str("/sandbox/home".into()));
        if let Ok(path) = std::env::var("PATH") {
            assert_eq!(all["PATH"], Value::Str(path));
        }
        assert_eq!(
            caps.get("env.home_dir").unwrap().call(vec![]).unwrap(),
            Some(Value::Str("/sandbox/home".into()))
        );

        let builder = HostCapsBuilder::new().time(true);
        #[cfg(feature = "stdlib")]
        let builder = builder.stdlib(true);
        let ungranted = builder.build();
        for cap in ["env.get", "env.all", "env.home_dir"] {
            assert!(ungranted.get(cap).is_none(), "{cap} without --env");
        }
    }

    // Source → VM for one env cap.
    #[test]
    fn env_home_dir_through_the_source_pipeline() {
        let prog = crate::compile::compile_crush_source("io.print(env.home_dir())\n").unwrap();
        let caps = HostCapsBuilder::new()
            .env(true)
            .with_env_var("HOME", "/sandbox/home")
            .build();
        let quotas = crush_vm::Quotas::default();
        let result = crush_vm::run_with_caps(&prog, &quotas, Some(&caps)).unwrap();
        assert_eq!(result.output, "/sandbox/home\n");
        let refused = crush_vm::run_with_caps(&prog, &quotas, None).unwrap_err();
        assert!(refused.to_string().contains("env.home_dir"), "{refused}");
    }

    #[test]
    fn async_sleep_is_time_sleep_under_another_name() {
        use crush_vm::host::HostCapError;
        let cap = AsyncSleepCap;
        assert_eq!(cap.spec().name, "async.sleep");
        assert_eq!(cap.spec().argc, TimeSleepCap.spec().argc);
        assert!(matches!(
            cap.call_with_deadline(vec![Value::Int(1)], 1_000),
            Ok(Some(Value::Null))
        ));
        assert!(matches!(
            cap.call_with_deadline(vec![Value::Int(60_000)], 5),
            Err(HostCapError::Timeout)
        ));
        let err = cap.call(vec![Value::Int(-1)]).unwrap_err();
        assert!(err.starts_with("async.sleep:"), "{err}");
    }

    #[test]
    fn sleep_caps_need_the_time_grant() {
        let builder = HostCapsBuilder::new().fs(true);
        #[cfg(feature = "stdlib")]
        let builder = builder.stdlib(true);
        let caps = builder.build();
        assert!(caps.get("time.sleep").is_none());
        assert!(caps.get("async.sleep").is_none());
        let caps = HostCapsBuilder::new().time(true).build();
        assert!(caps.get("async.sleep").is_some());
    }

    // CRUSH-152: `await async.sleep(..)` from source, past the VM's
    // wall-clock limit, is a named CapTimeout — and returns at the limit,
    // not after the requested sleep.
    #[test]
    fn async_sleep_past_the_wall_clock_limit_is_a_cap_timeout() {
        let prog =
            crate::compile::compile_crush_source("await async.sleep(60000)\n").expect("compile");
        let caps = HostCapsBuilder::new().time(true).build();
        let quotas = crush_vm::Quotas {
            max_wall_time_ms: 100,
            ..Default::default()
        };
        let start = std::time::Instant::now();
        let err = crush_vm::run_with_caps(&prog, &quotas, Some(&caps)).unwrap_err();
        assert!(
            matches!(err, crush_vm::VmError::CapTimeout { .. }),
            "{err:?}"
        );
        assert!(start.elapsed() < std::time::Duration::from_secs(5));

        let ok = crate::compile::compile_crush_source("await async.sleep(1)\nio.print(\"woke\")\n")
            .expect("compile");
        let result = crush_vm::run_with_caps(&ok, &quotas, Some(&caps)).unwrap();
        assert_eq!(result.output, "woke\n");
    }

    // Track A: two green tasks sleeping via `async.sleep` overlap concurrently
    // instead of blocking the single OS thread serially.
    #[test]
    fn async_sleep_overlaps_across_spawned_tasks() {
        let src = r#"
fn snooze(tag) {
    await async.sleep(80)
    return tag
}
let a = spawn snooze("a")
let b = spawn snooze("b")
io.print(await a)
io.print(await b)
"#;
        let prog = crate::compile::compile_crush_source(src).expect("compile");
        let caps = HostCapsBuilder::new().time(true).build();
        let quotas = crush_vm::Quotas {
            max_wall_time_ms: 5_000,
            ..Default::default()
        };
        let start = std::time::Instant::now();
        let result = crush_vm::run_with_caps(&prog, &quotas, Some(&caps)).expect("run");
        let elapsed = start.elapsed();
        assert_eq!(result.output, "a\nb\n");
        assert!(
            elapsed < std::time::Duration::from_millis(150),
            "two 80ms async.sleeps should overlap (<150ms), took {elapsed:?}"
        );
    }

    #[test]
    fn granted_host_essentials_enforce_grants_and_work_when_granted() {
        // Without grants, none of the new host caps are registered.
        let bare = HostCapsBuilder::new().build();
        for cap in [
            "fs.read_bytes",
            "fs.open",
            "fs.temp_file",
            "fs.symlink",
            "fs.chmod",
            "fs.readlink",
            "env.temp_dir",
            "crypto.sha512",
            "crypto.hmac_sha256",
            "crypto.constant_time_eq",
        ] {
            assert!(bare.get(cap).is_none(), "{cap} must require its grant");
        }

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let caps = HostCapsBuilder::new()
            .fs(true)
            .fs_root(root)
            .env(true)
            .crypto(true)
            .process(true)
            .os_sandbox(crush_vm::os_sandbox::Mode::Off)
            .allow_unsandboxed_exec(true)
            .build();

        // fs.read_bytes + streaming fs.open/write_chunk/seek/read_chunk/close
        let raw = vec![0xFFu8, 0x00, 0xCA, 0xFE];
        caps.get("fs.write")
            .unwrap()
            .call(vec![Value::Str("b.bin".into()), Value::Bytes(raw.clone())])
            .unwrap();
        assert_eq!(
            caps.get("fs.read_bytes")
                .unwrap()
                .call(vec![Value::Str("b.bin".into())])
                .unwrap(),
            Some(Value::Bytes(raw))
        );
        let h = caps
            .get("fs.open")
            .unwrap()
            .call(vec![Value::Str("s.bin".into()), Value::Str("rw".into())])
            .unwrap()
            .unwrap();
        caps.get("fs.write_chunk")
            .unwrap()
            .call(vec![h.clone(), Value::Bytes(b"abcdefgh".to_vec())])
            .unwrap();
        caps.get("fs.seek")
            .unwrap()
            .call(vec![h.clone(), Value::Int(2)])
            .unwrap();
        assert_eq!(
            caps.get("fs.read_chunk")
                .unwrap()
                .call(vec![h.clone(), Value::Int(3)])
                .unwrap(),
            Some(Value::Bytes(b"cde".to_vec()))
        );
        caps.get("fs.close").unwrap().call(vec![h]).unwrap();

        // fs.temp_file, fs.chmod, fs.symlink + fs.readlink
        let Some(Value::Str(tmp_name)) = caps
            .get("fs.temp_file")
            .unwrap()
            .call(vec![Value::Str("t".into())])
            .unwrap()
        else {
            panic!("expected temp file name");
        };
        caps.get("fs.chmod")
            .unwrap()
            .call(vec![Value::Str(tmp_name.clone()), Value::Int(0o644)])
            .unwrap();
        #[cfg(unix)]
        {
            caps.get("fs.symlink")
                .unwrap()
                .call(vec![Value::Str(tmp_name.clone()), Value::Str("lnk".into())])
                .unwrap();
            let Some(Value::Str(target)) = caps
                .get("fs.readlink")
                .unwrap()
                .call(vec![Value::Str("lnk".into())])
                .unwrap()
            else {
                panic!("expected readlink");
            };
            assert!(target.ends_with(&tmp_name));
        }

        // crypto.hmac_sha256 (RFC 4231), sha512, constant_time_eq
        assert_eq!(
            caps.get("crypto.hmac_sha256")
                .unwrap()
                .call(vec![
                    Value::Str("Jefe".into()),
                    Value::Str("what do ya want for nothing?".into()),
                ])
                .unwrap(),
            Some(Value::Str(
                "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843".into()
            ))
        );
        assert_eq!(
            caps.get("crypto.constant_time_eq")
                .unwrap()
                .call(vec![Value::Str("x".into()), Value::Str("x".into())])
                .unwrap(),
            Some(Value::Bool(true))
        );

        // process.exec with { cwd, env }
        let opts = Value::new_map([
            ("cwd".to_string(), Value::Str(root.to_string())),
            (
                "env".to_string(),
                Value::new_map([("NG_VAR".to_string(), Value::Str("ok".into()))]),
            ),
        ]);
        let Value::Map(res) = caps
            .get("process.exec")
            .unwrap()
            .call(vec![
                Value::Str("sh".into()),
                Value::new_array(vec![
                    Value::Str("-c".into()),
                    Value::Str("printf '%s' \"$NG_VAR\"".into()),
                ]),
                opts,
            ])
            .unwrap()
            .unwrap()
        else {
            panic!("expected map");
        };
        assert_eq!(res.borrow().get("stdout"), Some(&Value::Str("ok".into())));
    }

    #[test]
    fn time_elapsed_counts_from_now_ms() {
        let now = TimeNowMsCap.call(vec![]).unwrap().unwrap();
        let Some(Value::Int(elapsed)) = TimeElapsedCap.call(vec![now]).unwrap() else {
            panic!("expected int");
        };
        assert!((0..60_000).contains(&elapsed));
    }

    #[test]
    fn fs_read_host_cap() {
        let tmp = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(tmp.path(), "hello fs").unwrap();
        let dir = tmp.path().parent().unwrap().to_str().unwrap();

        let cap = FsReadCap::new(dir);
        let result = cap.call(vec![Value::Str(
            tmp.path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_string(),
        )]);
        assert_eq!(result.unwrap(), Some(Value::Str("hello fs".to_string())));
    }

    #[test]
    fn fs_blocks_absolute_path() {
        let cap = FsReadCap::new("/tmp");
        let result = cap.call(vec![Value::Str("/etc/passwd".to_string())]);
        assert!(result.is_err());
    }

    #[test]
    fn env_cap_uses_override() {
        let mut map = HashMap::new();
        map.insert("FOO".to_string(), "bar".to_string());
        let cap = EnvGetCap::new(map);
        let result = cap.call(vec![Value::Str("FOO".to_string())]).unwrap();
        assert_eq!(result, Some(Value::Str("bar".to_string())));
    }

    // CRUSH-186: the run has ONE wall-clock budget, enforced across a blocking
    // `process.exec` and a plain loop, on the scheduler and on PortableVm.
    fn run_both_with_wall(
        source: &str,
        ms: u64,
        caps: &crush_vm::HostCaps,
    ) -> [(String, std::time::Duration); 2] {
        let prog = crate::compile::compile_crush_source(source).expect("compile");
        let quotas = crush_vm::Quotas {
            max_wall_time_ms: ms,
            max_steps: usize::MAX,
            ..Default::default()
        };
        let t = std::time::Instant::now();
        let sched = crush_vm::run_with_caps(&prog, &quotas, Some(caps))
            .expect_err("scheduler must time out");
        let sched = (sched.to_string(), t.elapsed());
        let mut vm = crush_vm::PortableVm::new(prog);
        vm.set_quotas(quotas);
        vm.set_host_caps(caps.clone());
        let t = std::time::Instant::now();
        let portable = vm.run().expect_err("PortableVm must time out");
        [sched, (portable.to_string(), t.elapsed())]
    }

    fn unsandboxed_process_caps() -> crush_vm::HostCaps {
        HostCapsBuilder::new()
            .process(true)
            .os_sandbox(crush_vm::os_sandbox::Mode::Off)
            .allow_unsandboxed_exec(true)
            .build()
    }

    #[test]
    fn wall_limit_stops_while_true() {
        let caps = HostCapsBuilder::new().build();
        for (msg, took) in
            run_both_with_wall("fn main() {\n    while true {\n    }\n}\n", 200, &caps)
        {
            assert!(msg.contains("wall-clock quota exceeded (200ms)"), "{msg}");
            assert!(took < std::time::Duration::from_secs(5), "took {took:?}");
        }
    }

    #[test]
    fn wall_limit_kills_blocking_process_exec() {
        let caps = unsandboxed_process_caps();
        let src = "fn main() {\n    process.exec(\"sleep\", [\"2\"])\n}\n";
        for (msg, took) in run_both_with_wall(src, 200, &caps) {
            assert!(
                msg.contains("process.exec")
                    && msg.contains("wall-clock quota")
                    && msg.contains("killed"),
                "{msg}"
            );
            assert!(
                took < std::time::Duration::from_millis(1500),
                "sleep 2 must be killed, took {took:?}"
            );
        }
    }

    #[test]
    fn wall_budget_is_shared_not_per_call() {
        // Two 150ms sleeps against a 200ms budget: each alone fits the limit, together they don't.
        let caps = unsandboxed_process_caps();
        let src = "fn main() {\n    process.exec(\"sleep\", [\"0.15\"])\n    process.exec(\"sleep\", [\"0.15\"])\n}\n";
        for (msg, _) in run_both_with_wall(src, 200, &caps) {
            assert!(msg.contains("wall-clock"), "{msg}");
        }
    }

    // CRUSH-186: `+` is not output; building a >1 MiB string must work, like `str.concat`.
    #[test]
    fn plus_builds_strings_past_the_output_quota() {
        let src = "fn main() {\n    let s = \"x\"\n    let i = 0\n    while i < 21 {\n        s = s + s\n        i = i + 1\n    }\n    io.print(str.len(s))\n}\n";
        let prog = crate::compile::compile_crush_source(src).expect("compile");
        let quotas = crush_vm::Quotas::default();
        let sched = crush_vm::run_with_caps(&prog, &quotas, None).expect("scheduler");
        let mut vm = crush_vm::PortableVm::new(prog);
        let portable = vm.run().expect("PortableVm");
        assert_eq!(sched.output.trim(), "2097152");
        assert_eq!(portable.output.trim(), "2097152");
    }

    /// The result shape, not containment: no dependence on the host's sandbox.
    fn unconfined_exec() -> SandboxedProcessExecCap {
        SandboxedProcessExecCap(ExecPolicy {
            mode: crush_vm::os_sandbox::Mode::Off,
            allow_unsandboxed: true,
            ..Default::default()
        })
    }

    #[test]
    fn process_exec_returns_result_map() {
        let cap = unconfined_exec();
        let result = cap
            .call(vec![
                Value::Str("echo".to_string()),
                Value::new_array(vec![Value::Str("hello".to_string())]),
            ])
            .unwrap();
        let Some(Value::Map(m)) = result else {
            panic!("process.exec must return a map, got {result:?}");
        };
        let map = m.borrow();
        // Field order is pinned so the printed form is deterministic.
        let keys: Vec<&String> = map.keys().collect();
        assert_eq!(keys, ["exit_code", "stdout", "stderr"]);
        assert_eq!(map.get("exit_code"), Some(&Value::Int(0)));
        let stdout = match map.get("stdout") {
            Some(Value::Str(s)) => s.clone(),
            other => panic!("stdout must be a string, got {other:?}"),
        };
        assert!(stdout.starts_with("hello"), "stdout: {stdout:?}");
        assert_eq!(map.get("stderr"), Some(&Value::Str(String::new())));
    }

    #[test]
    fn process_exec_missing_command_is_a_result_not_an_error() {
        let cap = unconfined_exec();
        let result = cap
            .call(vec![
                Value::Str("definitely-not-a-command-crush-242".to_string()),
                Value::new_array(vec![]),
            ])
            .unwrap();
        let Some(Value::Map(m)) = result else {
            panic!("process.exec must return a map, got {result:?}");
        };
        let map = m.borrow();
        // No process ran, so there is no exit status: -1, the same sentinel
        // the signal-killed path uses, with the reason on stderr.
        assert_eq!(map.get("exit_code"), Some(&Value::Int(-1)));
        assert_eq!(map.get("stdout"), Some(&Value::Str(String::new())));
        match map.get("stderr") {
            Some(Value::Str(s)) => {
                assert!(
                    s.contains("definitely-not-a-command-crush-242"),
                    "stderr names the command: {s:?}"
                );
            }
            other => panic!("stderr must be a string, got {other:?}"),
        }
    }

    #[test]
    fn crypto_sha256_matches_known_vector() {
        let cap = CryptoSha256Cap;
        let result = cap.call(vec![Value::Str("hello".to_string())]).unwrap();
        let hex = crate::caps::value_as_text(&result.unwrap());
        assert_eq!(
            hex,
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }

    #[test]
    fn crypto_random_returns_requested_bytes() {
        let cap = CryptoRandomCap;
        let result = cap.call(vec![Value::Int(16)]).unwrap();
        let b64 = crate::caps::value_as_text(&result.unwrap());
        assert_eq!(
            base64::Engine::decode(
                &base64::engine::GeneralPurpose::new(
                    &base64::alphabet::STANDARD,
                    base64::engine::GeneralPurposeConfig::default(),
                ),
                &b64,
            )
            .unwrap()
            .len(),
            16
        );
    }

    #[test]
    fn fs_memory_isolates_open_chmod_and_symlink_from_real_disk() {
        let caps = HostCapsBuilder::new().fs_memory().build();
        // HIGH 1 repro: fs.open("etc/hostname") must NOT read host /etc/hostname.
        let err = caps
            .get("fs.open")
            .unwrap()
            .call(vec![Value::Str("etc/hostname".into())])
            .unwrap_err();
        assert!(
            err.contains("No such file or directory"),
            "expected ENOENT in MemFs, got: {err}"
        );

        // Streaming open/write_chunk/seek/read_chunk/close works in MemFs.
        let h = caps
            .get("fs.open")
            .unwrap()
            .call(vec![Value::Str("memo.bin".into()), Value::Str("rw".into())])
            .unwrap()
            .unwrap();
        caps.get("fs.write_chunk")
            .unwrap()
            .call(vec![h.clone(), Value::Str("hello memfs".into())])
            .unwrap();
        caps.get("fs.seek")
            .unwrap()
            .call(vec![h.clone(), Value::Int(0)])
            .unwrap();
        let data = caps
            .get("fs.read_chunk")
            .unwrap()
            .call(vec![h.clone(), Value::Int(32)])
            .unwrap()
            .unwrap();
        assert_eq!(data, Value::Bytes(b"hello memfs".to_vec()));
        caps.get("fs.close").unwrap().call(vec![h]).unwrap();

        // fs.chmod and fs.symlink must fail on MemFs without touching real disk.
        assert!(
            caps.get("fs.chmod")
                .unwrap()
                .call(vec![Value::Str("memo.bin".into()), Value::Int(0o644)])
                .is_err()
        );
        assert!(
            caps.get("fs.symlink")
                .unwrap()
                .call(vec![
                    Value::Str("memo.bin".into()),
                    Value::Str("link.bin".into())
                ])
                .is_err()
        );
    }

    #[test]
    fn fs_chmod_refuses_special_bits_and_sandbox_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        std::fs::write(dir.path().join("s"), b"hi").unwrap();
        let caps = HostCapsBuilder::new().fs(true).fs_root(root).build();

        // Refuse chmod on sandbox root "."
        let err_root = caps
            .get("fs.chmod")
            .unwrap()
            .call(vec![Value::Str(".".into()), Value::Int(0o777)])
            .unwrap_err();
        assert!(
            err_root.contains("sandbox root"),
            "expected root refusal, got: {err_root}"
        );

        // Refuse setuid / setgid / sticky bits
        let err_suid = caps
            .get("fs.chmod")
            .unwrap()
            .call(vec![Value::Str("s".into()), Value::Int(0o4755)])
            .unwrap_err();
        assert!(
            err_suid.contains("0o777"),
            "expected special-bit refusal, got: {err_suid}"
        );

        // Regular 0o644 succeeds
        caps.get("fs.chmod")
            .unwrap()
            .call(vec![Value::Str("s".into()), Value::Int(0o644)])
            .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn fs_open_and_chmod_refuse_symlinks_and_symlink_stores_relative_target() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        std::fs::write(dir.path().join("target.txt"), b"ok").unwrap();
        let caps = HostCapsBuilder::new().fs(true).fs_root(root).build();

        caps.get("fs.symlink")
            .unwrap()
            .call(vec![
                Value::Str("target.txt".into()),
                Value::Str("link.txt".into()),
            ])
            .unwrap();

        // LOW: readlink must return a relative target, not the host's canonical root path.
        let Some(Value::Str(target)) = caps
            .get("fs.readlink")
            .unwrap()
            .call(vec![Value::Str("link.txt".into())])
            .unwrap()
        else {
            panic!("expected string from fs.readlink");
        };
        assert_eq!(target, "target.txt");

        // MEDIUM 3: fs.open and fs.chmod must refuse opening/chmodding a symlink.
        assert!(
            caps.get("fs.open")
                .unwrap()
                .call(vec![Value::Str("link.txt".into()), Value::Str("r".into())])
                .is_err()
        );
        assert!(
            caps.get("fs.open")
                .unwrap()
                .call(vec![Value::Str("link.txt".into()), Value::Str("w".into())])
                .is_err()
        );
        assert!(
            caps.get("fs.chmod")
                .unwrap()
                .call(vec![Value::Str("link.txt".into()), Value::Int(0o644)])
                .is_err()
        );
    }

    #[test]
    fn fs_open_handle_cap_env_temp_dir_override_and_sys_pid_grant() {
        // Handle table cap (MAX_OPEN_FS_HANDLES)
        let caps = HostCapsBuilder::new().fs_memory().build();
        caps.get("fs.write")
            .unwrap()
            .call(vec![Value::Str("f".into()), Value::Str("x".into())])
            .unwrap();
        let open = caps.get("fs.open").unwrap();
        for _ in 0..crate::fs_handles::MAX_OPEN_FS_HANDLES {
            open.call(vec![Value::Str("f".into())]).unwrap();
        }
        let err = open.call(vec![Value::Str("f".into())]).unwrap_err();
        assert!(
            err.contains("too many open file handles"),
            "expected handle limit error, got: {err}"
        );

        // env.temp_dir honors with_env_var("TMPDIR", ...)
        let env_caps = HostCapsBuilder::new()
            .env(true)
            .with_env_var("TMPDIR", "/sandbox/tmp")
            .build();
        assert_eq!(
            env_caps.get("env.temp_dir").unwrap().call(vec![]).unwrap(),
            Some(Value::Str("/sandbox/tmp".into()))
        );

        // sys.pid is gated behind --process
        let no_proc = HostCapsBuilder::new().build();
        assert!(no_proc.get("sys.pid").is_none());
        let with_proc = HostCapsBuilder::new().process(true).build();
        let pid = with_proc.get("sys.pid").unwrap().call(vec![]).unwrap();
        assert_eq!(pid, Some(Value::Int(i64::from(std::process::id()))));
    }
}
