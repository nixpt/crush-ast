//! How `process.exec` and `task.start` start a child (CRUSH-737): confined by
//! an OS sandbox derived from the program's grants, or refused.

use std::io;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use crush_vm::os_sandbox::{self, Child, ExecSpec, Mode, Profile};

/// What the embedder configures for child processes. The default picks a
/// backend automatically, exposes no directory and no variable, and refuses to
/// start anything unconfined.
#[derive(Debug, Clone, Default)]
pub(crate) struct ExecPolicy {
    pub mode: Mode,
    pub allow_unsandboxed: bool,
    /// The directory `fs.*` grants refer to.
    pub fs_root: Option<PathBuf>,
    /// Variables a child sees when the program may read the environment.
    pub env: Vec<(String, String)>,
}

impl ExecPolicy {
    /// Start `spec` with `env` added. The outer error is a refusal to start
    /// anything; the inner one is this command failing to start.
    pub(crate) fn spawn(
        &self,
        spec: &ExecSpec,
        env: &[(String, String)],
    ) -> Result<io::Result<Box<dyn Child>>, String> {
        let backend =
            os_sandbox::select(self.mode, self.allow_unsandboxed, os_sandbox::backends())?;
        Ok(match backend {
            Some(backend) => {
                let profile = Profile::from_grants(
                    &crush_vm::run_grants::current(),
                    self.fs_root.as_deref(),
                    &self.env,
                );
                backend.spawn(spec, &profile, &profile.child_env(env))
            }
            None => unconfined(spec, env),
        })
    }
}

fn unconfined(spec: &ExecSpec, env: &[(String, String)]) -> io::Result<Box<dyn Child>> {
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = &spec.cwd {
        command.current_dir(dir);
    }
    Ok(Box::new(command.spawn()?))
}

/// `--os-sandbox` and `--allow-unsandboxed-exec`, shared by the binaries.
#[derive(Debug, Clone, Default, clap::Args)]
pub struct SandboxArgs {
    /// OS sandbox for process.exec and task.start children: auto, zandbox,
    /// bwrap or off. With no backend available they are refused.
    #[arg(long = "os-sandbox", value_name = "BACKEND", default_value = "auto")]
    pub os_sandbox: Mode,

    /// Let process.exec and task.start run with no OS sandbox when none is
    /// available (or with --os-sandbox=off).
    #[arg(long = "allow-unsandboxed-exec")]
    pub allow_unsandboxed_exec: bool,
}

#[cfg(all(test, not(all(feature = "os-sandbox", target_os = "linux"))))]
mod tests {
    use super::*;

    #[test]
    fn a_build_without_backends_refuses_unless_allowed() {
        let spec = ExecSpec {
            program: "true".into(),
            ..Default::default()
        };
        let err = ExecPolicy::default().spawn(&spec, &[]).err().unwrap();
        assert!(err.contains(os_sandbox::ALLOW_FLAG), "{err}");
        let allowed = ExecPolicy {
            allow_unsandboxed: true,
            ..Default::default()
        };
        assert!(allowed.spawn(&spec, &[]).is_ok());
    }
}
