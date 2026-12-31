//! `crush-run --version` prints the package version, so a packaged build can
//! say which release it is (docs/termux.md, known issue "No --version").

use std::process::Command;

#[test]
fn version_flag_prints_the_package_version() {
    let bin = option_env!("CARGO_BIN_EXE_crush-run").unwrap_or("crush-run");
    let out = Command::new(bin).arg("--version").output().unwrap();
    assert!(out.status.success(), "exit: {:?}", out.status);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        stdout.trim(),
        format!("crush-run {}", env!("CARGO_PKG_VERSION"))
    );
}
