//! The binary end to end: the gate passes on agreeing engines and exits 1 on a
//! capsule that fails.

use std::path::Path;
use std::process::{Command, Output};

fn vm_bench(capsules: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_vm-bench"))
        .arg("run")
        .arg(capsules)
        .args(["--rounds", "1"])
        .args(extra)
        .output()
        .expect("run vm-bench")
}

/// Every engine on every checked-in capsule prints the same bytes. Needs
/// `rustc` and `gcc` for the AOT engines.
#[test]
fn checked_in_capsules_agree_on_every_engine() {
    let dir = tempfile::tempdir().expect("tempdir");
    let json = dir.path().join("report.json");
    let capsules = Path::new(env!("CARGO_MANIFEST_DIR")).join("capsules");
    let out = vm_bench(&capsules, &["--json", json.to_str().expect("utf-8 path")]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(json).expect("report")).expect("json");
    let rows = report["rows"].as_array().expect("rows");
    let capsule_count = std::fs::read_dir(capsules).expect("capsules").count();
    assert_eq!(rows.len(), capsule_count * 6);
    for row in rows {
        assert_eq!(row["status"], "ok", "{row}");
        assert!(row["best_wall_ns"].as_u64().is_some(), "{row}");
        let counts = ["interpreter", "portable", "fastvm"]
            .contains(&row["engine"].as_str().expect("engine"));
        assert_eq!(row["steps"].as_u64().is_some(), counts, "{row}");
    }
}

#[test]
fn a_failing_capsule_exits_1() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("fault.crush"),
        "fn div(a: any, b: any) { return a / b; }\nfn main() { print(div(1, 0)); }\n",
    )
    .expect("write capsule");
    let out = vm_bench(dir.path(), &["--engines", "interpreter,portable,fastvm"]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
}

#[test]
fn a_directory_without_capsules_is_a_harness_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert_eq!(vm_bench(dir.path(), &[]).status.code(), Some(2));
}

/// An AOT build that hangs, through a stand-in C compiler that records its own
/// pid and that of a child of its own.
#[cfg(target_os = "linux")]
mod hung_build {
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    struct Fixture {
        dir: tempfile::TempDir,
        pids: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let pids = dir.path().join("pids");
            let cc = dir.path().join("hung-cc");
            std::fs::write(
                &cc,
                format!(
                    "#!/bin/sh\ncase \"$*\" in\n*-shared*)\n  sleep 120 &\n  \
                     echo \"$$ $!\" > '{0}.tmp' && mv '{0}.tmp' '{0}'\n  wait ;;\n\
                     *) exec gcc \"$@\" ;;\nesac\n",
                    pids.display()
                ),
            )
            .expect("write compiler");
            std::fs::set_permissions(&cc, std::fs::Permissions::from_mode(0o755)).expect("chmod");
            std::fs::create_dir(dir.path().join("capsules")).expect("mkdir");
            std::fs::write(
                dir.path().join("capsules/one.crush"),
                "fn main() { print(1); }\n",
            )
            .expect("write capsule");
            Self { dir, pids }
        }

        fn command(&self, timeout: &str) -> Command {
            let mut command = Command::new(env!("CARGO_BIN_EXE_vm-bench"));
            command
                .arg("run")
                .arg(self.dir.path().join("capsules"))
                .args(["--rounds", "1", "--engines", "aot-c", "--timeout", timeout])
                .arg("--cc")
                .arg(self.dir.path().join("hung-cc"))
                .arg("--work-dir")
                .arg(self.dir.path().join("work"))
                .env("TMPDIR", self.dir.path());
            command
        }

        /// The compiler and its child, once the build has started.
        fn build_pids(&self) -> Vec<u32> {
            wait_for("the build to start", || self.pids.exists());
            std::fs::read_to_string(&self.pids)
                .expect("pids")
                .split_whitespace()
                .map(|p| p.parse().expect("pid"))
                .collect()
        }
    }

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(60);
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Gone, or dead and not yet reaped.
    fn gone(pid: u32) -> bool {
        match std::fs::read_to_string(Path::new("/proc").join(pid.to_string()).join("stat")) {
            Ok(stat) => stat
                .rsplit_once(')')
                .is_some_and(|(_, rest)| rest.trim_start().starts_with(['Z', 'X'])),
            Err(_) => true,
        }
    }

    fn assert_all_gone(pids: &[u32]) {
        assert_eq!(pids.len(), 2, "{pids:?}");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !pids.iter().all(|&p| gone(p)) {
            if Instant::now() >= deadline {
                let left: Vec<u32> = pids.iter().copied().filter(|&p| !gone(p)).collect();
                for pid in &left {
                    let _ = Command::new("kill").arg(pid.to_string()).status();
                }
                panic!("the build left processes running: {left:?}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_timed_out_aot_build_leaves_no_child() {
        let fixture = Fixture::new();
        // Output goes to a file: a survivor would hold a pipe open and hang us.
        let log = fixture.dir.path().join("log");
        let status = fixture
            .command("10")
            .stdout(std::fs::File::create(&log).expect("log"))
            .stderr(Stdio::null())
            .status()
            .expect("run vm-bench");
        let out = std::fs::read_to_string(log).expect("log");
        assert_eq!(status.code(), Some(1), "{out}");
        assert!(out.contains("timed out after 10 s"), "{out}");
        assert_all_gone(&fixture.build_pids());
    }

    #[test]
    fn an_interrupted_run_leaves_no_child() {
        let fixture = Fixture::new();
        let mut run = fixture
            .command("600")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn vm-bench");
        let pids = fixture.build_pids();
        let sent = Command::new("kill")
            .args(["-TERM", &run.id().to_string()])
            .status()
            .expect("kill");
        assert!(sent.success());
        wait_for("vm-bench to stop", || {
            run.try_wait().expect("wait").is_some()
        });
        assert_all_gone(&pids);
    }
}
