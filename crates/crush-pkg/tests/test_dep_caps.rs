//! Per-dependency capability limits, stage 2: `crush-pkg check` reports what
//! each dependency's own code uses against the limit the root capsule gives
//! it (`caps` on a `[[dependencies]]` line, root `[[grants]]` for deeper
//! ones). Warnings only: nothing is enforced yet, so every check here still
//! passes.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn crush_pkg(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_crush-pkg"))
        .args(args)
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

/// The `E-CAPS` warnings in `out` (json mode), as messages.
fn warnings(out: &Output) -> Vec<String> {
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["code"] == "E-CAPS" && v["level"] == "warning")
        .map(|v| v["message"].as_str().unwrap().to_string())
        .collect()
}

fn package(root: &Path, name: &str, extra_toml: &str, source: &str) -> PathBuf {
    let dir = root.join(name);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("capsule.toml"),
        format!(
            "[capsule]\nname = \"{name}\"\nversion = \"0.1.0\"\nentry = \"src/main.crush\"\nlanguage = \"crush\"\n{extra_toml}"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("src/main.crush"), source).unwrap();
    dir
}

/// `reader` reads a file; `app` imports it and passes it a closure.
fn app(root: &Path, reader_caps: &str) -> PathBuf {
    package(
        root,
        "reader",
        "[capabilities]\nrequired = [\"fs.cat\"]\n",
        "pub fn load(path) {\n    return fs.cat(path)\n}\n\npub fn apply(f) {\n    return f(\"HOME\")\n}\n",
    );
    package(
        root,
        "app",
        &format!(
            "[capabilities]\nrequired = [\"fs.cat\", \"env.get\"]\n\n[[dependencies]]\nname = \"reader\"\npath = \"../reader\"\n{reader_caps}"
        ),
        "import reader\n\nfn main() {\n    io.print(reader.load(\"notes.txt\"))\n    io.print(reader.apply(|k| => env.get(k)))\n}\n",
    )
}

#[test]
fn a_dependency_without_caps_is_warned_and_still_passes() {
    let tmp = tempfile::tempdir().unwrap();
    let app = app(tmp.path(), "");
    let out = crush_pkg(&app, &["--message-format", "json", "check"]);
    assert!(
        out.status.success(),
        "stage 2 must not fail:\n{}",
        text(&out)
    );
    let w = warnings(&out);
    assert!(
        w.iter()
            .any(|m| m.contains("dependency `reader` uses \"fs.cat\"")
                && m.contains("no capabilities")),
        "{w:?}"
    );
    // The root closure reads the env: that is the root's use, not reader's.
    assert!(!w.iter().any(|m| m.contains("env.get")), "{w:?}");
}

#[test]
fn a_dependency_within_its_caps_is_clean_and_listed() {
    let tmp = tempfile::tempdir().unwrap();
    let app = app(tmp.path(), "caps = [\"fs.cat\"]\n");
    let out = crush_pkg(&app, &["check"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    assert!(!all.contains("warning:"), "{all}");
    assert!(all.contains("reader: uses fs.cat; limit: fs.cat"), "{all}");
    assert!(all.contains("(this package): uses env.get"), "{all}");
}

#[test]
fn a_dependency_outside_its_caps_is_warned_with_the_fix() {
    let tmp = tempfile::tempdir().unwrap();
    let app = app(tmp.path(), "caps = [\"env\"]\n");
    let out = crush_pkg(&app, &["check"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    assert!(
        all.contains("which its limit doesn't cover")
            && all.contains("add caps = [\"fs.cat\"] to `reader`'s [[dependencies]] entry"),
        "{all}"
    );
}

/// app → mid → leaf; leaf reads the env.
fn chain(root: &Path, app_extra: &str) -> PathBuf {
    package(
        root,
        "leaf",
        "",
        "pub fn home() {\n    return env.get(\"HOME\")\n}\n",
    );
    package(
        root,
        "mid",
        "[[dependencies]]\nname = \"leaf\"\npath = \"../leaf\"\ncaps = [\"env\"]\n\n[[grants]]\nvia = [\"leaf\", \"x\"]\ncaps = [\"fs\"]\n",
        "import leaf\n\npub fn where() {\n    return leaf.home()\n}\n",
    );
    package(
        root,
        "app",
        &format!(
            "[capabilities]\nrequired = [\"env.get\"]\n\n[[dependencies]]\nname = \"mid\"\npath = \"../mid\"\n{app_extra}"
        ),
        "import mid\n\nfn main() {\n    io.print(mid.where())\n}\n",
    )
}

#[test]
fn a_deeper_dependency_needs_a_root_grant() {
    let tmp = tempfile::tempdir().unwrap();
    let app = chain(tmp.path(), "");
    let out = crush_pkg(&app, &["check"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    // mid's own `caps` for leaf doesn't count: only the root's do.
    assert!(
        all.contains("dependency `leaf` uses \"env.get\"")
            && all.contains("add [[grants]] via = [\"mid\", \"leaf\"] caps = [\"env.get\"]"),
        "{all}"
    );
}

#[test]
fn a_root_grant_covers_a_deeper_dependency() {
    let tmp = tempfile::tempdir().unwrap();
    let app = chain(
        tmp.path(),
        "\n[[grants]]\nvia = [\"mid\", \"leaf\"]\ncaps = [\"env.get\"]\n",
    );
    let out = crush_pkg(&app, &["check"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    assert!(!all.contains("warning:"), "{all}");
    assert!(all.contains("leaf: uses env.get; limit: env.get"), "{all}");
}

#[test]
fn grants_that_dont_fit_the_graph_are_warned() {
    let tmp = tempfile::tempdir().unwrap();
    let app = chain(
        tmp.path(),
        "\n[[grants]]\nvia = [\"leaf\"]\ncaps = [\"env\"]\n\n[[grants]]\nvia = [\"nope\", \"leaf\"]\ncaps = [\"env\"]\n",
    );
    let out = crush_pkg(&app, &["check"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    assert!(
        all.contains("names `leaf` alone, a direct dependency"),
        "{all}"
    );
    assert!(
        all.contains("is not a dependency chain of this package"),
        "{all}"
    );
}

#[test]
fn a_program_without_dependencies_reports_as_before() {
    let tmp = tempfile::tempdir().unwrap();
    let solo = package(
        tmp.path(),
        "solo",
        "[capabilities]\nrequired = [\"fs.cat\"]\n",
        "fn main() {\n    io.print(fs.cat(\"x\"))\n}\n",
    );
    let out = crush_pkg(&solo, &["check"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    assert!(!all.contains("by package"), "{all}");
    assert!(!all.contains("warning:"), "{all}");
}

#[test]
fn a_method_of_a_dependency_kind_counts_for_the_dependency() {
    let tmp = tempfile::tempdir().unwrap();
    package(
        tmp.path(),
        "lib",
        "",
        "pub struct Box { path: string }\n\nimpl Box {\n    fn read(self) {\n        return fs.cat(self.path)\n    }\n}\n\npub fn make(p) {\n    return Box { path: p }\n}\n",
    );
    let app = package(
        tmp.path(),
        "app",
        "[capabilities]\nrequired = [\"fs.cat\"]\n\n[[dependencies]]\nname = \"lib\"\npath = \"../lib\"\n",
        "import lib\n\nfn main() {\n    let b = lib.make(\"x\")\n    io.print(b.read())\n}\n",
    );
    let out = crush_pkg(&app, &["check"]);
    let all = text(&out);
    assert!(out.status.success(), "{all}");
    assert!(all.contains("lib: uses fs.cat; limit: none given"), "{all}");
}
