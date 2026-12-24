//! ES module linking on the boa lowering (CRUSH-686): a file and everything it
//! imports become one program, and it prints what `node` prints.
//!
//! Each `tests/module_corpus/<name>/main.js` is run through
//! [`crush_lang_js::lower::link_file`] on the scheduler and the portable VM and
//! compared byte for byte with `main.out`, produced by `node main.js`.

#![cfg(feature = "js-boa")]

use std::path::{Path, PathBuf};

use crush_lang_js::lower::{Unsupported, link_file};

fn run(entry: &Path, portable: bool) -> Result<String, String> {
    let cast = link_file(entry).map_err(|e| format!("{e:#}"))?;
    let casm = crush_frontend::compiler::Compiler::new()
        .compile(cast)
        .map_err(|e| e.to_string())?;
    let program = crush_lang_sdk::compile::casm_to_vm(&casm).map_err(|e| e.to_string())?;
    let limits = crush_vm::Quotas::default();
    if portable {
        let mut vm = crush_vm::PortableVm::new(program);
        vm.set_quotas(limits);
        vm.run()
    } else {
        crush_vm::run_with_caps(&program, &limits, None)
    }
    .map(|r| r.output)
    .map_err(|e| e.to_string())
}

#[test]
fn module_corpus_matches_node() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/module_corpus");
    let mut names: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    names.sort();
    assert!(names.len() >= 6, "{names:?}");
    for case in names {
        let expected = std::fs::read_to_string(case.join("main.out")).unwrap();
        for portable in [false, true] {
            assert_eq!(
                run(&case.join("main.js"), portable).as_deref(),
                Ok(expected.as_str()),
                "{} (portable: {portable})",
                case.display()
            );
        }
    }
}

/// A module graph written to a directory of its own.
struct Files(PathBuf);

impl Files {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("crush_js_link_{}_{name}", std::process::id()));
        for (path, text) in files {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Files(dir)
    }

    fn main(&self) -> PathBuf {
        self.0.join("main.js")
    }

    fn error(&self) -> String {
        format!("{:#}", link_file(&self.main()).unwrap_err())
    }
}

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn an_import_that_cannot_be_linked_is_refused_by_name() {
    let a = (
        "a.js",
        "export class A {} export let n = 1; export function f() {}",
    );
    for (name, main, needles) in [
        (
            "bare",
            "import * as THREE from 'three';",
            &["`three`", "no host module"][..],
        ),
        ("noext", "import { A } from './a';", &["`./a`", "extension"]),
        (
            "json",
            "import t from './t.json';",
            &["`./t.json`", "only `.js`"],
        ),
        (
            "missing",
            "import { A } from './gone.js';",
            &["main.js", "cannot load `./gone.js`"],
        ),
        (
            "noexport",
            "import { B } from './a.js';",
            &["`B`", "`./a.js` does not export", "A, f, n"],
        ),
        (
            "nodefault",
            "import D from './a.js';",
            &["`default`", "does not export"],
        ),
        (
            "nomember",
            "import * as S from './a.js'; S.gone();",
            &["`gone`", "does not export"],
        ),
        (
            "nsvalue",
            "import * as S from './a.js'; console.log(S);",
            &["anything but `ns.name`", "`S`"],
        ),
        (
            "nsassign",
            "import * as S from './a.js'; S.n = 2;",
            &["anything but `ns.name`"],
        ),
        (
            "nsshadow",
            "import * as S from './a.js'; function g(S) { return S.n; }",
            &["declaring a name again", "`S`"],
        ),
        (
            "assign",
            "import { n } from './a.js'; n = 2;",
            &["assigning to `n`, which is imported"],
        ),
        (
            "update",
            "import { n } from './a.js'; function g() { n++; }",
            &["assigning to `n`, which is imported"],
        ),
        (
            "nonew",
            "import { A } from './a.js'; A();",
            &["calling the class `A` without `new`"],
        ),
        (
            "reexport",
            "export { gone } from './a.js';",
            &["`gone`", "does not export"],
        ),
    ] {
        let files = Files::new(name, &[a, ("main.js", main)]);
        let err = files.error();
        for needle in needles {
            assert!(err.contains(needle), "{name}: no `{needle}` in: {err}");
        }
    }
}

#[test]
fn a_cycle_is_refused_and_shown() {
    let files = Files::new(
        "cycle",
        &[
            ("main.js", "import './a.js';"),
            ("a.js", "import './b.js';"),
            ("b.js", "import './a.js';"),
        ],
    );
    let err = files.error();
    assert!(
        err.contains("import cycle") && err.contains("a.js → ") && err.contains("b.js → "),
        "{err}"
    );
}

/// A refusal names the file it is in, not only the line, and stays a typed
/// [`Unsupported`].
#[test]
fn an_error_in_an_imported_file_names_the_file() {
    let files = Files::new(
        "where",
        &[
            ("main.js", "import { f } from './lib/a.js';\nf();"),
            ("lib/a.js", "export function f() {\n  return /x/;\n}"),
        ],
    );
    let err = link_file(&files.main()).unwrap_err();
    let shown = format!("{err:#}");
    assert!(
        shown.contains("a.js: a regular expression") && shown.contains("line 2"),
        "{shown}"
    );
    assert!(err.chain().any(|e| e.is::<Unsupported>()));

    let files = Files::new(
        "syntax",
        &[("main.js", "import './a.js';"), ("a.js", "let = ;")],
    );
    assert!(files.error().contains("a.js: "));
}

/// Two `export *` of different bindings under one name leave the name out, as
/// in JS; the same binding by two routes doesn't.
#[test]
fn a_name_from_two_stars() {
    let stars = [
        ("one.js", "export const x = 1; export const only = 'one';"),
        ("two.js", "export const x = 2;"),
        ("via.js", "export * from './one.js';"),
    ];
    let mut files = stars.to_vec();
    files.push((
        "all.js",
        "export * from './one.js'; export * from './two.js';",
    ));
    files.push(("main.js", "import { x } from './all.js';"));
    let err = Files::new("star_clash", &files).error();
    assert!(
        err.contains("`x`") && err.contains("it exports: only"),
        "{err}"
    );

    let mut files = stars.to_vec();
    files.push((
        "all.js",
        "export * from './one.js'; export * from './via.js';",
    ));
    files.push((
        "main.js",
        "import { x, only } from './all.js'; console.log(x, only);",
    ));
    let files = Files::new("star_same", &files);
    assert_eq!(run(&files.main(), false).as_deref(), Ok("1 one\n"));
}

/// What a module proves about an exported binding holds where it is imported:
/// an instance's methods, a `Map`'s operations, a function's defaults.
#[test]
fn an_imported_binding_keeps_what_its_module_knows() {
    let files = Files::new(
        "known",
        &[
            (
                "a.js",
                "export class P { constructor(n) { this.n = n; } up(by = 5) { this.n = this.n + by; return this.n; } }
                 export const hero = new P(1);
                 export const table = new Map();
                 table.set('k', 'v');
                 export const twice = x => x * 2;",
            ),
            (
                "main.js",
                "import { hero, table, twice } from './a.js';
                 console.log(hero.up(), hero.up(1), table.get('k'), twice(4));",
            ),
        ],
    );
    assert_eq!(run(&files.main(), false).as_deref(), Ok("6 7 v 8\n"));
}

/// Calls and `new` find a top-level function or a class by name, in this file
/// or another, so giving the name a new value is refused, not ignored. A
/// parameter or local of the same name is its own variable.
#[test]
fn a_function_or_class_name_cannot_be_reassigned() {
    for (name, a, what) in [
        (
            "fn",
            "export function f() { return 1; } f = () => 2;",
            "`f`, a function",
        ),
        (
            "fn_later",
            "export function f() { return 1; } export function set() { f = () => 2; }",
            "`f`, a function",
        ),
        (
            "class",
            "class A {} A = 5; export default A;",
            "`A`, a class",
        ),
        (
            "class_in_fn",
            "export class A {} export function set() { A = 5; }",
            "`A`, a class",
        ),
    ] {
        let files = Files::new(name, &[("main.js", "import './a.js';"), ("a.js", a)]);
        let err = files.error();
        assert!(
            err.contains(&format!("assigning to {what}")),
            "{name}: {err}"
        );
    }
    let files = Files::new(
        "shadow",
        &[(
            "main.js",
            "function f() { return 1; } class A {}
             function g(f) { f = f + 3; let A = f; A = A + 1; return A; }
             console.log(g(1), f());",
        )],
    );
    assert_eq!(run(&files.main(), false).as_deref(), Ok("5 1\n"));
}
