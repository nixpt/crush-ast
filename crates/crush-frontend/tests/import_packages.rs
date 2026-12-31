//! Named package roots (`ImportOptions::packages`): how crush-pkg makes a
//! dependency importable by its name, without concatenating sources.

use std::path::{Path, PathBuf};

use crush_frontend::import_system::{ImportOptions, ImportPackage};

/// A fresh directory under the system temp dir holding `files`.
fn tree(tag: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("crush-import-pkg-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for (rel, src) in files {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, src).unwrap();
    }
    dir
}

fn pkg(name: &str, root: &Path, entry: &str) -> ImportPackage {
    ImportPackage {
        name: name.into(),
        root: root.to_path_buf(),
        entry: root.join(entry),
    }
}

fn opts(packages: Vec<ImportPackage>) -> ImportOptions {
    ImportOptions {
        packages,
        ..Default::default()
    }
}

#[test]
fn package_name_loads_its_entry_file_whatever_it_is_called() {
    let dir = tree(
        "entry",
        &[
            (
                "lib/src/lib.crush",
                "fn greet(n) {\n    return \"hi \" + n\n}\n",
            ),
            (
                "app/main.crush",
                "import mylib { greet }\nfn main() {\n    io.print(greet(\"x\"))\n}\n",
            ),
        ],
    );
    let program = crush_frontend::parse_file(
        &dir.join("app/main.crush"),
        &opts(vec![pkg("mylib", &dir.join("lib"), "src/lib.crush")]),
    )
    .expect("import through a package name");
    assert!(
        program.functions.contains_key("mylib::greet"),
        "{:?}",
        program.functions.keys()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dotted_import_resolves_inside_the_package_root() {
    let dir = tree(
        "dotted",
        &[
            ("lib/lib.crush", "fn a() {\n    return 1\n}\n"),
            ("lib/text/case.crush", "fn up(s) {\n    return s\n}\n"),
            (
                "app/main.crush",
                "import mylib.text.case as c\nfn main() {\n    io.print(c.up(\"x\"))\n}\n",
            ),
        ],
    );
    let program = crush_frontend::parse_file(
        &dir.join("app/main.crush"),
        &opts(vec![pkg("mylib", &dir.join("lib"), "lib.crush")]),
    )
    .expect("dotted package import");
    assert!(
        program.functions.contains_key("mylib::text::case::up"),
        "{:?}",
        program.functions.keys()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_package_wins_over_a_same_named_file_next_to_the_importer() {
    let dir = tree(
        "shadow",
        &[
            (
                "lib/real.crush",
                "fn which() {\n    return \"package\"\n}\n",
            ),
            (
                "app/mylib.crush",
                "fn which() {\n    return \"local file\"\n}\n",
            ),
            (
                "app/main.crush",
                "import mylib\nfn main() {\n    io.print(mylib.which())\n}\n",
            ),
        ],
    );
    let program = crush_frontend::parse_file(
        &dir.join("app/main.crush"),
        &opts(vec![pkg("mylib", &dir.join("lib"), "real.crush")]),
    )
    .unwrap();
    let f = &program.functions["mylib::which"];
    let file = f.meta.get("source_file").and_then(|v| v.as_str()).unwrap();
    assert!(file.ends_with("lib/real.crush"), "{file}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_file_inside_a_package_names_the_package() {
    let dir = tree(
        "missing",
        &[
            ("lib/lib.crush", "fn a() {\n    return 1\n}\n"),
            ("app/main.crush", "import mylib.nope\nfn main() {\n}\n"),
        ],
    );
    let err = crush_frontend::parse_file(
        &dir.join("app/main.crush"),
        &opts(vec![pkg("mylib", &dir.join("lib"), "lib.crush")]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("package `mylib`") && err.contains("nope.crush"),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn not_found_lists_the_importable_package_names() {
    let dir = tree(
        "notfound",
        &[
            ("lib/lib.crush", "fn a() {\n    return 1\n}\n"),
            ("app/main.crush", "import other\nfn main() {\n}\n"),
        ],
    );
    let err = crush_frontend::parse_file(
        &dir.join("app/main.crush"),
        &opts(vec![pkg("mylib", &dir.join("lib"), "lib.crush")]),
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("module not found") && err.contains("packages importable by name: mylib"),
        "{err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// CRUSH-801: files imported under one module path get distinct prefixes, and
/// the names stay readable to the CVM1 assembler, where `#` and `;` start a
/// comment (`util#2::one` used to be cut to `util`).
#[test]
fn files_sharing_a_module_path_get_distinct_assemblable_names() {
    let entry = "import util\nfn hi() {\n    return util.one()\n}\n";
    let util = "fn one() {\n    return 1\n}\nfn two() {\n    return 2\n}\n";
    let dir = tree(
        "same-path",
        &[
            ("a/lib.crush", entry),
            ("a/util.crush", util),
            ("b/lib.crush", entry),
            ("b/util.crush", util),
            ("c/lib.crush", entry),
            ("c/util.crush", util),
            (
                "app/main.crush",
                "import a\nimport b\nimport c\nfn main() {\n    io.print(a.hi() + b.hi() + c.hi())\n}\n",
            ),
        ],
    );
    let packages = ["a", "b", "c"]
        .map(|p| pkg(p, &dir.join(p), "lib.crush"))
        .to_vec();
    let program = crush_frontend::parse_file(&dir.join("app/main.crush"), &opts(packages)).unwrap();
    for (prefix, file) in [
        ("util", "a/util.crush"),
        ("util::2", "b/util.crush"),
        ("util::3", "c/util.crush"),
    ] {
        for f in ["one", "two"] {
            let func = &program.functions[&format!("{prefix}::{f}")];
            let source = func.meta["source_file"].as_str().unwrap();
            assert!(source.ends_with(file), "{prefix}::{f} is from {source}");
        }
    }
    let bad: Vec<_> = program
        .functions
        .keys()
        .filter(|n| n.contains(['#', ';']))
        .collect();
    assert!(bad.is_empty(), "{bad:?}");
    let _ = std::fs::remove_dir_all(&dir);
}
