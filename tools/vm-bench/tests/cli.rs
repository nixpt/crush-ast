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
