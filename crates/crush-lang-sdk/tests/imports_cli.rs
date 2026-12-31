//! Source-level imports (CRUSH-110), run through the real binaries: every
//! case writes two or more `.crush` files to a temp dir and runs `crush-run`
//! (or `crushc` / `crush-repl`) on them, with stdin closed.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn bin(name: &str) -> PathBuf {
    match name {
        "crush-run" => PathBuf::from(env!("CARGO_BIN_EXE_crush-run")),
        "crushc" => PathBuf::from(env!("CARGO_BIN_EXE_crushc")),
        "crush-repl" => PathBuf::from(env!("CARGO_BIN_EXE_crush-repl")),
        other => panic!("no binary {other}"),
    }
}

/// Write `files` (relative path → source) under a fresh temp dir.
fn tree(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (rel, src) in files {
        let path = dir.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, src).unwrap();
    }
    dir
}

/// `crush-run run <file> <args…>` in `dir`, stdin closed, no `CRUSH_PATH`.
fn run_in(dir: &Path, args: &[&str]) -> Output {
    run_env(dir, args, None)
}

fn run_env(dir: &Path, args: &[&str], crush_path: Option<&str>) -> Output {
    let mut cmd = Command::new(bin("crush-run"));
    cmd.arg("run")
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::null())
        .env_remove("CRUSH_PATH");
    if let Some(p) = crush_path {
        cmd.env("CRUSH_PATH", p);
    }
    cmd.output().unwrap()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// The program printed `expected` (its lines, ignoring the step summary) and
/// exited 0.
fn assert_prints(o: &Output, expected: &[&str]) {
    assert!(
        o.status.success(),
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status,
        stdout(o),
        stderr(o)
    );
    let lines: Vec<String> = stdout(o)
        .lines()
        .filter(|l| !l.starts_with("[steps="))
        .map(str::to_string)
        .collect();
    assert_eq!(lines, expected, "stderr: {}", stderr(o));
}

/// The compile failed (exit 1) and stderr contains every needle.
fn assert_fails(o: &Output, needles: &[&str]) {
    assert_eq!(
        o.status.code(),
        Some(1),
        "stdout: {}\nstderr: {}",
        stdout(o),
        stderr(o)
    );
    let err = stderr(o);
    for n in needles {
        assert!(err.contains(n), "stderr lacks {n:?}:\n{err}");
    }
}

const HELPERS: &str = "fn double(x) { return __twice(x) }\n\
                       fn __twice(x) { return x * 2 }\n\
                       fn greet(n) { return \"hi \" + n }\n\
                       fn main() { io.print(\"helpers main ran\") }\n";

#[test]
fn qualified_call() {
    let d = tree(&[
        ("helpers.crush", HELPERS),
        (
            "main.crush",
            "import helpers\nfn main() { io.print(helpers.double(21)) }\n",
        ),
    ]);
    assert_prints(&run_in(d.path(), &["main.crush"]), &["42"]);
}

#[test]
fn selective_call() {
    let d = tree(&[
        ("helpers.crush", HELPERS),
        (
            "main.crush",
            "import helpers { double, greet }\nio.print(double(5))\nio.print(greet(\"ann\"))\n",
        ),
    ]);
    assert_prints(&run_in(d.path(), &["main.crush"]), &["10", "hi ann"]);
}

#[test]
fn alias_of_dotted_path() {
    let d = tree(&[
        (
            "util/strings.crush",
            "fn title(s) { return \"[\" + s + \"]\" }\n",
        ),
        (
            "main.crush",
            "import util.strings as s\nio.print(s.title(\"x\"))\n",
        ),
    ]);
    assert_prints(&run_in(d.path(), &["main.crush"]), &["[x]"]);
}

#[test]
fn dotted_path_without_alias_binds_its_last_segment() {
    let d = tree(&[
        (
            "util/strings.crush",
            "fn title(s) { return \"[\" + s + \"]\" }\n",
        ),
        (
            "main.crush",
            "import util.strings\nio.print(strings.title(\"y\"))\n",
        ),
    ]);
    assert_prints(&run_in(d.path(), &["main.crush"]), &["[y]"]);
}

#[test]
fn same_function_name_in_two_modules() {
    let d = tree(&[
        ("a.crush", "fn name() { return \"a\" }\n"),
        ("b.crush", "fn name() { return \"b\" }\n"),
        (
            "main.crush",
            "import a\nimport b\nfn name() { return \"local\" }\nio.print(a.name() + b.name() + name())\n",
        ),
    ]);
    assert_prints(&run_in(d.path(), &["main.crush"]), &["ablocal"]);
}

#[test]
fn selective_collision_with_another_selective_import_is_an_error() {
    let d = tree(&[
        ("a.crush", "fn f() { return 1 }\n"),
        ("b.crush", "fn f() { return 2 }\n"),
        (
            "main.crush",
            "import a { f }\nimport b { f }\nio.print(f())\n",
        ),
    ]);
    assert_fails(
        &run_in(d.path(), &["main.crush"]),
        &[
            "main.crush:2:1",
            "`import b { f }` collides with `import a { f }` (line 1)",
        ],
    );
}

#[test]
fn selective_collision_with_a_local_function_is_an_error() {
    let d = tree(&[
        ("helpers.crush", HELPERS),
        (
            "main.crush",
            "import helpers { double }\nfn double(x) { return x }\nio.print(double(1))\n",
        ),
    ]);
    assert_fails(
        &run_in(d.path(), &["main.crush"]),
        &[
            "main.crush:1:1",
            "`import helpers { double }` collides with `fn double` (line 2)",
        ],
    );
}

#[test]
fn module_calls_its_own_helpers_unqualified() {
    // `double` calls `__twice` bare; a local of the same name shadows it.
    let d = tree(&[
        (
            "m.crush",
            "fn __twice(x) { return x * 2 }\n\
             fn double(x) { return __twice(x) }\n\
             fn shadow(__twice) { return __twice + 1 }\n",
        ),
        (
            "main.crush",
            "import m as m { double }\nio.print(double(4))\nio.print(m.shadow(4))\n",
        ),
    ]);
    assert_prints(&run_in(d.path(), &["main.crush"]), &["8", "5"]);
}

#[test]
fn diamond_imports_load_one_copy() {
    let d = tree(&[
        ("base.crush", "fn base() { return 7 }\n"),
        (
            "left.crush",
            "import base\nfn left() { return base.base() }\n",
        ),
        (
            "right.crush",
            "import base { base }\nfn right() { return base() + 1 }\n",
        ),
        (
            "top.crush",
            "import left\nimport right\nio.print(left.left() + right.right())\n",
        ),
    ]);
    assert_prints(&run_in(d.path(), &["top.crush"]), &["15"]);
    let casm = Command::new(bin("crushc"))
        .args(["top.crush", "--emit", "cvms", "-o", "-"])
        .current_dir(d.path())
        .output()
        .unwrap();
    assert!(casm.status.success(), "{}", stderr(&casm));
    let text = stdout(&casm);
    assert_eq!(text.matches(".func base::base").count(), 1, "{text}");
}

#[test]
fn import_cycle_is_an_error_showing_the_cycle() {
    let d = tree(&[
        ("ca.crush", "import cb\nfn a() { return 1 }\n"),
        ("cb.crush", "import ca\nfn b() { return 2 }\n"),
        ("main.crush", "import ca\nio.print(1)\n"),
    ]);
    assert_fails(
        &run_in(d.path(), &["main.crush"]),
        &[
            "cb.crush:1:1",
            "import cycle: ca.crush → cb.crush → ca.crush",
        ],
    );
}

#[test]
fn module_not_found_lists_every_directory_searched() {
    let d = tree(&[
        ("main.crush", "import nosuch.thing\nio.print(1)\n"),
        ("lib/.keep", ""),
    ]);
    let o = run_env(
        d.path(),
        &["main.crush", "-L", "lib"],
        Some("/nonexistent-crush-path"),
    );
    assert_fails(
        &o,
        &[
            "main.crush:1:1",
            "module not found — no nosuch/thing.crush in any of:",
            "  . (",
            "  lib (",
            "  /nonexistent-crush-path (does not exist)",
        ],
    );
}

#[test]
fn lib_path_and_crush_path_are_searched_in_order() {
    let d = tree(&[
        ("ext1/shared.crush", "fn who() { return \"ext1\" }\n"),
        ("ext2/shared.crush", "fn who() { return \"ext2\" }\n"),
        (
            "ext2/only2.crush",
            "fn bye() { return \"via CRUSH_PATH\" }\n",
        ),
        (
            "main.crush",
            "import shared\nimport only2 { bye }\nio.print(shared.who())\nio.print(bye())\n",
        ),
    ]);
    // -L comes before CRUSH_PATH: ext1's `shared` wins.
    let o = run_env(d.path(), &["main.crush", "-L", "ext1"], Some("ext2"));
    assert_prints(&o, &["ext1", "via CRUSH_PATH"]);
    // CRUSH_PATH alone.
    let o = run_env(d.path(), &["main.crush"], Some("ext2"));
    assert_prints(&o, &["ext2", "via CRUSH_PATH"]);
    // crushc takes -L too.
    let o = Command::new(bin("crushc"))
        .args(["main.crush", "-L", "ext1", "-L", "ext2", "-o", "out.cvm1"])
        .current_dir(d.path())
        .env_remove("CRUSH_PATH")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", stderr(&o));
    assert_prints(
        &run_in(d.path(), &["out.cvm1"]),
        &["ext1", "via CRUSH_PATH"],
    );
}

#[test]
fn imported_main_is_ignored() {
    let d = tree(&[
        ("helpers.crush", HELPERS),
        (
            "main.crush",
            "import helpers\nio.print(helpers.greet(\"z\"))\n",
        ),
    ]);
    let o = run_in(d.path(), &["main.crush"]);
    assert_prints(&o, &["hi z"]);
    assert!(!stdout(&o).contains("helpers main ran"));
}

#[test]
fn top_level_statement_in_a_module_is_rejected() {
    let d = tree(&[
        ("m.crush", "fn ok() { return 1 }\nio.print(\"init\")\n"),
        ("main.crush", "import m\nio.print(m.ok())\n"),
    ]);
    assert_fails(
        &run_in(d.path(), &["main.crush"]),
        &[
            "m.crush:2:",
            "a top-level statement in imported module `m`",
            "no init code",
        ],
    );
    let d = tree(&[
        ("m.crush", "fn ok() { return 1 }\nlet x = 5\n"),
        ("main.crush", "import m\nio.print(m.ok())\n"),
    ]);
    assert_fails(
        &run_in(d.path(), &["main.crush"]),
        &["m.crush:2:", "a top-level `let`"],
    );
}

#[test]
fn error_inside_an_imported_file_names_that_file_and_line() {
    let d = tree(&[
        (
            "errmod.crush",
            "fn fine() { return 1 }\nfn broken(x) {\n    return x + undefined_thing\n}\n",
        ),
        ("main.crush", "import errmod\nio.print(errmod.broken(1))\n"),
    ]);
    assert_fails(
        &run_in(d.path(), &["main.crush"]),
        &["errmod.crush:3:16: Undefined variable: undefined_thing"],
    );
    // The JSON record carries the module's file, not the compiled one.
    let o = Command::new(bin("crushc"))
        .args(["main.crush", "--message-format", "json"])
        .current_dir(d.path())
        .output()
        .unwrap();
    let err = stderr(&o);
    assert!(
        err.contains(r#""file":"errmod.crush","line":3,"col":16"#),
        "{err}"
    );
    // A syntax error in the module: E-IM01 in the module's file.
    let d = tree(&[
        ("bad.crush", "fn ok() { return 1 }\nfn broken( {\n"),
        ("main.crush", "import bad\nio.print(bad.ok())\n"),
    ]);
    let o = Command::new(bin("crushc"))
        .args(["main.crush", "--message-format", "json"])
        .current_dir(d.path())
        .output()
        .unwrap();
    let err = stderr(&o);
    assert!(
        err.contains(r#""code":"E-IM01","level":"error","file":"bad.crush","line":2"#),
        "{err}"
    );
}

#[test]
fn unknown_qualified_name_is_an_error() {
    let d = tree(&[
        ("helpers.crush", HELPERS),
        ("main.crush", "import helpers\nio.print(helpers.nope(1))\n"),
    ]);
    assert_fails(
        &run_in(d.path(), &["main.crush"]),
        &[
            "main.crush:2:",
            "`helpers.nope`: module `helpers`",
            "defines no function `nope` (it defines: double, greet)",
        ],
    );
}

#[test]
fn capability_check_sees_imported_code_by_reachability() {
    let fsmod = "fn reach() { return fs.read(\"x.txt\") }\n\
                 fn unused() { return fs.write(\"y\", \"z\") }\n\
                 fn plain() { return 1 }\n";
    let d = tree(&[
        ("fsmod.crush", fsmod),
        ("reach.crush", "import fsmod\nio.print(fsmod.reach())\n"),
        ("unreach.crush", "import fsmod\nio.print(fsmod.plain())\n"),
    ]);
    let o = run_in(d.path(), &["reach.crush"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stderr(&o).contains("--fs-read-only: fs.read"), "{}", stderr(&o));
    assert!(
        !stderr(&o).contains("fs.write"),
        "unreachable fs.write must not be required: {}",
        stderr(&o)
    );
    assert_prints(&run_in(d.path(), &["unreach.crush"]), &["1"]);
}

#[test]
fn external_and_mcp_imports_are_refused_at_compile_time() {
    let d = tree(&[
        (
            "http.crush",
            "import @http \"https://example.com/x.json\" as data\nio.print(1)\n",
        ),
        (
            "mcp.crush",
            "use @mcp \"https://mcp.example\" { \"t\" } as m\nio.print(1)\n",
        ),
    ]);
    for (file, needle) in [
        (
            "http.crush",
            "`import @http \"https://example.com/x.json\"` is not supported yet",
        ),
        (
            "mcp.crush",
            "`use @mcp \"https://mcp.example\"` is not supported yet",
        ),
    ] {
        let o = Command::new(bin("crushc"))
            .args([file, "--check"])
            .current_dir(d.path())
            .output()
            .unwrap();
        assert_eq!(o.status.code(), Some(1), "{file}: {}", stderr(&o));
        assert!(stderr(&o).contains(needle), "{file}: {}", stderr(&o));
        // Nothing reaches the VM: no output from the program.
        let o = run_in(d.path(), &[file]);
        assert_fails(&o, &[needle]);
        assert!(stdout(&o).is_empty());
    }
}

#[test]
fn struct_and_impl_in_a_module() {
    let d = tree(&[
        (
            "geo.crush",
            "struct Point { x: int, y: int }\n\
             impl Point {\n    fn norm2(self) { return __sq(self.x) + __sq(self.y) }\n}\n\
             fn __sq(v) { return v * v }\n\
             fn origin() { return Point { x: 3, y: 4 } }\n",
        ),
        (
            "main.crush",
            "import geo\nlet p = geo.origin()\nio.print(p.norm2())\n",
        ),
    ]);
    assert_prints(&run_in(d.path(), &["main.crush"]), &["25"]);
}

/// A facet-shaped library (flat public functions plus `__`-prefixed helpers,
/// reading `sys.args()` and exiting 2 on a bad flag) used both ways.
#[test]
fn argparse_style_library_selective_and_qualified() {
    let lib = "fn __has(xs, v) {\n    for x in xs { if x == v { return true } }\n    return false\n}\n\
               fn cli_help(spec) { return \"Usage: \" + spec.name + \" [--help]\" }\n\
               fn cli_parse(spec) {\n    let argv = sys.args()\n    if __has(argv, \"--help\") {\n        io.print(cli_help(spec))\n        sys.exit(0)\n    }\n    for a in argv {\n        if a != \"--ok\" {\n            io.print(\"unknown option \" + a)\n            sys.exit(2)\n        }\n    }\n    return { ok: true }\n}\n";
    let d = tree(&[
        ("cli.crush", lib),
        (
            "sel.crush",
            "import cli { cli_parse, cli_help }\nlet a = cli_parse({ name: \"demo\" })\nio.print(\"parsed\")\n",
        ),
        (
            "qual.crush",
            "import cli\nlet a = cli.cli_parse({ name: \"demo\" })\nio.print(\"parsed\")\n",
        ),
    ]);
    for file in ["sel.crush", "qual.crush"] {
        let o = run_in(d.path(), &[file, "--", "--help"]);
        assert_eq!(o.status.code(), Some(0), "{file}: {}", stderr(&o));
        assert!(
            stdout(&o).contains("Usage: demo [--help]"),
            "{file}: {}",
            stdout(&o)
        );
        let o = run_in(d.path(), &[file, "--", "--bogus"]);
        assert_eq!(o.status.code(), Some(2), "{file}: {}", stderr(&o));
        assert!(
            stdout(&o).contains("unknown option --bogus"),
            "{file}: {}",
            stdout(&o)
        );
        assert_prints(&run_in(d.path(), &[file, "--", "--ok"]), &["parsed"]);
    }
}

#[test]
fn repl_keeps_imports_across_lines() {
    let d = tree(&[("helpers.crush", HELPERS)]);
    let mut child = Command::new(bin("crush-repl"))
        .current_dir(d.path())
        .env_remove("CRUSH_PATH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write as _;
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"import helpers\nhelpers.double(4)\nimport helpers { greet }\ngreet(\"r\")\n")
        .unwrap();
    let o = child.wait_with_output().unwrap();
    // Results go to stderr, the prompt to stdout; check both.
    let out = stdout(&o) + &stderr(&o);
    assert!(out.contains("=> 8"), "{out}");
    assert!(out.contains("=> hi r"), "{out}");
    assert!(
        !out.contains("helpers::"),
        "imported functions are not listed as defined: {out}"
    );
}

// ---- placement (#535): an import is only legal at the top level of a file ----

const GEOM: &str = "fn area(w, h) { return w * h }\n";

/// The compile failed with exactly this located error.
fn assert_refused(o: &Output, located: &str) {
    assert_fails(o, &[located]);
}

#[test]
fn import_inside_fn_main_is_refused() {
    let d = tree(&[
        ("geom.crush", GEOM),
        (
            "main.crush",
            "fn main() { import geom  print(geom.area(1, 2)) }\n",
        ),
    ]);
    assert_refused(
        &run_in(d.path(), &["main.crush"]),
        "main.crush:1:13: `import` inside `fn main`: imports go at the top level of a file",
    );
}

#[test]
fn import_inside_fn_main_is_refused_for_every_form() {
    for (line, import) in [
        (2, "import geom { area }"),
        (2, "import geom as g"),
        (2, "import geom"),
    ] {
        let d = tree(&[
            ("geom.crush", GEOM),
            (
                "main.crush",
                &format!("fn main() {{\n    {import}\n    print(1)\n}}\n"),
            ),
        ]);
        assert_refused(
            &run_in(d.path(), &["main.crush"]),
            &format!(
                "main.crush:{line}:5: `import` inside `fn main`: imports go at the top level \
                 of a file"
            ),
        );
    }
}

#[test]
fn import_inside_async_fn_main_is_refused() {
    let d = tree(&[
        ("geom.crush", GEOM),
        ("main.crush", "async fn main() { import geom }\n"),
    ]);
    assert_refused(
        &run_in(d.path(), &["main.crush"]),
        "main.crush:1:19: `import` inside `fn main`: imports go at the top level of a file",
    );
}

#[test]
fn import_inside_fn_main_is_refused_even_next_to_top_level_statements() {
    let d = tree(&[
        ("geom.crush", GEOM),
        (
            "main.crush",
            "import geom\nprint(geom.area(3, 2))\nfn main() {\n    import geom as g\n}\n",
        ),
    ]);
    assert_refused(
        &run_in(d.path(), &["main.crush"]),
        "main.crush:4:5: `import` inside `fn main`: imports go at the top level of a file",
    );
}

#[test]
fn import_inside_another_function_is_refused_with_the_same_text() {
    let d = tree(&[
        ("geom.crush", GEOM),
        (
            "main.crush",
            "fn f() { import geom\n return 1 }\nfn main() { print(f()) }\n",
        ),
    ]);
    assert_refused(
        &run_in(d.path(), &["main.crush"]),
        "main.crush:1:10: `import` inside `fn f`: imports go at the top level of a file",
    );
}

#[test]
fn top_level_import_then_fn_main_still_works() {
    let d = tree(&[
        ("geom.crush", GEOM),
        (
            "main.crush",
            "import geom\nfn main() { print(geom.area(1, 2)) }\n",
        ),
        (
            "both.crush",
            "import geom\nfn main() { print(geom.area(3, 2)) }\nprint(\"top\")\n",
        ),
    ]);
    assert_prints(&run_in(d.path(), &["main.crush"]), &["2"]);
    assert_prints(&run_in(d.path(), &["both.crush"]), &["top", "6"]);
}

#[test]
fn import_inside_fn_main_of_an_imported_module_is_refused() {
    let d = tree(&[
        ("geom.crush", GEOM),
        (
            "mid.crush",
            "fn id(x) { return x }\nfn main() { import geom\n print(1) }\n",
        ),
        ("main.crush", "import mid\nprint(mid.id(1))\n"),
    ]);
    assert_refused(
        &run_in(d.path(), &["main.crush"]),
        "mid.crush:2:13: `import` inside `fn main`: imports go at the top level of a file",
    );
}

#[test]
fn import_inside_a_function_of_an_imported_module_is_refused_with_the_same_text() {
    let d = tree(&[
        ("geom.crush", GEOM),
        ("mid.crush", "fn id(x) { import geom\n return x }\n"),
        ("main.crush", "import mid\nprint(mid.id(1))\n"),
    ]);
    assert_refused(
        &run_in(d.path(), &["main.crush"]),
        "mid.crush:1:12: `import` inside `fn id`: imports go at the top level of a file",
    );
}

#[test]
fn import_inside_a_block_stays_refused() {
    let d = tree(&[
        ("geom.crush", GEOM),
        ("blk.crush", "if true { import geom }\nprint(1)\n"),
        (
            "blk_in_main.crush",
            "fn main() { if true { import geom }\n print(1) }\n",
        ),
    ]);
    for f in ["blk.crush", "blk_in_main.crush"] {
        assert_fails(
            &run_in(d.path(), &[f]),
            &[
                "`import geom` was not resolved",
                "imports go at the top level of a file",
            ],
        );
    }
}

/// V1 (#519): a cross-package use of a name that is not `pub` is the warning
/// `W-VIS01` on stderr; the program still runs and its stdout is what it was
/// before visibility existed. A module with no `pub` gets one `N-VIS01` note.
#[test]
fn visibility_findings_go_to_stderr_and_change_no_output() {
    let d = tree(&[
        (
            "lib/geo.crush",
            "pub fn area(w, h) { return w * h }\nfn helper(x) { return x + 1 }\n",
        ),
        ("old/legacy.crush", "fn twice(x) { return x * 2 }\n"),
        (
            "main.crush",
            "import geo\nimport legacy\nfn main() {\n    io.print(geo.area(2, 3))\n    io.print(geo.helper(1))\n    io.print(legacy.twice(4))\n    io.print(legacy.twice(5))\n}\n",
        ),
    ]);
    let o = run_in(d.path(), &["main.crush", "-L", "lib", "-L", "old"]);
    assert_prints(&o, &["6", "2", "8", "10"]);
    let err = stderr(&o);
    assert_eq!(err.matches("[W-VIS01]").count(), 1, "{err}");
    assert!(err.contains("`helper` is not `pub`"), "{err}");
    assert_eq!(
        err.matches("[N-VIS01]").count(),
        1,
        "one note per module: {err}"
    );
    assert!(!stdout(&o).contains("VIS"), "findings never reach stdout");

    // NDJSON: the note keeps level "note".
    let o = Command::new(bin("crushc"))
        .args([
            "main.crush",
            "-L",
            "lib",
            "-L",
            "old",
            "--message-format",
            "json",
        ])
        .args(["-o", "out.cvm1"])
        .current_dir(d.path())
        .env_remove("CRUSH_PATH")
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", stderr(&o));
    let err = stderr(&o);
    assert!(
        err.contains(r#"{"code":"W-VIS01","level":"warning""#),
        "{err}"
    );
    assert!(err.contains(r#"{"code":"N-VIS01","level":"note""#), "{err}");

    // --deny-warnings fails on the warning ...
    let deny = |main: &str| {
        Command::new(bin("crushc"))
            .args([
                main,
                "-L",
                "lib",
                "-L",
                "old",
                "--deny-warnings",
                "-o",
                "out.cvm1",
            ])
            .current_dir(d.path())
            .env_remove("CRUSH_PATH")
            .output()
            .unwrap()
    };
    assert_eq!(deny("main.crush").status.code(), Some(1));
    // ... and not on a note alone.
    std::fs::write(
        d.path().join("only_legacy.crush"),
        "import legacy\nfn main() {\n    io.print(legacy.twice(4))\n}\n",
    )
    .unwrap();
    let o = deny("only_legacy.crush");
    assert!(
        o.status.success(),
        "a note never fails a build: {}",
        stderr(&o)
    );
    assert!(stderr(&o).contains("[N-VIS01]"), "{}", stderr(&o));
}

/// V1 (#519): `pub fn __x` is `W-VIS02` through `crushc`, and
/// `--deny-warnings` fails on it.
#[test]
fn pub_dunder_is_w_vis02_on_the_cli_and_denied() {
    let d = tree(&[(
        "main.crush",
        "pub fn __leak() { return 1 }\nfn main() {\n    io.print(__leak())\n}\n",
    )]);
    let crushc = |extra: &[&str]| {
        Command::new(bin("crushc"))
            .args(["main.crush", "-o", "out.cvm1"])
            .args(extra)
            .current_dir(d.path())
            .env_remove("CRUSH_PATH")
            .output()
            .unwrap()
    };
    let o = crushc(&[]);
    assert!(
        o.status.success(),
        "a warning, not an error: {}",
        stderr(&o)
    );
    assert!(stderr(&o).contains("[W-VIS02]"), "{}", stderr(&o));
    assert!(stderr(&o).contains("`pub fn __leak`"), "{}", stderr(&o));
    let o = crushc(&["--deny-warnings"]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert_prints(&run_in(d.path(), &["main.crush"]), &["1"]);
}

/// #634: a `let` in one closure or block hid an imported function of the same
/// name everywhere else in the function (`Undefined function: positional`).
#[test]
fn a_local_hides_an_imported_function_only_in_its_own_block() {
    let dir = tree(&[
        ("lib.crush", "pub fn positional(s, n) { return s + n }\n"),
        ("geo.crush", "pub fn area(w) { return w * w }\n"),
        (
            "main.crush",
            r#"import lib { positional }
import geo
fn run(f) { f() }
fn method(positional) { return positional }
fn main() {
    run(|| { let positional = 5; print(positional) })
    run(|| { print(positional("a", "b")) })
    if true { let positional = 6; print(positional) }
    for positional in [7] { print(positional) }
    match 8 { positional => { print(positional) } }
    try { throw 9 } catch positional { print(positional) }
    print(positional("c", "d"))
    if true { let geo = {area: 1}; print(geo.area) }
    print(geo.area(3))
    print(method(10))
}
"#,
        ),
    ]);
    assert_prints(
        &run_in(dir.path(), &["main.crush"]),
        &["5", "ab", "6", "7", "8", "9", "cd", "1", "9", "10"],
    );
}

/// CRUSH-801: two `util.crush` files, each imported as `util` by the module
/// next to it, failed with `duplicate function "util"`. Each caller must reach
/// its own file, through a plain call, a function value and a closure, and the
/// emitted assembly must run the same.
#[test]
fn two_files_under_one_module_path_keep_their_own_functions() {
    let entry = "import util\n\
                 fn hi() {\n\
                     let f = util.two\n\
                     return util.one() + f() + util.three(\"c\")\n\
                 }\n";
    let util = |tag: &str| {
        format!(
            "fn one() {{ return \"{tag}1\" }}\n\
             fn two() {{ return \"{tag}2\" }}\n\
             fn three(s) {{\n    let g = |x| x + s + \"{tag}3\"\n    return g(\"-\")\n}}\n"
        )
    };
    let (x_util, y_util) = (util("x"), util("y"));
    let d = tree(&[
        ("x/x.crush", entry),
        ("x/util.crush", &x_util),
        ("y/y.crush", entry),
        ("y/util.crush", &y_util),
        (
            "main.crush",
            "import x.x as x\nimport y.y as y\n\
             fn main() {\n    io.print(x.hi())\n    io.print(y.hi())\n}\n",
        ),
    ]);
    let expected = ["x1x2-cx3", "y1y2-cy3"];
    assert_prints(&run_in(d.path(), &["main.crush"]), &expected);

    let emit = Command::new(bin("crushc"))
        .args(["--emit", "cvms", "main.crush"])
        .current_dir(d.path())
        .stdin(Stdio::null())
        .env_remove("CRUSH_PATH")
        .output()
        .unwrap();
    assert!(emit.status.success(), "{}", stderr(&emit));
    let asm = std::fs::read_to_string(d.path().join("main.cvms")).unwrap();
    assert!(asm.contains(".func util::2::one"), "{asm}");
    assert_prints(&run_in(d.path(), &["main.cvms"]), &expected);
}
