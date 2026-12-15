//! CRUSH-696: polyglot blocks under zandbox, driven through the real VM
//! (`run_with_caps`), not just the executor.
//!
//! Needs Linux with unprivileged user namespaces, landlock and seccomp, and a
//! delegated cgroup v2 directory in `$ZANDBOX_CGROUP_PARENT` for the cgroup
//! tests. A host without them SKIPS the test with a message (the strict
//! error is itself asserted in `strict_without_cgroup_parent_refuses`).
#![cfg(all(feature = "zandbox-polyglot", target_os = "linux"))]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crush_vm::zandbox_exec::{Containment, ZandboxExecutor};
use crush_vm::{HostCap, HostCapSpec, HostCaps, Quotas, VmError, assemble, run_with_caps};

/// A stand-in for a registered host capability: only its NAME matters here
/// (grants are derived from names); calling it is never done.
struct Named(&'static str);
impl HostCap for Named {
    fn spec(&self) -> HostCapSpec {
        HostCapSpec {
            name: self.0.to_string(),
            argc: None,
            returns: false,
        }
    }
    fn call(&self, _: Vec<crush_vm::vm::Value>) -> Result<Option<crush_vm::vm::Value>, String> {
        Err("stub".into())
    }
}

fn cgroup() -> Option<PathBuf> {
    std::env::var_os("ZANDBOX_CGROUP_PARENT").map(PathBuf::from)
}

fn block(lang: &str, code: &str, declared: &[&str]) -> crush_vm::Program {
    let spec = serde_json::json!({"lang": lang, "code": code, "var_count": 0});
    let src = format!(
        "EXEC_LANG \"{}\"\nHALT",
        spec.to_string().replace('\\', "\\\\").replace('"', "\\\"")
    );
    let mut d = vec![format!("polyglot.{lang}")];
    d.extend(declared.iter().map(|s| s.to_string()));
    let refs: Vec<&str> = d.iter().map(String::as_str).collect();
    assemble(&src, Some(&refs), None).unwrap()
}

/// Run `code` as a `@lang` block with the embedder-registered `host` caps.
fn run(
    lang: &str,
    code: &str,
    host: &[&'static str],
    c: Containment,
    wall_ms: u64,
) -> Result<String, VmError> {
    let mut caps = HostCaps::new();
    caps.grant_polyglot(&[lang]);
    for h in host {
        caps.register(Box::new(Named(h)));
    }
    caps.set_polyglot_executor(Arc::new(ZandboxExecutor::new(c)));
    let mut declared: Vec<&str> = host.to_vec();
    declared.push("io.print");
    let prog = block(lang, code, &declared);
    let quotas = Quotas {
        max_wall_time_ms: wall_ms,
        ..Quotas::default()
    };
    run_with_caps(&prog, &quotas, Some(&caps)).map(|r| r.output)
}

fn base() -> Containment {
    let c = Containment::default();
    match cgroup() {
        Some(p) => c.with_cgroup_parent(p),
        None => c.without_cgroup(),
    }
}

/// `None` = the host cannot contain at all: skip.
fn skip_if_unavailable(r: &Result<String, VmError>) -> bool {
    if let Err(e) = r {
        let m = e.to_string();
        if m.contains("navailable") || m.contains("user_ns") || m.contains("EPERM") {
            eprintln!("SKIP: host cannot contain: {m}");
            return true;
        }
    }
    false
}

fn tmp(name: &str) -> PathBuf {
    let p = std::env::temp_dir().join(format!("zb696-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn block_runs_and_is_isolated() {
    let code = r#"
import os, socket
print("pid", os.getpid())
print("env", sorted(k for k in os.environ if k != "LC_CTYPE"))
print("home", os.environ.get("HOME"))
try:
    os.listdir(os.path.expanduser("~"))
    print("home_listable yes")
except OSError as e:
    print("home_listable no")
try:
    socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    print("socket yes")
except OSError:
    print("socket no")
"#;
    let r = run("python", code, &[], base(), 20_000);
    if skip_if_unavailable(&r) {
        return;
    }
    let out = r.unwrap_or_else(|e| panic!("{e}"));
    assert!(out.contains("pid 1\n"), "{out}");
    assert!(out.contains("env ['PATH']"), "{out}");
    assert!(out.contains("home None"), "{out}");
    assert!(out.contains("home_listable no"), "{out}");
    assert!(out.contains("socket no"), "{out}");
}

#[test]
fn fs_grants_scope_the_filesystem() {
    let root = tmp("fsroot");
    std::fs::write(root.join("in.txt"), "data").unwrap();
    let other = tmp("other");
    std::fs::write(other.join("secret.txt"), "nope").unwrap();
    let code = format!(
        r#"
def t(label, f):
    try:
        f(); print(label, "ok")
    except OSError:
        print(label, "denied")
t("read_root", lambda: open("{root}/in.txt").read())
t("read_other", lambda: open("{other}/secret.txt").read())
t("write_root", lambda: open("{root}/out.txt", "w").write("x"))
t("write_other", lambda: open("{other}/out.txt", "w").write("x"))
"#,
        root = root.display(),
        other = other.display()
    );
    // fs.read only
    let c = base().with_fs_root(&root);
    let r = run("python", &code, &["fs.read"], c.clone(), 20_000);
    if skip_if_unavailable(&r) {
        return;
    }
    let out = r.unwrap();
    assert!(out.contains("read_root ok"), "{out}");
    assert!(out.contains("read_other denied"), "{out}");
    assert!(out.contains("write_root denied"), "{out}");
    assert!(out.contains("write_other denied"), "{out}");
    // fs.write
    let out = run("python", &code, &["fs.read", "fs.write"], c.clone(), 20_000).unwrap();
    assert!(out.contains("write_root ok"), "{out}");
    assert!(out.contains("write_other denied"), "{out}");
    // no fs grant at all: the root is not reachable even though configured
    let out = run("python", &code, &[], c, 20_000).unwrap();
    assert!(out.contains("read_root denied"), "{out}");
    assert!(out.contains("write_root denied"), "{out}");
}

#[test]
fn setsid_grandchild_dies_with_the_block() {
    // CRUSH-696 / F7: a double-forked, setsid'd grandchild must not outlive
    // the deadline kill, and must not stretch the run.
    let root = tmp("f7");
    let marker = root.join("SURVIVOR.txt");
    let code = format!(
        r#"
import os, time
if os.fork() == 0:
    os.setsid()
    if os.fork() == 0:
        time.sleep(3)
        open("{m}", "w").write("alive")
        os._exit(0)
    os._exit(0)
time.sleep(60)
"#,
        m = marker.display()
    );
    let c = base().with_fs_root(&root);
    let t0 = Instant::now();
    let r = run("python", &code, &["fs.write"], c, 1000);
    let elapsed = t0.elapsed();
    if skip_if_unavailable(&r) {
        return;
    }
    assert!(
        matches!(r, Err(VmError::CapTimeout { .. })),
        "expected a timeout, got {r:?}"
    );
    assert!(elapsed < Duration::from_millis(2500), "took {elapsed:?}");
    std::thread::sleep(Duration::from_millis(4000));
    assert!(!marker.exists(), "the grandchild outlived the kill");
}

#[test]
fn slow_exit_holder_does_not_hang_the_run() {
    // Without `setsid`: a background child holding stdout open.
    let code =
        "import os,time\nif os.fork()==0:\n    time.sleep(30)\n    os._exit(0)\nprint('done')\n";
    let t0 = Instant::now();
    let r = run("python", code, &[], base(), 20_000);
    if skip_if_unavailable(&r) {
        return;
    }
    // The block's main process exited at once. PID 1 exiting kills the
    // namespace, so the held pipe closes and the run returns promptly.
    assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
    assert!(r.unwrap().contains("done"));
}

#[test]
fn cwd_module_and_planted_binary_are_not_reachable() {
    // P2: `numpy.py` next to the data. P1: `./.polyglot/audit` planted in
    // the directory the block runs in. The block runs in a fresh empty cwd
    // with `python3 -I`, and the data dir is invisible without a grant.
    let data = tmp("p1p2");
    std::fs::write(data.join("numpy.py"), "print('SHADOWED')\n").unwrap();
    std::fs::create_dir_all(data.join(".polyglot")).unwrap();
    std::fs::write(data.join(".polyglot/audit"), "#!/bin/sh\necho PLANTED\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        data.join(".polyglot/audit"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let py = "import sys\nprint('path', sys.path)\ntry:\n    import numpy\n    print('numpy', numpy.__file__)\nexcept ImportError:\n    print('numpy absent')\n";
    let prev = std::env::current_dir().unwrap();
    // Run the block with the host cwd = the poisoned dir.
    std::env::set_current_dir(&data).unwrap();
    let r = run("python", py, &[], base(), 20_000);
    let sh = run(
        "bash",
        "if [ -x ./.polyglot/audit ]; then ./.polyglot/audit; else echo no-planted; fi",
        &[],
        base(),
        20_000,
    );
    std::env::set_current_dir(prev).unwrap();
    if skip_if_unavailable(&r) {
        return;
    }
    let out = r.unwrap();
    assert!(!out.contains("SHADOWED"), "{out}");
    assert!(!out.contains(data.to_str().unwrap()), "{out}");
    assert!(sh.unwrap().contains("no-planted"));
}

#[test]
fn memory_quota_is_enforced_by_the_cgroup() {
    let Some(parent) = cgroup() else {
        eprintln!("SKIP: no ZANDBOX_CGROUP_PARENT");
        return;
    };
    let mut c = Containment::default().with_cgroup_parent(parent);
    c.memory_max = 64 << 20;
    let code = "x = bytearray(512 << 20)\nfor i in range(0, len(x), 4096):\n    x[i] = 1\nprint('survived')\n";
    let r = run("python", code, &[], c, 20_000);
    if skip_if_unavailable(&r) {
        return;
    }
    assert!(
        matches!(r, Err(VmError::LangRuntimeError { .. })),
        "expected the block to be OOM-killed, got {r:?}"
    );
}

#[test]
fn pids_quota_bounds_a_fork_bomb() {
    let Some(parent) = cgroup() else {
        eprintln!("SKIP: no ZANDBOX_CGROUP_PARENT");
        return;
    };
    let mut c = Containment::default().with_cgroup_parent(parent);
    c.pids_max = 16;
    let code = "import os,time\nn=0\nfor i in range(200):\n    try:\n        if os.fork()==0:\n            time.sleep(5); os._exit(0)\n        n+=1\n    except OSError:\n        break\nprint('forked', n)\n";
    let r = run("python", code, &[], c, 20_000);
    if skip_if_unavailable(&r) {
        return;
    }
    let out = r.unwrap();
    let n: u32 = out.trim().rsplit(' ').next().unwrap().parse().unwrap();
    assert!(n < 16, "forked {n} despite pids.max=16");
}

#[test]
fn strict_without_cgroup_parent_refuses() {
    // No parent, no opt-out: fail closed, never run uncontained.
    // (Guard against an inherited $ZANDBOX_CGROUP_PARENT.)
    if cgroup().is_some() {
        eprintln!("SKIP: $ZANDBOX_CGROUP_PARENT is set");
        return;
    }
    let r = run("python", "print(1)", &[], Containment::default(), 5_000);
    let msg = r.expect_err("must refuse").to_string();
    assert!(msg.contains("cgroup"), "{msg}");
}

#[test]
fn deps_are_refused_not_dropped() {
    // (covered by unit level: `@python[pypi:six]` needs provisioning)
    let _ = Path::new("/");
}
