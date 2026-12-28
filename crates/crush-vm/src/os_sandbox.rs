//! OS sandbox backends for child processes (CRUSH-737).
//!
//! [`Backend`] starts a command confined to a [`Profile`] derived from the
//! program's grants with [`polyglot_access`](crate::polyglot_access). The two
//! backends, zandbox and bwrap, are compiled on Linux with the
//! `os-sandbox` feature; [`select`] picks one and fails closed.
//!
//! Limits: a child with a net grant shares the host's network, so it can
//! reach services listening on the host's loopback address. There is no
//! network namespace yet. Local (`AF_UNIX`) sockets are refused.

use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::str::FromStr;

#[cfg(all(feature = "os-sandbox", target_os = "linux"))]
mod linux;
#[cfg(all(feature = "os-sandbox", target_os = "linux"))]
mod sockets;

/// The command-line flag that picks a backend, named in refusals.
pub const MODE_FLAG: &str = "--os-sandbox";
/// The command-line flag that permits running without a backend.
pub const ALLOW_FLAG: &str = "--allow-unsandboxed-exec";

/// `PATH` of a confined child, unless the caller sets one.
pub const CHILD_PATH: &str = "/usr/local/bin:/usr/bin:/bin";

/// Read-only runtime paths every confined child gets.
pub const SYSTEM_READ: &[&str] = &[
    "/usr",
    "/lib",
    "/lib64",
    "/bin",
    "/sbin",
    "/etc/ld.so.cache",
    "/etc/alternatives",
];

/// Whether this build has the backends.
pub const COMPILED_IN: bool = cfg!(all(feature = "os-sandbox", target_os = "linux"));

/// What `--os-sandbox` accepts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    /// zandbox when the host supports it, else bwrap.
    #[default]
    Auto,
    Zandbox,
    Bwrap,
    /// No sandbox; also needs `--allow-unsandboxed-exec`.
    Off,
}

impl FromStr for Mode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        match s {
            "auto" => Ok(Mode::Auto),
            "zandbox" => Ok(Mode::Zandbox),
            "bwrap" => Ok(Mode::Bwrap),
            "off" => Ok(Mode::Off),
            other => Err(format!(
                "unknown sandbox backend '{other}' (expected auto, zandbox, bwrap or off)"
            )),
        }
    }
}

/// The command to run.
#[derive(Debug, Clone, Default)]
pub struct ExecSpec {
    pub program: String,
    pub args: Vec<String>,
    /// The caller's working directory choice, if it made one.
    pub cwd: Option<PathBuf>,
}

/// What a confined child may touch. Everything not listed is denied.
#[derive(Debug, Clone, Default)]
pub struct Profile {
    pub read: Vec<PathBuf>,
    pub write: Vec<PathBuf>,
    pub net: bool,
    /// The child's whole environment, besides `PATH`.
    pub env: Vec<(String, String)>,
}

impl Profile {
    /// The profile of a program holding `grants`. `fs_root` and `env` are what
    /// the embedder exposes; the grants decide whether the child gets them.
    pub fn from_grants(
        grants: &[String],
        fs_root: Option<&Path>,
        env: &[(String, String)],
    ) -> Self {
        let root = fs_root.and_then(|r| r.canonicalize().ok());
        let names: Vec<String> = env.iter().map(|(k, _)| k.clone()).collect();
        let access = crate::lang_exec::polyglot_access(grants, root.as_deref(), &names);
        Self {
            read: access.read,
            write: access.write,
            net: access.net,
            env: env
                .iter()
                .filter(|(k, _)| access.env_pass.contains(k))
                .cloned()
                .collect(),
        }
    }

    /// `PATH`, the granted variables, then `extra` (which wins).
    pub fn child_env(&self, extra: &[(String, String)]) -> Vec<(String, String)> {
        let mut env = std::collections::BTreeMap::new();
        env.insert("PATH".to_string(), CHILD_PATH.to_string());
        env.extend(self.env.iter().cloned());
        env.extend(extra.iter().cloned());
        env.into_iter().collect()
    }
}

/// A started child.
pub trait Child: Send {
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>>;
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>>;
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>>;
    fn wait(&mut self) -> io::Result<ExitStatus>;
    /// Kill the child and everything it started.
    fn kill(&mut self) -> io::Result<()>;
}

impl Child for std::process::Child {
    fn take_stdout(&mut self) -> Option<Box<dyn Read + Send>> {
        self.stdout.take().map(|p| Box::new(p) as _)
    }
    fn take_stderr(&mut self) -> Option<Box<dyn Read + Send>> {
        self.stderr.take().map(|p| Box::new(p) as _)
    }
    fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        std::process::Child::try_wait(self)
    }
    fn wait(&mut self) -> io::Result<ExitStatus> {
        std::process::Child::wait(self)
    }
    fn kill(&mut self) -> io::Result<()> {
        std::process::Child::kill(self)
    }
}

/// One way to confine a child.
pub trait Backend: Sync {
    fn name(&self) -> &'static str;
    /// Why this backend must not be used for `profile`. Ask before
    /// [`available`](Backend::available), which may start host programs. A
    /// refusal is final, unlike a backend this host does not have.
    fn admits(&self, _profile: &Profile) -> Result<(), String> {
        Ok(())
    }
    /// Whether this host can run it; the reason when it cannot.
    fn available(&self) -> Result<(), String>;
    /// Start `spec` confined to `profile`, with stdin closed and stdout and
    /// stderr piped. `env` is the child's whole environment.
    fn spawn(
        &self,
        spec: &ExecSpec,
        profile: &Profile,
        env: &[(String, String)],
    ) -> io::Result<Box<dyn Child>>;
}

/// The backends of this build, preferred first.
pub fn backends() -> &'static [&'static dyn Backend] {
    #[cfg(all(feature = "os-sandbox", target_os = "linux"))]
    {
        &[&linux::Zandbox, &linux::Bwrap]
    }
    #[cfg(not(all(feature = "os-sandbox", target_os = "linux")))]
    {
        &[]
    }
}

/// The backend for `mode` among `backends`, or `None` to run unconfined, which
/// only `allow_unsandboxed` permits, and that error names both flags. A backend
/// that does not [admit](Backend::admits) `profile` is an error either way.
pub fn select<'a>(
    mode: Mode,
    allow_unsandboxed: bool,
    backends: &[&'a dyn Backend],
    profile: &Profile,
) -> Result<Option<&'a dyn Backend>, String> {
    let mut why = Vec::new();
    let wanted = match mode {
        Mode::Off => {
            why.push("the sandbox is off".to_string());
            None
        }
        Mode::Auto => Some(None),
        Mode::Zandbox => Some(Some("zandbox")),
        Mode::Bwrap => Some(Some("bwrap")),
    };
    if let Some(name) = wanted {
        for backend in backends {
            if name.is_some_and(|n| n != backend.name()) {
                continue;
            }
            // Never a reason to fall back, to another backend or to none.
            if let Err(e) = backend.admits(profile) {
                return Err(format!(
                    "refusing to start a process: {}: {e}",
                    backend.name()
                ));
            }
            match backend.available() {
                Ok(()) => return Ok(Some(*backend)),
                Err(e) => why.push(format!("{}: {e}", backend.name())),
            }
        }
        if why.is_empty() {
            why.push("this build has no such sandbox backend".to_string());
        }
    }
    if allow_unsandboxed {
        return Ok(None);
    }
    Err(format!(
        "refusing to start a process without an OS sandbox ({}); choose a backend with \
         {MODE_FLAG}=auto|zandbox|bwrap, or pass {ALLOW_FLAG} to run it unconfined",
        why.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake(&'static str, bool);
    impl Backend for Fake {
        fn name(&self) -> &'static str {
            self.0
        }
        fn available(&self) -> Result<(), String> {
            if self.1 {
                Ok(())
            } else {
                Err("forced unavailable".into())
            }
        }
        fn spawn(
            &self,
            _: &ExecSpec,
            _: &Profile,
            _: &[(String, String)],
        ) -> io::Result<Box<dyn Child>> {
            unreachable!("selection only")
        }
    }

    fn pick(mode: Mode, allow: bool, z: bool, b: bool) -> Result<Option<&'static str>, String> {
        let (z, b) = (Fake("zandbox", z), Fake("bwrap", b));
        select(mode, allow, &[&z, &b], &Profile::default()).map(|s| s.map(|s| s.name()))
    }

    struct Refused;
    impl Backend for Refused {
        fn name(&self) -> &'static str {
            "bwrap"
        }
        fn admits(&self, _: &Profile) -> Result<(), String> {
            Err("not admitted".into())
        }
        fn available(&self) -> Result<(), String> {
            unreachable!("probed a backend that refused the profile")
        }
        fn spawn(
            &self,
            _: &ExecSpec,
            _: &Profile,
            _: &[(String, String)],
        ) -> io::Result<Box<dyn Child>> {
            unreachable!("selection only")
        }
    }

    #[test]
    fn a_backend_that_does_not_admit_the_profile_is_never_probed_or_passed_over() {
        let other = Fake("zandbox", true);
        let unavailable = Fake("zandbox", false);
        let sets: [&[&dyn Backend]; 3] =
            [&[&Refused], &[&Refused, &other], &[&unavailable, &Refused]];
        for allow in [false, true] {
            for backends in sets {
                let err = select(Mode::Auto, allow, backends, &Profile::default())
                    .err()
                    .expect("a refusal is final");
                assert!(err.contains("bwrap: not admitted"), "{err}");
            }
        }
    }

    #[test]
    fn auto_prefers_zandbox_then_bwrap() {
        assert_eq!(pick(Mode::Auto, false, true, true), Ok(Some("zandbox")));
        assert_eq!(pick(Mode::Auto, false, false, true), Ok(Some("bwrap")));
        assert_eq!(pick(Mode::Auto, true, true, true), Ok(Some("zandbox")));
    }

    #[test]
    fn no_backend_refuses_without_the_flag_and_runs_with_it() {
        for mode in [Mode::Auto, Mode::Zandbox, Mode::Bwrap, Mode::Off] {
            let err = pick(mode, false, false, false).unwrap_err();
            assert!(err.contains(MODE_FLAG) && err.contains(ALLOW_FLAG), "{err}");
            assert_eq!(pick(mode, true, false, false), Ok(None));
        }
    }

    #[test]
    fn a_named_backend_never_falls_back_to_the_other() {
        assert!(pick(Mode::Zandbox, false, false, true).is_err());
        assert!(pick(Mode::Bwrap, false, true, false).is_err());
        assert!(pick(Mode::Off, false, true, true).is_err());
    }

    #[test]
    fn profile_follows_the_grants() {
        let env = vec![("A".to_string(), "1".to_string())];
        let root = std::env::temp_dir();
        let none = Profile::from_grants(&[], Some(&root), &env);
        assert!(none.read.is_empty() && none.write.is_empty() && !none.net);
        assert_eq!(
            none.child_env(&[]),
            [("PATH".to_string(), CHILD_PATH.to_string())]
        );
        let grants: Vec<String> = ["env.get", "fs.read", "net.http_get"]
            .map(String::from)
            .to_vec();
        let got = Profile::from_grants(&grants, Some(&root), &env);
        assert_eq!(got.read.len(), 1);
        assert!(got.write.is_empty() && got.net);
        assert_eq!(got.env, env);
    }
}
