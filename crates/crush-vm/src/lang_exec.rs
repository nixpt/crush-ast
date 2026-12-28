//! Embedder-supplied runners for `@lang` polyglot blocks (CRUSH-271).
//!
//! Crush owns the polyglot *syntax*, the variable marshaling, and the
//! `polyglot.<lang>` grant check. *Running* a granted block belongs to the
//! embedder: a CLI spawns a local interpreter, a browser may hand the block
//! to a sandboxed worker, an OS may run it in a capsule. An embedder says how
//! by giving its [`HostCaps`](crate::HostCaps) a [`PolyglotExecutor`] with
//! [`HostCaps::set_polyglot_executor`](crate::HostCaps::set_polyglot_executor).
//!
//! Both VM engines consult it: the scheduler VM (`run_with_caps`,
//! `run_scheduled*`) and [`PortableVm`](crate::PortableVm). With none set they
//! use [`SubprocessExecutor`], the built-in local-interpreter runner (and its
//! buckets sandbox under the `sandboxed-polyglot` feature), so behaviour
//! without an executor is unchanged.
//!
//! The grant check is never delegated: a block whose `polyglot.<lang>` grant
//! is missing, undeclared or outside `Quotas::allowed_caps` is refused before
//! any executor is called.
//!
//! ```
//! use std::sync::Arc;
//! use crush_vm::{HostCaps, PolyglotError, PolyglotRequest, polyglot_executor_fn};
//!
//! let mut caps = HostCaps::new();
//! caps.grant_polyglot(&["python"]);
//! caps.set_polyglot_executor(polyglot_executor_fn(|req: &PolyglotRequest<'_>| {
//!     if req.lang != "python" {
//!         return Err(PolyglotError::Failed(format!("no runner for {}", req.lang)));
//!     }
//!     // Run `req.code` somewhere with `req.vars` in its environment, inside
//!     // `req.deadline_ms`, and return everything it printed on stdout.
//!     Ok(String::from("hello from the embedder"))
//! }));
//! assert!(caps.polyglot_executor().is_some());
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::scheduler::{ExecLangOutcome, lang_runtime_error, parse_exec_lang_stdout};
use crate::vm::VmError;
use crate::{HostCaps, Quotas};

/// One granted `@lang` block, as the VM hands it to a [`PolyglotExecutor`].
///
/// It carries everything the built-in subprocess path gets. New fields may be
/// added, so embedders read it but never build one.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct PolyglotRequest<'a> {
    /// The block's language tag as written (`python`, `py`, `js`, …). The
    /// VM has already checked it is a known language and that its
    /// `polyglot.<lang>` grant is held.
    pub lang: &'a str,
    /// The block's guest source, with the marshaling prologue/epilogue the
    /// compiler spliced in. Python and JavaScript blocks read their inputs
    /// from the environment and print their outputs on a
    /// [`CRUSH_RESULT_SENTINEL`](crate::scheduler::CRUSH_RESULT_SENTINEL)
    /// line; an executor only has to run the code and return its stdout.
    pub code: &'a str,
    /// Input variables as `(name, value)` environment pairs, already encoded
    /// for the language (JSON for Python and JavaScript, plain text for
    /// bash) — exactly what the built-in path puts in the subprocess env.
    pub vars: &'a [(String, String)],
    /// Names the block declares as outputs (`@python -> a, b { … }`), in
    /// order. The VM reads them from the sentinel line; they are here for
    /// executors that need to know what the block will produce.
    pub outputs: &'a [String],
    /// Pinned dependencies from `@lang[pypi:six, npm:is-number@7] { … }`:
    /// buckets package specs, bare bottle aliases or `pypi:`/`npm:` specs.
    pub deps: &'a [String],
    /// The `polyglot.<lang>` grant the block passed.
    pub gate: &'a str,
    /// Wall-clock budget for the block in milliseconds
    /// (`Quotas::max_wall_time_ms`). The VM cannot preempt an executor, so
    /// an executor that can block must enforce it itself and return
    /// [`PolyglotError::Timeout`].
    pub deadline_ms: u64,
    /// The `.crush` source line of the block, when the compiler recorded it.
    pub crush_line: Option<u32>,
    /// The capabilities the program holds for this run: registered by the
    /// embedder in its [`HostCaps`](crate::HostCaps), declared in the
    /// program's manifest, and inside `Quotas::allowed_caps`. Sorted, no
    /// duplicates. An executor that confines the block can derive what the
    /// block may touch from it with [`polyglot_access`].
    pub grants: &'a [String],
}

/// Why an executor could not produce a block's output.
#[derive(Debug)]
#[non_exhaustive]
pub enum PolyglotError {
    /// The executor itself failed (it couldn't run the block at all). Becomes a
    /// VM error carrying this message: `@<lang> block failed (line N): <message>`.
    /// (A legacy [`LangExecutor`](crate::LangExecutor) failure on `PortableVm`
    /// is treated as the guest's error instead, like [`Guest`](Self::Guest).)
    Failed(String),
    /// The guest code itself failed (an exception, a non-zero exit); the
    /// string is what it wrote to stderr. Becomes
    /// [`VmError::LangRuntimeError`], like a failing subprocess.
    Guest(String),
    /// The block ran past [`PolyglotRequest::deadline_ms`]. Becomes
    /// [`VmError::CapTimeout`] on the block's `polyglot.<lang>` gate.
    Timeout,
    /// A VM error to surface unchanged.
    Vm(VmError),
}

impl From<String> for PolyglotError {
    fn from(message: String) -> Self {
        PolyglotError::Failed(message)
    }
}

impl From<VmError> for PolyglotError {
    fn from(err: VmError) -> Self {
        PolyglotError::Vm(err)
    }
}

impl PolyglotError {
    /// The VM error this executor error surfaces as for `request`.
    pub fn into_vm_error(self, request: &PolyglotRequest<'_>) -> VmError {
        let lang = request.lang;
        match self {
            PolyglotError::Failed(message) => {
                let at = request
                    .crush_line
                    .map(|l| format!(" (line {l})"))
                    .unwrap_or_default();
                VmError::UnknownCap(format!("@{lang} block failed{at}: {message}"))
            }
            PolyglotError::Guest(stderr) => {
                lang_runtime_error(lang, stderr.as_bytes(), request.crush_line)
            }
            PolyglotError::Timeout => VmError::CapTimeout {
                cap: request.gate.to_string(),
                limit_ms: crate::wall::limit_ms().unwrap_or(request.deadline_ms),
            },
            PolyglotError::Vm(err) => err,
        }
    }
}

/// Runs granted `@lang` blocks for an embedder.
///
/// `execute` returns the block's whole stdout, including the result-sentinel
/// line its marshaling epilogue prints; the VM splits that into the block's
/// visible output and its declared output values, the same way for every
/// executor. Shared across green tasks, so it is `Send + Sync` and takes
/// `&self`; keep any state behind a lock.
pub trait PolyglotExecutor: Send + Sync {
    /// Run one block.
    fn execute(&self, request: &PolyglotRequest<'_>) -> Result<String, PolyglotError>;
}

impl<F> PolyglotExecutor for F
where
    F: Fn(&PolyglotRequest<'_>) -> Result<String, PolyglotError> + Send + Sync,
{
    fn execute(&self, request: &PolyglotRequest<'_>) -> Result<String, PolyglotError> {
        self(request)
    }
}

/// Wrap a closure as a shareable [`PolyglotExecutor`]. (A bare closure
/// already implements the trait; this pins down its signature so the
/// argument type can be inferred, and boxes it into an `Arc`.)
pub fn polyglot_executor_fn<F>(f: F) -> Arc<dyn PolyglotExecutor>
where
    F: Fn(&PolyglotRequest<'_>) -> Result<String, PolyglotError> + Send + Sync + 'static,
{
    Arc::new(f)
}

/// The built-in executor, used when the embedder sets none: runs the block
/// in the local interpreter (`python3 -c`, `node -e`, `bash -c`) with the
/// input variables in its environment, killed at the deadline. With the
/// `sandboxed-polyglot` feature it is provisioned through buckets and run in
/// a bwrap sandbox, `deps` included.
#[derive(Debug, Default, Clone, Copy)]
pub struct SubprocessExecutor;

impl PolyglotExecutor for SubprocessExecutor {
    fn execute(&self, request: &PolyglotRequest<'_>) -> Result<String, PolyglotError> {
        crate::scheduler::run_exec_lang_stdout(
            request.lang,
            request.code,
            request.deps,
            request.vars,
            request.crush_line,
            request.gate,
            request.deadline_ms,
        )
        .map_err(PolyglotError::Vm)
    }
}

/// Run a granted block through `executor`, or [`SubprocessExecutor`] when
/// there is none, and parse its stdout. The grant check has already passed.
pub(crate) fn run_block(
    executor: Option<&dyn PolyglotExecutor>,
    request: &PolyglotRequest<'_>,
) -> Result<ExecLangOutcome, VmError> {
    let executor = executor.unwrap_or(&SubprocessExecutor);
    match executor.execute(request) {
        Ok(stdout) => Ok(parse_exec_lang_stdout(&stdout)),
        Err(err) => Err(err.into_vm_error(request)),
    }
}

/// The capabilities a program holds for a polyglot block: those the embedder
/// registered, the program declared, and `quotas` allows now. Both engines
/// fill [`PolyglotRequest::grants`] with this.
pub(crate) fn effective_grants(
    host_caps: Option<&HostCaps>,
    declared: impl Fn(&str) -> bool,
    quotas: &Quotas,
) -> Vec<String> {
    let mut grants: Vec<String> = host_caps
        .into_iter()
        .flat_map(HostCaps::names)
        .filter(|name| declared(name) && quotas.cap_allowed(name))
        .map(str::to_string)
        .collect();
    grants.sort();
    grants
}

/// What a confined `@lang` block may touch, as derived from its grants by
/// [`polyglot_access`]. It names no sandbox: an executor maps it onto the
/// one it uses. Everything not listed is denied.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PolyglotAccess {
    /// Directories the block may read.
    pub read: Vec<PathBuf>,
    /// Directories the block may write.
    pub write: Vec<PathBuf>,
    /// Whether the block may use the network. All or nothing: there is no
    /// per-host filter here.
    pub net: bool,
    /// Names of host environment variables the block may see.
    pub env_pass: Vec<String>,
}

/// The `fs.*` capabilities that can change the filesystem. `fs.open` is here
/// because the program picks the mode (`"w"` truncates) at run time.
const FS_WRITE: &[&str] = &[
    "fs.append",
    "fs.chmod",
    "fs.cp",
    "fs.mkdir",
    "fs.mv",
    "fs.open",
    "fs.remove",
    "fs.rm",
    "fs.symlink",
    "fs.temp_file",
    "fs.touch",
    "fs.write",
    "fs.write_chunk",
];

/// Derive what a block may touch from [`PolyglotRequest::grants`].
///
/// `fs_root` and `env_allow` are what the embedder is willing to expose; the
/// grants decide whether the block gets it.
///
/// | grant | access |
/// |---|---|
/// | any `fs.*` or `text.*` | read `fs_root` |
/// | a mutating `fs.*` | read and write `fs_root` |
/// | `net` or `net.*` | network |
/// | `env.get` or `env.all` | the `env_allow` variables |
///
/// With no `fs_root`, `fs.*` grants give no path access. Other capabilities,
/// `tcp.*` and `process.exec` included, give a block nothing.
pub fn polyglot_access(
    grants: &[String],
    fs_root: Option<&Path>,
    env_allow: &[String],
) -> PolyglotAccess {
    let writes = grants.iter().any(|g| FS_WRITE.contains(&g.as_str()));
    // `text.sort` / `text.uniq` work on values: they reach no file.
    let reads = writes
        || grants.iter().any(|g| {
            g.starts_with("fs.") || (g.starts_with("text.") && g != "text.sort" && g != "text.uniq")
        });
    let root = |granted: bool| {
        fs_root
            .filter(|_| granted)
            .map(Path::to_path_buf)
            .into_iter()
            .collect()
    };
    let env = grants.iter().any(|g| g == "env.get" || g == "env.all");
    PolyglotAccess {
        read: root(reads),
        write: root(writes),
        net: grants.iter().any(|g| g == "net" || g.starts_with("net.")),
        env_pass: if env { env_allow.to_vec() } else { Vec::new() },
    }
}

/// The names an `exec_lang` spec declares as outputs (`out_0`..), in order.
pub(crate) fn declared_outputs(
    spec: &std::collections::HashMap<String, serde_json::Value>,
) -> Vec<String> {
    let count = spec.get("out_count").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    (0..count)
        .filter_map(|i| {
            spec.get(&format!("out_{i}"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::Value;
    use crate::{HostCap, HostCapSpec, PortableVm};
    use std::sync::Mutex;

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn access(grants: &[&str]) -> PolyglotAccess {
        polyglot_access(
            &strings(grants),
            Some(Path::new("/data")),
            &strings(&["WORK"]),
        )
    }

    fn root() -> Vec<PathBuf> {
        vec![PathBuf::from("/data")]
    }

    #[test]
    fn no_fs_net_or_env_grant_gives_nothing() {
        let got = access(&["polyglot.python", "io.print", "process.exec", "tcp.connect"]);
        assert_eq!(got, PolyglotAccess::default());
    }

    #[test]
    fn reading_fs_and_text_grants_only_read() {
        for grant in ["fs.read", "fs.ls", "fs.read_chunk", "text.grep"] {
            let got = access(&[grant]);
            assert_eq!(got.read, root(), "{grant}");
            assert!(got.write.is_empty(), "{grant}");
        }
    }

    #[test]
    fn value_only_text_grants_give_no_path() {
        let got = access(&["text.sort", "text.uniq"]);
        assert!(got.read.is_empty() && got.write.is_empty());
    }

    #[test]
    fn mutating_fs_grants_read_and_write() {
        for grant in FS_WRITE {
            let got = access(&[grant]);
            assert_eq!(got.read, root(), "{grant}");
            assert_eq!(got.write, root(), "{grant}");
        }
    }

    #[test]
    fn fs_grant_without_a_root_gives_nothing() {
        let got = polyglot_access(&strings(&["fs.write", "fs.read"]), None, &[]);
        assert_eq!(got, PolyglotAccess::default());
    }

    #[test]
    fn net_grants_open_the_network() {
        assert!(access(&["net"]).net);
        assert!(access(&["net.get"]).net);
        assert!(!access(&["network.get"]).net);
    }

    #[test]
    fn env_vars_cross_only_with_a_grant_that_reads_them() {
        for grant in ["env.get", "env.all"] {
            assert_eq!(access(&[grant]).env_pass, strings(&["WORK"]), "{grant}");
        }
        for grant in ["env.os", "env.arch", "env.set", "env.temp_dir"] {
            assert!(access(&[grant]).env_pass.is_empty(), "{grant}");
        }
    }

    /// A registered capability the test never calls.
    struct Named(&'static str);

    impl HostCap for Named {
        fn spec(&self) -> HostCapSpec {
            HostCapSpec {
                name: self.0.into(),
                argc: None,
                returns: false,
            }
        }
        fn call(&self, _: Vec<Value>) -> Result<Option<Value>, String> {
            Ok(None)
        }
    }

    /// Both engines must hand the executor the same grants: registered,
    /// declared and allowed, and nothing that misses one of the three.
    #[test]
    fn both_engines_resolve_the_same_grants() {
        let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
        let sink = seen.clone();
        let mut caps = HostCaps::new();
        caps.grant_polyglot(&["bash"]);
        for name in ["net.get", "fs.read", "fs.write", "env.get"] {
            caps.register(Box::new(Named(name)));
        }
        caps.set_polyglot_executor(polyglot_executor_fn(move |req: &PolyglotRequest<'_>| {
            sink.lock().unwrap().push(req.grants.to_vec());
            Ok(String::new())
        }));

        let spec = serde_json::json!({"lang": "bash", "code": "true", "var_count": 0});
        let src = format!(
            "EXEC_LANG \"{}\"\nHALT",
            spec.to_string().replace('"', "\\\"")
        );
        let declared = ["polyglot.bash", "net.get", "fs.read", "env.get", "time.now"];
        let prog = crate::assembler::assemble(&src, Some(&declared), None).unwrap();
        // `fs.write` is registered but not declared, `time.now` declared but
        // not registered, `env.get` registered and declared but not allowed.
        let quotas = Quotas {
            allowed_caps: Some(strings(&["polyglot.bash", "net.*", "fs.*", "time.now"])),
            ..Quotas::default()
        };

        crate::run_with_caps(&prog, &quotas, Some(&caps)).unwrap();
        let mut vm = PortableVm::new(prog);
        vm.set_quotas(quotas);
        vm.set_host_caps(caps);
        vm.run().unwrap();

        let expected = strings(&["fs.read", "net.get", "polyglot.bash"]);
        assert_eq!(*seen.lock().unwrap(), vec![expected.clone(), expected]);
    }
}
