use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::manifest::{CapsuleType, Manifest, PayloadFormat, ScriptRuntime};
use crush_vm::HostCaps;

/// Result of a capsule execution
#[derive(Debug)]
pub enum ExecutionResult {
    Vm,
    /// The program ended itself with `sys.exit(code)` (CRUSH-349): not a
    /// failure of the runner, the program chose its status. Everything it
    /// printed before the exit has already gone to stdout.
    Exit(i32),
    Process(std::process::Child),
    None,
}

/// Trait for executing capsules
pub trait CapsuleRunner {
    fn run(
        &self,
        manifest: &Manifest,
        payload_path: &Path,
        args: &[String],
    ) -> anyhow::Result<ExecutionResult>;
}

/// Runner for Crush VM capsules (in-process via crush-lang-sdk).
///
/// `host_caps` lets the embedder extend the VM with custom host-provided
/// capabilities (e.g. a recording `register_command` shim) without forking
/// `crush-vm`. `None` preserves the historical behaviour: only the
/// built-in portable capability registry is available. A program's arguments
/// (`sys.args()`) travel in `host_caps` too (`HostCapsBuilder::args`).
///
/// `quotas` bounds the run (#304); the default is the VM's default.
#[derive(Default)]
pub struct CrushRunner {
    pub host_caps: Option<HostCaps>,
    pub quotas: crush_vm::Quotas,
}

/// A native plugin and the exports its host explicitly grants to the package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginGrant {
    pub library: PathBuf,
    pub exports: Vec<String>,
}

impl CapsuleRunner for CrushRunner {
    fn run(
        &self,
        _manifest: &Manifest,
        payload_path: &Path,
        _args: &[String],
    ) -> anyhow::Result<ExecutionResult> {
        self.run_payload_with_plugins(payload_path, &[])
    }
}

impl CrushRunner {
    /// Run an already-compiled program under this runner's capability
    /// registry and print its output. `crush-pkg`'s build-then-run flow
    /// uses this to run the program `PackageBuilder::build` produced
    /// (entry + path deps) instead of recompiling the entry file alone.
    pub fn run_program(&self, program: &crush_vm::Program) -> anyhow::Result<ExecutionResult> {
        self.run_program_with_plugins(program, &[])
    }

    /// Run a compiled package with host-selected native plugins. The library
    /// handles are held through VM execution, and only the listed exports are
    /// registered as host capabilities.
    pub fn run_program_with_plugins(
        &self,
        program: &crush_vm::Program,
        plugins: &[PluginGrant],
    ) -> anyhow::Result<ExecutionResult> {
        self.run_program_with_plugins_before(program, plugins, || {})
    }

    /// Load and validate host-selected plugins before invoking `before_run`
    /// and entering the VM. The CLI uses this to avoid printing a run banner
    /// for an invalid library or export grant.
    pub fn run_program_with_plugins_before<F>(
        &self,
        program: &crush_vm::Program,
        plugins: &[PluginGrant],
        before_run: F,
    ) -> anyhow::Result<ExecutionResult>
    where
        F: FnOnce(),
    {
        let quotas = self.quotas.clone();
        // Drop HostCaps (which contains the plugin function pointers) before
        // dropping the libraries that own those pointers.
        let mut _loaded_plugins = Vec::with_capacity(plugins.len());
        let mut host_caps = self.host_caps.clone();
        for grant in plugins {
            let exports: Vec<&str> = grant.exports.iter().map(String::as_str).collect();
            let library = grant.library.to_string_lossy();
            let loaded = crush_vm::plugin::load_plugin_exports(
                library.as_ref(),
                &exports,
                host_caps.get_or_insert_with(crush_vm::HostCaps::new),
            )
            .map_err(|e| anyhow::anyhow!("load Rust plugin {}: {e}", grant.library.display()))?;
            _loaded_plugins.push(loaded);
        }
        before_run();
        // Stream output as it is printed: output before a `sys.exit` or a
        // runtime error must not be lost with the `Err` (CRUSH-349).
        let mut stdout = std::io::stdout();
        let result = crush_vm::vm::run_with_caps_streaming(
            program,
            &quotas,
            host_caps.as_ref(),
            &mut |part: &str| {
                // Flush per part (#636): Rust's stdout is line-buffered, so
                // an `io.write` frame without a newline would otherwise sit
                // in the buffer until the next newline or exit, and an
                // animation that sleeps between frames would show nothing.
                let _ = stdout.write_all(part.as_bytes());
                let _ = stdout.flush();
            },
        );
        let _ = stdout.flush();
        match result {
            Ok(_) => Ok(ExecutionResult::Vm),
            Err(crush_vm::VmError::Exit(code)) => Ok(ExecutionResult::Exit(code)),
            Err(e) => Err(e.into()),
        }
    }

    /// Compile and run a Crush package payload with optional host-selected
    /// native plugins. Script and native capsules use their own runners.
    pub fn run_payload_with_plugins(
        &self,
        payload_path: &Path,
        plugins: &[PluginGrant],
    ) -> anyhow::Result<ExecutionResult> {
        self.run_payload_with_plugins_before(payload_path, plugins, || {})
    }

    /// Compile a payload, load its host-selected plugins, then invoke the
    /// callback immediately before VM execution.
    pub fn run_payload_with_plugins_before<F>(
        &self,
        payload_path: &Path,
        plugins: &[PluginGrant],
        before_run: F,
    ) -> anyhow::Result<ExecutionResult>
    where
        F: FnOnce(),
    {
        // CASM JSON payloads — `.casm`, Sona's `.sno` (its compiled CASM JSON) and,
        // for one release, `.casm.json` — load through the version-gated loader;
        // `.casmb` is the MessagePack form; `.cvm1` / `.cvm` are CVM1 bytecode (#365).
        use crush_lang_sdk::formats::{self, InputFormat};
        let detected = formats::detect(payload_path)?;
        if let Some(note) = detected.as_ref().and_then(|d| d.note.as_ref()) {
            eprintln!("{note}");
        }
        let format = detected.map(|d| d.format);
        let program = match format {
            Some(f) if f.is_casm() => {
                let casm_program = formats::load_casm(payload_path, f)?;
                crush_lang_sdk::compile::casm_to_vm(&casm_program)?
            }
            Some(InputFormat::Cvms) => {
                crush_lang_sdk::assemble(&std::fs::read_to_string(payload_path)?, None, None)?
            }
            Some(InputFormat::Cvm1) => crush_vm::Program::from_blob(&std::fs::read(payload_path)?)?,
            _ => {
                let source = std::fs::read_to_string(payload_path)?;
                crush_lang_sdk::compile::compile_crush_source(&source)?
            }
        };
        self.run_program_with_plugins_before(&program, plugins, before_run)
    }
}

/// Runner for native binaries
pub struct NativeRunner;

impl CapsuleRunner for NativeRunner {
    fn run(
        &self,
        manifest: &Manifest,
        _payload_path: &Path,
        args: &[String],
    ) -> anyhow::Result<ExecutionResult> {
        let entry_point = &manifest.capsule.entry;
        let mut cmd = Command::new(entry_point);
        cmd.args(args);

        cmd.env("CRUSH_CAPSULE_NAME", &manifest.capsule.name);
        cmd.env("CRUSH_CAPSULE_VERSION", &manifest.capsule.version);

        let child = cmd.spawn()?;
        Ok(ExecutionResult::Process(child))
    }
}

/// Runner for script capsules (JS/TS via Bun, Python, etc.)
pub struct ScriptRunner {
    runtime: ScriptRuntime,
}

impl ScriptRunner {
    pub fn new(runtime: ScriptRuntime) -> Self {
        Self { runtime }
    }

    fn get_runtime_command(&self) -> (&'static str, Vec<&'static str>) {
        match self.runtime {
            ScriptRuntime::Bun => ("bun", vec!["run"]),
            ScriptRuntime::Node => ("node", vec![]),
            ScriptRuntime::Deno => ("deno", vec!["run", "--allow-read", "--allow-write"]),
            ScriptRuntime::Python => ("python3", vec![]),
            ScriptRuntime::Sona => ("sona", vec!["run"]),
        }
    }

    /// The `buckets` alias for this runtime, if buckets knows how to
    /// provision it. `Sona` has no bottle in buckets' index (it's a
    /// crush-specific tool, not something pkgx/buckets distributes), so it
    /// has no buckets-backed path and always falls back to the host PATH.
    fn buckets_spec(&self) -> Option<&'static str> {
        match self.runtime {
            ScriptRuntime::Bun => Some("bun"),
            ScriptRuntime::Node => Some("node"),
            ScriptRuntime::Deno => Some("deno"),
            ScriptRuntime::Python => Some("python"),
            ScriptRuntime::Sona => None,
        }
    }

    /// Resolve this runtime through buckets: a pinned toolchain version,
    /// installed to `~/.buckets/`, run under `bwrap`.
    /// `cwd` is bound read-write (the sandbox's fresh mount namespace needs
    /// it to exist, and scripts commonly read/write files beside themselves).
    /// `runtime_version` is the manifest's `capsule.runtime_version`, if
    /// set — appended as `"{alias}@{version}"` so the resolved toolchain is
    /// actually pinned, not just "latest".
    ///
    /// Returns `Ok(None)` if this runtime has no buckets spec, or if
    /// resolution fails (offline, unknown alias, bottle fetch error, ...) —
    /// callers fall back to a bare host-PATH `Command` in either case, so a
    /// network hiccup degrades a capsule run rather than breaking it.
    ///
    /// Returns an error, and the capsule does not run, if the toolchain
    /// resolved but `bwrap` isn't on PATH.
    fn buckets_command(
        &self,
        runtime_bin: &str,
        args: &[String],
        cwd: &Path,
        runtime_version: Option<&str>,
    ) -> anyhow::Result<Option<Command>> {
        let Some(alias) = self.buckets_spec() else {
            return Ok(None);
        };
        let spec = match runtime_version {
            Some(v) => format!("{alias}@{v}"),
            None => alias.to_string(),
        };
        let config = buckets::Config::default();
        let index = buckets::Index::builtin();
        let resolved = match buckets::resolve(&spec, &config, &index) {
            Ok(r) => r,
            Err(e) => {
                eprintln!(
                    "crush-pkg: buckets resolution for '{spec}' failed ({e}), falling back to host {runtime_bin}"
                );
                return Ok(None);
            }
        };
        require_bwrap(std::env::var_os("PATH").as_deref())?;
        let profile = buckets::sandbox::SandboxProfile {
            project_dir: Some(cwd.to_path_buf()),
            extra_ro_binds: resolved
                .installations
                .iter()
                .map(|i| i.path.clone())
                .collect(),
            allow_network: false,
            // The remaining fields (`extra_rw_binds`, `net_ns`) exist in the
            // buckets checkout but not in crates.io `crush-buckets` 0.1.0,
            // which shares the version number. Defaulting them compiles
            // against both, so a published crush-pkg builds (CRUSH-161).
            ..Default::default()
        };
        Ok(Some(buckets::sandbox::sandboxed_command(
            runtime_bin,
            args,
            cwd,
            &resolved.env,
            &profile,
        )))
    }
}

/// Refuse when `bwrap` is not on `path`. `sandboxed_command` cannot be relied
/// on for it: crates.io `crush-buckets` 0.1.0, which published builds use,
/// runs the program unsandboxed in that case.
fn require_bwrap(path: Option<&OsStr>) -> anyhow::Result<()> {
    let found = path.is_some_and(|p| std::env::split_paths(p).any(|d| d.join("bwrap").is_file()));
    anyhow::ensure!(
        found,
        "bwrap not found on PATH; refusing to run the capsule unsandboxed"
    );
    Ok(())
}

impl CapsuleRunner for ScriptRunner {
    fn run(
        &self,
        manifest: &Manifest,
        payload_path: &Path,
        args: &[String],
    ) -> anyhow::Result<ExecutionResult> {
        let (runtime_bin, runtime_args) = self.get_runtime_command();

        let mut full_args: Vec<String> = runtime_args.iter().map(|s| s.to_string()).collect();
        full_args.push(payload_path.display().to_string());
        full_args.extend(args.iter().cloned());

        let cwd = payload_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or(std::env::current_dir()?);

        let mut cmd = self
            .buckets_command(
                runtime_bin,
                &full_args,
                &cwd,
                manifest.capsule.runtime_version.as_deref(),
            )?
            .unwrap_or_else(|| {
                let mut c = Command::new(runtime_bin);
                c.args(&full_args);
                c
            });

        // Provide capsule metadata as env vars
        cmd.env("CRUSH_CAPSULE_NAME", &manifest.capsule.name);
        cmd.env("CRUSH_CAPSULE_VERSION", &manifest.capsule.version);
        cmd.env("CRUSH_RUNTIME", format!("{:?}", self.runtime));

        let child = cmd.spawn()?;
        Ok(ExecutionResult::Process(child))
    }
}

/// Get runner from manifest capsule type
pub fn get_runner(capsule_type: &CapsuleType) -> Box<dyn CapsuleRunner> {
    get_runner_with(capsule_type, CrushRunner::default())
}

/// [`get_runner`], but Crush capsules run on `crush` — e.g. a
/// [`CrushRunner`] carrying the host capabilities the caller granted.
pub fn get_runner_with(capsule_type: &CapsuleType, crush: CrushRunner) -> Box<dyn CapsuleRunner> {
    match capsule_type {
        CapsuleType::Auto | CapsuleType::Crush => Box::new(crush),
        CapsuleType::Native => Box::new(NativeRunner),
        // Container variant deleted (CRUSHCN-1) — see .jagent/planning/tickets/CRUSHRUNNERS-1.md Gap 1.
        CapsuleType::Script(runtime) => Box::new(ScriptRunner::new(runtime.clone())),
    }
}

/// Auto-detect runner from payload path + manifest
pub fn get_runner_for_payload(payload_path: &Path, manifest: &Manifest) -> Box<dyn CapsuleRunner> {
    get_runner_for_payload_with(payload_path, manifest, CrushRunner::default())
}

/// [`get_runner_for_payload`], but Crush payloads run on `crush`.
pub fn get_runner_for_payload_with(
    payload_path: &Path,
    manifest: &Manifest,
    crush: CrushRunner,
) -> Box<dyn CapsuleRunner> {
    let format = detect_payload_format(payload_path);
    let capsule_type = capsule_type_for_format(manifest, format);
    get_runner_with(&capsule_type, crush)
}

/// Resolve the same payload format for strict validation and runner dispatch.
pub fn detect_payload_format(payload_path: &Path) -> PayloadFormat {
    let format = PayloadFormat::from_path(payload_path);
    if format != PayloadFormat::Unknown {
        return format;
    }
    std::fs::read(payload_path)
        .map(|bytes| PayloadFormat::from_magic(&bytes))
        .unwrap_or(PayloadFormat::Unknown)
}

/// Resolve the capsule type from the manifest language and detected payload
/// format. The CLI shares this with runner construction when validating plugin
/// grants, so it does not maintain a second language-to-runner mapping.
pub fn capsule_type_for_format(manifest: &Manifest, format: PayloadFormat) -> CapsuleType {
    let capsule_type = crate::manifest::language_to_capsule_type(&manifest.capsule.language);
    if capsule_type != CapsuleType::Auto {
        return capsule_type;
    }

    match format {
        PayloadFormat::Casm => CapsuleType::Crush,
        PayloadFormat::JavaScript | PayloadFormat::TypeScript => {
            CapsuleType::Script(ScriptRuntime::Bun)
        }
        PayloadFormat::Python => CapsuleType::Script(ScriptRuntime::Python),
        PayloadFormat::Sona => CapsuleType::Script(ScriptRuntime::Sona),
        PayloadFormat::NativeElf | PayloadFormat::NativeMachO | PayloadFormat::NativePe => {
            CapsuleType::Native
        }
        PayloadFormat::Unknown => CapsuleType::Crush,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::CapsuleSection;

    fn make_manifest(language: &str, entry: &str) -> Manifest {
        Manifest {
            capsule: CapsuleSection {
                name: "test".to_string(),
                version: "0.1.0".to_string(),
                entry: entry.to_string(),
                language: language.to_string(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn test_get_runner_crush() {
        let runner = get_runner(&CapsuleType::Crush);
        let m = make_manifest("crush", "main.crush");
        let dir = tempfile::tempdir().unwrap();
        let payload = dir.path().join("main.crush");
        std::fs::write(&payload, "fn main() {}").unwrap();
        let result = runner.run(&m, &payload, &[]);
        assert!(result.is_ok());
        match result.unwrap() {
            ExecutionResult::Vm => {}
            _ => panic!("expected Vm result"),
        }
    }

    #[test]
    fn test_script_runtime_commands() {
        let runner = ScriptRunner::new(ScriptRuntime::Bun);
        assert_eq!(runner.get_runtime_command().0, "bun");
        let runner = ScriptRunner::new(ScriptRuntime::Node);
        assert_eq!(runner.get_runtime_command().0, "node");
        let runner = ScriptRunner::new(ScriptRuntime::Deno);
        assert_eq!(runner.get_runtime_command().0, "deno");
        let runner = ScriptRunner::new(ScriptRuntime::Python);
        assert_eq!(runner.get_runtime_command().0, "python3");
    }

    #[test]
    fn test_buckets_spec_mapping() {
        assert_eq!(
            ScriptRunner::new(ScriptRuntime::Bun).buckets_spec(),
            Some("bun")
        );
        assert_eq!(
            ScriptRunner::new(ScriptRuntime::Node).buckets_spec(),
            Some("node")
        );
        assert_eq!(
            ScriptRunner::new(ScriptRuntime::Deno).buckets_spec(),
            Some("deno")
        );
        assert_eq!(
            ScriptRunner::new(ScriptRuntime::Python).buckets_spec(),
            Some("python")
        );
        // Sona has no pkgx/buckets bottle — always falls back to the host PATH.
        assert_eq!(ScriptRunner::new(ScriptRuntime::Sona).buckets_spec(), None);
    }

    #[test]
    fn test_refuses_without_bwrap_on_path() {
        let dir = tempfile::tempdir().unwrap();
        for path in [None, Some(dir.path().as_os_str())] {
            let err = require_bwrap(path).unwrap_err().to_string();
            assert!(err.contains("refusing"), "{err}");
        }
        std::fs::write(dir.path().join("bwrap"), "").unwrap();
        assert!(require_bwrap(Some(dir.path().as_os_str())).is_ok());
    }

    #[test]
    fn test_buckets_command_returns_none_for_sona() {
        let runner = ScriptRunner::new(ScriptRuntime::Sona);
        let dir = tempfile::tempdir().unwrap();
        assert!(
            runner
                .buckets_command("sona", &[], dir.path(), None)
                .unwrap()
                .is_none()
        );
    }

    /// Exercises the real buckets resolve→install→sandbox pipeline against
    /// the network + `bwrap` — same reason `buckets`'s own test suite
    /// gates its download-dependent tests behind `#[ignore]`. Run with
    /// `cargo test -p crush-pkg -- --ignored` when validating this path
    /// for real (a fresh box with no `~/.buckets` cache and network access).
    #[test]
    #[ignore]
    fn test_script_runner_run_uses_buckets_for_python() {
        let dir = tempfile::tempdir().unwrap();
        let payload = dir.path().join("hello.py");
        std::fs::write(&payload, "print('hello from buckets')").unwrap();

        let manifest = make_manifest("python", "hello.py");
        let runner = ScriptRunner::new(ScriptRuntime::Python);
        let result = runner.run(&manifest, &payload, &[]).expect("run");
        match result {
            ExecutionResult::Process(mut child) => {
                let status = child.wait().expect("wait");
                assert!(status.success());
            }
            _ => panic!("expected Process result"),
        }
    }

    /// Real pinning, not just "latest": the script asserts its own
    /// interpreter version and fails (nonzero exit) if buckets resolved the
    /// wrong one — self-verifying, so this doesn't need stdout capture
    /// plumbing `ScriptRunner::run` doesn't otherwise have.
    ///
    /// Uses `~3.11` (tilde, real minor-pin range ">=3.11.0, <3.12.0"), not
    /// bare `3.11` — found live while writing this test that
    /// `PackageReq::parse` (buckets' own spec grammar) turns ANY bare
    /// numeric version string into a caret range (`^3.11`, satisfied by
    /// 3.14.x too), regardless of component count. A caller wanting a real
    /// minor/patch pin needs an explicit `~`/`=` prefix in `runtime_version`.
    #[test]
    #[ignore]
    fn test_script_runner_honors_runtime_version_pin() {
        let dir = tempfile::tempdir().unwrap();
        let payload = dir.path().join("check_version.py");
        std::fs::write(
            &payload,
            "import sys\nassert sys.version_info[:2] == (3, 11), sys.version\n",
        )
        .unwrap();

        let mut manifest = make_manifest("python", "check_version.py");
        manifest.capsule.runtime_version = Some("~3.11".to_string());
        let runner = ScriptRunner::new(ScriptRuntime::Python);
        let result = runner.run(&manifest, &payload, &[]).expect("run");
        match result {
            ExecutionResult::Process(mut child) => {
                let status = child.wait().expect("wait");
                assert!(status.success(), "pinned-version script failed: {status:?}");
            }
            _ => panic!("expected Process result"),
        }
    }

    #[test]
    fn test_get_runner_for_payload_resolves_by_extension() {
        // .py → ScriptRunner(Python) dispatches to Python runner
        let m = make_manifest("", "main.py");
        let dir = tempfile::tempdir().unwrap();
        let payload = dir.path().join("main.py");
        std::fs::write(&payload, "print('hello')").unwrap();
        // Dispatch should resolve to Python runner without error
        let _runner = get_runner_for_payload(&payload, &m);
    }

    #[test]
    fn test_get_runner_language_override() {
        // language="python" in manifest overrides .ts extension
        let m = make_manifest("python", "app.ts");
        let dir = tempfile::tempdir().unwrap();
        let payload = dir.path().join("app.ts");
        std::fs::write(&payload, "print('hello')").unwrap();
        let _runner = get_runner_for_payload(&payload, &m);
    }
}
