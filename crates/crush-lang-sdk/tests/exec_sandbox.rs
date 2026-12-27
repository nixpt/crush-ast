//! CRUSH-737: `process.exec` / `task.start` children run in an OS sandbox
//! derived from the program's grants. Every containment case runs once per
//! backend, and both must answer alike. A backend this host cannot run is
//! skipped with the reason printed.

#![cfg(all(feature = "os-sandbox", target_os = "linux"))]

use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};

use crush_lang_sdk::HostCapsBuilder;
use crush_lang_sdk::compile::compile_crush_source;

fn run(dir: &Path, flags: &[&str], source: &str, envs: &[(&str, &str)]) -> Output {
    let program = dir.join("p.crush");
    std::fs::write(&program, source).unwrap();
    Command::new(env!("CARGO_BIN_EXE_crush-run"))
        .arg("run")
        .args(flags)
        .arg(&program)
        .current_dir(dir)
        .envs(envs.iter().copied())
        .output()
        .expect("crush-run")
}

fn text(out: &Output) -> (String, String) {
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// The backends this host can run, each with its flag.
fn backends() -> Vec<&'static str> {
    let dir = tempfile::tempdir().unwrap();
    let source = "fn main() { let r = process.exec(\"true\", [])\n io.print(r.exit_code) }\n";
    let mut ran = Vec::new();
    for flag in ["--os-sandbox=zandbox", "--os-sandbox=bwrap"] {
        let out = run(dir.path(), &["--process", flag], source, &[]);
        let (stdout, stderr) = text(&out);
        if out.status.success() && stdout.trim() == "0" {
            eprintln!("RUN {flag}");
            ran.push(flag);
        } else {
            eprintln!("SKIP {flag}: {}", stderr.trim());
        }
    }
    if ran.is_empty() {
        eprintln!("SKIP: NO SANDBOX BACKEND ON THIS HOST, containment is NOT tested");
    }
    ran
}

/// A granted root holding `inside.txt`, beside a file and a directory that are
/// not granted.
struct Tree {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    outside: std::path::PathBuf,
}

fn tree() -> Tree {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("root");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("inside.txt"), "inside").unwrap();
    let outside = base.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();
    Tree {
        _dir: dir,
        root,
        outside,
    }
}

#[test]
fn a_child_reads_only_the_granted_scope() {
    let t = tree();
    let secret = t.outside.join("secret.txt");
    let source = format!(
        r#"fn main() {{
  let seen = fs.exists("inside.txt")
  let a = process.exec("cat", ["inside.txt"])
  io.print(str.trim(a.stdout))
  let b = process.exec("cat", ["{}"])
  io.print(b.exit_code == 0)
  io.print(str.contains(b.stdout, "secret"))
}}
"#,
        secret.display()
    );
    for backend in backends() {
        let flags = ["--process", "--fs-read-only", "--fs-root", ".", backend];
        let (stdout, stderr) = text(&run(&t.root, &flags, &source, &[]));
        assert_eq!(stdout, "inside\nfalse\nfalse\n", "{backend}: {stderr}");
    }
}

#[test]
fn a_program_without_an_fs_grant_gives_its_child_no_files() {
    let t = tree();
    // `--fs` registers the capabilities; the program uses none of them.
    let source = r#"fn main() {
  let a = process.exec("cat", ["inside.txt"])
  io.print(a.exit_code == 0)
}
"#;
    for backend in backends() {
        let flags = ["--process", "--fs", "--fs-root", ".", backend];
        let (stdout, stderr) = text(&run(&t.root, &flags, source, &[]));
        assert_eq!(stdout, "false\n", "{backend}: {stderr}");
    }
}

#[test]
fn a_child_writes_only_inside_a_write_scope() {
    for backend in backends() {
        let t = tree();
        let escape = t.outside.join("escape");
        let script = format!("echo y > made; echo z > {}", escape.display());
        // Read grant only: nothing is written anywhere.
        let read_only = format!(
            "fn main() {{\n  let s = fs.exists(\"inside.txt\")\n  \
             let r = process.exec(\"sh\", [\"-c\", \"{script}\"])\n}}\n"
        );
        let flags = ["--process", "--fs", "--fs-root", ".", backend];
        run(&t.root, &flags, &read_only, &[]);
        assert!(!t.root.join("made").exists(), "{backend}: read grant wrote");
        assert!(!escape.exists(), "{backend}: wrote outside");

        let read_write = format!(
            "fn main() {{\n  fs.write(\"mine\", \"x\")\n  \
             let r = process.exec(\"sh\", [\"-c\", \"{script}\"])\n}}\n"
        );
        let out = run(&t.root, &flags, &read_write, &[]);
        assert!(t.root.join("made").exists(), "{backend}: {}", text(&out).1);
        assert!(!escape.exists(), "{backend}: wrote outside");
    }
}

#[test]
fn a_child_has_no_network_without_a_net_grant() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let dial = format!(
        "let r = process.exec(\"bash\", [\"-c\", \"exec 3<>/dev/tcp/127.0.0.1/{port}\"])\n  \
         io.print(r.exit_code == 0)"
    );
    let offline = format!("fn main() {{\n  {dial}\n}}\n");
    // The dead branch declares `net.http_get`, which is the grant.
    let online = format!(
        "fn main() {{\n  if str.len(\"\") > 0 {{\n    \
         let x = net.http_get(\"http://127.0.0.1:1\")\n  }}\n  {dial}\n}}\n"
    );
    for backend in backends() {
        let flags = ["--process", "--net", backend];
        let dir = tempfile::tempdir().unwrap();
        let (stdout, stderr) = text(&run(dir.path(), &flags, &offline, &[]));
        assert_eq!(stdout, "false\n", "{backend}: {stderr}");
        let (stdout, stderr) = text(&run(dir.path(), &flags, &online, &[]));
        assert_eq!(stdout, "true\n", "{backend}: {stderr}");
    }
}

#[test]
fn a_child_sees_only_path_and_what_it_is_passed() {
    let source = r#"fn main() {
  let r = process.exec("sh", ["-c", "echo ${CRUSH_737_HOST-unset} $PASSED"], {"env": {"PASSED": "yes"}})
  io.print(str.trim(r.stdout))
}
"#;
    for backend in backends() {
        let dir = tempfile::tempdir().unwrap();
        let envs = [("CRUSH_737_HOST", "leaked")];
        let (stdout, stderr) = text(&run(dir.path(), &["--process", backend], source, &envs));
        assert_eq!(stdout, "unset yes\n", "{backend}: {stderr}");
    }
}

#[test]
fn a_child_gets_no_host_variables() {
    let source = r#"fn main() {
  let r = process.exec("env", [], {"env": {"PASSED": "yes"}})
  io.print(str.trim(r.stdout))
}
"#;
    for backend in backends() {
        let dir = tempfile::tempdir().unwrap();
        let envs = [("LANG", "C"), ("LC_ALL", "C"), ("TERM", "xterm")];
        let (stdout, stderr) = text(&run(dir.path(), &["--process", backend], source, &envs));
        let mut names: Vec<&str> = stdout
            .lines()
            .filter_map(|l| l.split_once('=').map(|(k, _)| k))
            .filter(|k| *k != "PWD")
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["PASSED", "PATH"], "{backend}: {stderr}");
    }
}

#[test]
fn the_childs_path_does_not_pick_the_sandbox_program() {
    use std::os::unix::fs::PermissionsExt;
    for backend in backends() {
        let t = tree();
        let marker = t.outside.join("ran-on-host");
        let fake = t.root.join("bwrap");
        std::fs::write(&fake, format!("#!/bin/sh\n: > {}\n", marker.display())).unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let source = format!(
            "fn main() {{\n  let r = process.exec(\"true\", [], \
             {{\"env\": {{\"PATH\": \"{}:/usr/bin:/bin\"}}}})\n  io.print(r.exit_code)\n}}\n",
            t.root.display()
        );
        let (stdout, stderr) = text(&run(&t.root, &["--process", backend], &source, &[]));
        assert!(!marker.exists(), "{backend}: ran outside the sandbox");
        assert_eq!(stdout, "0\n", "{backend}: {stderr}");
    }
}

#[test]
fn a_sandbox_program_reached_through_a_link_into_a_write_scope_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    if !backends().contains(&"--os-sandbox=bwrap") {
        return;
    }
    let t = tree();
    let marker = t.outside.join("ran-on-host");
    let bin = t.root.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let fake = bin.join("bwrap");
    std::fs::write(&fake, format!("#!/bin/sh\n: > {}\n", marker.display())).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let link = t.outside.join("linkbin");
    std::os::unix::fs::symlink(&bin, &link).unwrap();
    let path = format!("{}:/usr/bin:/bin", link.display());
    let source = "fn main() {\n  fs.write(\"mine\", \"x\")\n  \
                  let r = process.exec(\"true\", [])\n  io.print(\"ran\")\n}\n";
    let flags = ["--process", "--fs", "--fs-root", ".", "--os-sandbox=bwrap"];
    let out = run(&t.root, &flags, source, &[("PATH", &path)]);
    let (stdout, stderr) = text(&out);
    assert!(!marker.exists(), "ran outside the sandbox: {stderr}");
    assert!(!out.status.success(), "{stdout}{stderr}");
    assert!(stderr.contains("writable scope"), "{stderr}");
}

/// `LD_DEBUG_OUTPUT` makes every dynamic loader that sees it write a file, so a
/// file outside the granted scope means a host process got the child's variables.
#[test]
fn loader_variables_reach_only_the_confined_child() {
    for backend in backends() {
        let t = tree();
        let source = format!(
            r#"fn main() {{
  let r = process.exec("sh", ["-c", "echo $LD_DEBUG"], {{"env": {{"LD_DEBUG": "files", "LD_DEBUG_OUTPUT": "{}"}}}})
  io.print(str.trim(r.stdout))
}}
"#,
            t.outside.join("ld").display()
        );
        let (stdout, stderr) = text(&run(&t.root, &["--process", backend], &source, &[]));
        let written: Vec<_> = std::fs::read_dir(&t.outside)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|n| n.to_string_lossy().starts_with("ld."))
            .collect();
        assert!(written.is_empty(), "{backend}: {written:?}");
        // The child's own loader writes to stdout around the echo.
        assert!(stdout.contains("files\n"), "{backend}: {stdout}{stderr}");
    }
}

/// A net grant is a grant of IP sockets, not of the host's local ones.
#[test]
fn a_child_with_a_net_grant_has_ip_sockets_and_no_local_ones() {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixDatagram, UnixListener};

    let t = tree();
    let path = t.outside.join("stream.sock");
    let by_path = UnixListener::bind(&path).unwrap();
    let name = format!("crush-737-{}", std::process::id());
    let addr = SocketAddr::from_abstract_name(name.as_bytes()).unwrap();
    let by_name = UnixListener::bind_addr(&addr).unwrap();
    by_path.set_nonblocking(true).unwrap();
    by_name.set_nonblocking(true).unwrap();
    let datagram_path = t.outside.join("datagram.sock");
    let datagram = UnixDatagram::bind(&datagram_path).unwrap();
    datagram.set_nonblocking(true).unwrap();

    let probe = format!(
        r#"import socket as s
def t(label, f):
    try:
        f()
        print(label, 'ok')
    except PermissionError:
        print(label, 'refused')
t('path', lambda: s.socket(s.AF_UNIX).connect('{path}'))
t('name', lambda: s.socket(s.AF_UNIX).connect(chr(0) + '{name}'))
t('datagram', lambda: s.socketpair(s.AF_UNIX, s.SOCK_DGRAM)[0].sendto(b'x', '{datagram}'))
t('pair', lambda: s.socketpair())
t('inet', lambda: s.socket(s.AF_INET))
t('inet6', lambda: s.socket(s.AF_INET6))
"#,
        path = path.display(),
        datagram = datagram_path.display(),
    );
    std::fs::write(t.root.join("probe.py"), probe).unwrap();
    // The dead branch declares `net.http_get`, which is the grant.
    let source = r#"fn main() {
  if str.len("") > 0 {
    let x = net.http_get("http://127.0.0.1:1")
  }
  let s = fs.exists("probe.py")
  let r = process.exec("python3", ["probe.py"])
  io.print(str.trim(r.stdout))
  io.print(r.stderr)
}
"#;
    for backend in backends() {
        let flags = [
            "--process",
            "--net",
            "--fs-read-only",
            "--fs-root",
            ".",
            backend,
        ];
        let (stdout, stderr) = text(&run(&t.root, &flags, source, &[]));
        assert_eq!(
            stdout.trim_end(),
            "path refused\nname refused\ndatagram refused\npair ok\ninet ok\ninet6 ok",
            "{backend}: {stderr}"
        );
        assert!(by_path.accept().is_err(), "{backend}: path reached");
        assert!(by_name.accept().is_err(), "{backend}: name reached");
        assert!(datagram.recv(&mut [0; 1]).is_err(), "{backend}: sent");
    }
}

#[test]
fn the_wall_clock_deadline_takes_the_whole_tree() {
    for backend in backends() {
        let t = tree();
        let source = "fn main() {\n  fs.write(\"mine\", \"x\")\n  \
             let r = process.exec(\"sh\", [\"-c\", \"(sleep 2; echo late > late) & sleep 30\"])\n}\n";
        let flags = [
            "--process",
            "--fs",
            "--fs-root",
            ".",
            "--max-wall-ms",
            "800",
            backend,
        ];
        let started = std::time::Instant::now();
        let out = run(&t.root, &flags, source, &[]);
        assert!(!out.status.success(), "{backend}");
        assert!(started.elapsed().as_secs() < 20, "{backend}");
        std::thread::sleep(std::time::Duration::from_millis(2500));
        assert!(!t.root.join("late").exists(), "{backend}: child survived");
    }
}

#[test]
fn with_no_backend_the_spawn_is_refused_unless_allowed() {
    let exec = "fn main() {\n  let r = process.exec(\"/bin/echo\", [\"ran\"])\n  \
                io.print(str.trim(r.stdout))\n}\n";
    let task = "fn main() {\n  let id = task.start(\"t\", \"/bin/true\")\n  io.print(\"ran\")\n}\n";
    let dir = tempfile::tempdir().unwrap();
    // bwrap with no bwrap on PATH, and the sandbox turned off.
    for mode in ["--os-sandbox=bwrap", "--os-sandbox=off"] {
        for (grant, source) in [("--process", exec), ("--task", task)] {
            let envs = [("PATH", "/nonexistent")];
            let out = run(dir.path(), &[grant, mode], source, &envs);
            let (stdout, stderr) = text(&out);
            assert!(!out.status.success(), "{mode} {grant}: {stdout}");
            assert!(!stdout.contains("ran"), "{mode} {grant}: {stdout}");
            assert!(
                stderr.contains("--os-sandbox") && stderr.contains("--allow-unsandboxed-exec"),
                "{mode} {grant}: {stderr}"
            );

            let flags = [grant, mode, "--allow-unsandboxed-exec"];
            let (stdout, stderr) = text(&run(dir.path(), &flags, source, &envs));
            assert_eq!(stdout, "ran\n", "{mode} {grant}: {stderr}");
        }
    }
}

/// Both engines that call host capabilities hand them the same grants, so the
/// child is confined alike.
#[test]
fn scheduler_and_portable_vm_confine_the_child_alike() {
    if backends().is_empty() {
        eprintln!("SKIP scheduler_and_portable_vm_confine_the_child_alike: no backend");
        return;
    }
    let t = tree();
    let inside = t.root.join("inside.txt");
    let secret = t.outside.join("secret.txt");
    let source = format!(
        r#"fn main() {{
  let s = fs.exists("inside.txt")
  let a = process.exec("cat", ["{}"])
  io.print(a.stdout)
  let b = process.exec("cat", ["{}"])
  io.print(b.exit_code == 0)
}}
"#,
        inside.display(),
        secret.display()
    );
    let program = compile_crush_source(&source).expect("compile");
    let caps = || {
        HostCapsBuilder::new()
            .process(true)
            .fs_read_only(true)
            .fs_root(t.root.to_string_lossy())
            .stdlib(true)
            .build()
    };
    let quotas = crush_vm::Quotas::default();
    let scheduled = crush_vm::run_with_caps(&program, &quotas, Some(&caps())).expect("scheduler");
    let mut vm = crush_vm::PortableVm::new(program);
    vm.set_host_caps(caps());
    let portable = vm.run().expect("PortableVm");
    assert_eq!(scheduled.output, "inside\nfalse\n");
    assert_eq!(portable.output, scheduled.output);
}
