//! `crush-pkg check` counts every function of the package's own source, not
//! only what one entry function reaches (#618), and a dependency's functions
//! when the package reaches them (#617).

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn check(dir: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_crush-pkg"))
        .args(["check", "--message-format=json"])
        .current_dir(dir)
        .output()
        .expect("spawn crush-pkg")
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn package(root: &Path, name: &str, deps: &str, source: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("capsule.toml"),
        format!(
            "[capsule]\nname = \"{name}\"\nversion = \"0.1.0\"\nentry = \"src/lib.crush\"\n\
             language = \"crush\"\ncategory = \"library\"\n\n[capabilities]\nrequired = []\n{deps}"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("src/lib.crush"), source).unwrap();
    dir
}

/// `check` must fail, with an `E-CAPS` error naming `fs.write`.
fn assert_fs_write_finding(dir: &Path) {
    let out = check(dir);
    assert!(!out.status.success(), "check passed:\n{}", text(&out));
    let found = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .any(|v| {
            v["code"] == "E-CAPS"
                && v["level"] == "error"
                && v["message"].as_str().unwrap().contains("`fs.write`")
        });
    assert!(found, "no fs.write finding:\n{}", text(&out));
}

#[test]
fn every_pub_fn_of_a_library_without_main_counts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = package(
        tmp.path(),
        "nomain",
        "",
        "pub fn aa() {\n    return 1\n}\n\npub fn zz() {\n    return fs.write(\"a\", \"b\")\n}\n",
    );
    assert_fs_write_finding(&dir);
}

#[test]
fn an_exported_fn_that_main_never_calls_counts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = package(
        tmp.path(),
        "withmain",
        "",
        "fn main() {\n    io.print(\"hi\")\n}\n\n\
         pub fn exported() {\n    return fs.write(\"a\", \"b\")\n}\n",
    );
    assert_fs_write_finding(&dir);
}

/// A path dependency `store` that writes, used from a library's second
/// `pub fn` (#617).
fn lib_over_a_writing_dep(root: &Path, source: &str) -> PathBuf {
    package(
        root,
        "store",
        "",
        "pub fn store_write(p) {\n    return fs.write(p, \"x\")\n}\n",
    );
    package(
        root,
        "user",
        "\n[[dependencies]]\nname = \"store\"\npath = \"../store\"\n",
        source,
    )
}

#[test]
fn capability_used_through_an_imported_dependency_counts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = lib_over_a_writing_dep(
        tmp.path(),
        "import store\n\npub fn aa() {\n    return 1\n}\n\n\
         pub fn probe_write() {\n    return store.store_write(\"a\")\n}\n",
    );
    assert_fs_write_finding(&dir);
}

#[test]
fn capability_used_through_a_concatenated_dependency_counts() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = lib_over_a_writing_dep(
        tmp.path(),
        "pub fn aa() {\n    return 1\n}\n\n\
         pub fn probe_write() {\n    return store_write(\"a\")\n}\n",
    );
    assert_fs_write_finding(&dir);
}

#[test]
fn an_imported_dependency_fn_the_package_never_calls_does_not_count() {
    let tmp = tempfile::tempdir().unwrap();
    package(
        tmp.path(),
        "store",
        "",
        "pub fn store_name() {\n    return \"s\"\n}\n\n\
         pub fn store_write(p) {\n    return fs.write(p, \"x\")\n}\n",
    );
    let dir = package(
        tmp.path(),
        "user",
        "\n[[dependencies]]\nname = \"store\"\npath = \"../store\"\n",
        "import store\n\npub fn name() {\n    return store.store_name()\n}\n",
    );
    let out = check(&dir);
    assert!(out.status.success(), "check failed:\n{}", text(&out));
}
