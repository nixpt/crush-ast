//! Inline lowering of `@python` / `@javascript` blocks (CRUSH-272,
//! `PolyglotMode::Lower`): the block's body is lowered through its walker
//! into the program instead of running in `python3` / `node`.
//!
//! The bar is exact or loud. Every program of the walker's CPython corpus,
//! used as an `@python` block body, prints what the same block prints in
//! `python3` (`EXEC_LANG`: CPython's stdout, trimmed, #312) — on the
//! scheduler VM (native) and on the portable VM (the browser's) — without a
//! `polyglot.python` grant, since nothing is spawned. A construct the walker
//! can't lower fails compilation with the construct and the block's line.
#![cfg(all(feature = "polyglot-python", feature = "polyglot-javascript"))]

use std::path::{Path, PathBuf};

use crush_lang_sdk::compile::{CompileOptions, PolyglotMode, compile_crush_source_with};

const LOWER: CompileOptions = CompileOptions {
    polyglot: PolyglotMode::Lower,
};

fn compile(source: &str) -> anyhow::Result<crush_vm::Program> {
    compile_crush_source_with(source, &LOWER)
}

/// Run on both VMs, with no host capabilities at all (so no polyglot grant),
/// and require them to agree.
fn run(source: &str) -> Result<String, String> {
    let program = compile(source).map_err(|e| format!("compile: {e:#}"))?;
    let native = crush_vm::run_with_caps(&program, &crush_vm::Quotas::default(), None)
        .map(|r| r.output)
        .map_err(|e| format!("runtime: {e}"));
    let portable = crush_vm::portable_vm::PortableVm::new(program)
        .run()
        .map(|r| r.output)
        .map_err(|e| format!("runtime: {e}"));
    assert_eq!(
        native, portable,
        "scheduler and portable VMs disagree on:\n{source}"
    );
    native
}

/// `body` as a `@lang<arrow>` block in `main`, indented as an author would,
/// with Crush statements `before` and `after` it.
fn block(lang: &str, arrow: &str, before: &str, body: &str, after: &str) -> String {
    let indented: String = body.lines().map(|l| format!("        {l}\n")).collect();
    format!("fn main() {{\n{before}    @{lang}{arrow} {{\n{indented}    }}\n{after}}}\n")
}

fn corpus() -> Vec<PathBuf> {
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../crush-lang-python/tests/cpython_corpus");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("corpus dir")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "py"))
        .collect();
    files.sort();
    assert!(files.len() >= 23, "corpus shrank: {}", files.len());
    files
}

#[test]
fn cpython_corpus_as_python_blocks_matches_cpython() {
    let mut failures = Vec::new();
    for path in corpus() {
        let body = std::fs::read_to_string(&path).unwrap();
        // What the block prints in python3: CPython's stdout as EXEC_LANG
        // reduces it (trimmed, #312).
        let expected = crush_vm::block_capture::visible_text(
            &std::fs::read_to_string(path.with_extension("out")).unwrap(),
        );
        // An explicit output, so the implicit rule doesn't pick a function
        // (21_lambda's `double`) to marshal back — see
        // `a_function_output_is_loud`.
        let source = block(
            "python",
            " -> done",
            "",
            &format!("{body}done = True\n"),
            "",
        );
        match run(&source) {
            Ok(got) if got == expected => {}
            Ok(got) => failures.push(format!(
                "{}:\n  cpython: {expected:?}\n  lowered: {got:?}",
                path.display()
            )),
            Err(e) => failures.push(format!("{}: {e}", path.display())),
        }
    }
    assert!(
        failures.is_empty(),
        "{} block(s) diverge from CPython:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn compile_err(source: &str) -> String {
    match compile(source) {
        Ok(_) => panic!("expected a compile error for:\n{source}"),
        Err(e) => format!("{e:#}"),
    }
}

#[test]
fn inputs_and_outputs_marshal_through_lowering() {
    let src = block(
        "python",
        " -> (total, label, doubled)",
        "    let xs = [1, 2, 3]\n    let name = \"crush\"\n    let scale = 2.5\n    let cfg = {a: 10, b: 20}\n",
        "import math\ntotal = xs[0] + xs[1] + xs[2] + cfg[\"a\"]\nlabel = name.upper() + \"!\"\ndoubled = [x * scale for x in xs]\nprint(math.sqrt(16))",
        "    print(total)\n    print(label)\n    print(doubled)\n",
    );
    // The block's `print` is trimmed as EXEC_LANG trims it (#312): `crush-run
    // --polyglot` prints this program as `4.016` / `CRUSH!` / `[2.5, 5.0, 7.5]`.
    assert_eq!(run(&src).unwrap(), "4.016\nCRUSH!\n[2.5, 5.0, 7.5]\n");
}

#[test]
fn a_block_cannot_change_a_crush_variable_it_does_not_declare() {
    // `xs.append` changes the block's copy, not the Crush array; the block's
    // own `x` is its local, not the Crush `x` — as in a subprocess.
    let src = block(
        "python",
        " -> (n, y)",
        "    let xs = [1, 2]\n    let x = 1\n",
        "xs.append(3)\nn = len(xs)\nx = 99\ny = x + 1",
        "    print(len(xs))\n    print(n)\n    print(x)\n    print(y)\n",
    );
    assert_eq!(run(&src).unwrap(), "2\n3\n1\n100\n");
}

#[test]
fn a_declared_output_overwrites_its_crush_variable() {
    let src = block(
        "python",
        " -> r",
        "    let r = 0\n    let k = 3\n",
        "def add(v):\n    return v + k\nr = add(4)",
        "    print(r)\n",
    );
    assert_eq!(run(&src).unwrap(), "7\n");
}

#[test]
fn an_output_returned_twice_is_two_copies() {
    let src = block(
        "python",
        " -> (a, b)",
        "",
        "a = [1]\nb = a",
        "    a[0] = 5\n    print(a)\n    print(b)\n",
    );
    assert_eq!(run(&src).unwrap(), "[5]\n[1]\n");
}

#[test]
fn an_output_bound_only_conditionally_fails_at_run_time() {
    let src = block(
        "python",
        " -> r",
        "    let flag = false\n",
        "if flag:\n    r = 1",
        "    print(r)\n",
    );
    assert!(
        run(&src).is_err(),
        "an unbound output must not read as null"
    );
}

#[test]
fn a_function_output_is_loud() {
    // The implicit-output rule picks `f`: JSON can't carry a function, so the
    // subprocess fails on it, and so does the lowered block.
    let src = block("python", "", "", "f = lambda v: v + 1\nprint(f(1))", "");
    let e = run(&src).unwrap_err();
    assert!(e.contains("`f`") && e.contains("function"), "{e}");
}

#[test]
fn a_construct_the_walker_cannot_lower_is_a_compile_error_naming_it_and_the_line() {
    for (body, construct) in [
        ("class Point:\n    pass", "class definitions"),
        (
            "for a, b in [[1, 2]]:\n    pass",
            "for loop target must be a name",
        ),
        ("print(math.pi)", "module attribute `math.pi`"),
        (
            "print(math.trunc(2.5))",
            "`trunc` is not supported by the walker yet",
        ),
        ("with open('f') as fh:\n    pass", "with statements"),
        ("return 1", "`return` outside a function"),
        ("import json as j", "`import json as j`"),
        ("from math import floor", "`import from math import"),
        ("x = math.floor(2.5)", "`math.floor()` is not supported yet"),
        ("print((1, 2))", "tuples are not supported yet"),
        (
            "print(sum([1, 2]))",
            "`sum` is not supported by the walker yet",
        ),
        ("print(str(1))", "`str` is not supported by the walker yet"),
        ("def f():\n    return 1, 2", "tuples are not supported yet"),
    ] {
        let e = compile_err(&block("python", "", "    let z = 1\n", body, ""));
        assert!(e.contains(construct), "{body:?}: {e}");
        assert!(
            e.contains("line 3") && e.contains("@python"),
            "{body:?}: {e}"
        );
        assert!(
            e.contains("not as CPython") && e.contains("--polyglot"),
            "{body:?}: {e}"
        );
    }
}

#[test]
fn a_block_cannot_call_a_crush_function() {
    let src = "fn helper(x) {\n    return x + 1\n}\nfn main() {\n    @python -> r {\n        r = helper(1)\n    }\n    print(r)\n}\n";
    let e = compile_err(src);
    assert!(
        e.contains("`helper`") && e.contains("Crush function"),
        "{e}"
    );
}

/// CRUSH-193: it used to be refused, as a position the pass didn't reach. It
/// is lowered like any other (see `polyglot_block_positions.rs`), and fails
/// like any other: an error in it is not for the Crush `try` to catch.
#[test]
fn a_block_inside_try_is_lowered_not_spawned() {
    let block = |body: &str| {
        format!(
            "fn main() {{\n    try {{\n        @python {{\n            {body}\n        }}\n    }} catch e {{\n        print(e)\n    }}\n}}\n"
        )
    };
    assert_eq!(run(&block("print(1)")).unwrap(), "1");
    assert_eq!(
        run(&block("raise ValueError(\"x\")")).unwrap_err(),
        "runtime: @python block raised a runtime error: (at .crush line 3) ValueError: x"
    );
}

#[test]
fn a_lowered_program_needs_no_polyglot_grant() {
    let src = block(
        "python",
        " -> r",
        "    let n = 4\n",
        "r = n * n",
        "    print(r)\n",
    );
    let program = compile(&src).unwrap();
    let used = crush_lang_sdk::effects::used_by(&program).unwrap();
    assert!(!used.iter().any(|c| c.starts_with("polyglot.")), "{used:?}");
    assert!(
        crush_lang_sdk::effects::missing_grants(&program, Some(&crush_vm::HostCaps::new()))
            .unwrap()
            .is_empty()
    );
    // The default stays a subprocess behind the grant.
    let exec = crush_lang_sdk::compile::compile_crush_source(&src).unwrap();
    assert!(
        crush_lang_sdk::effects::used_by(&exec)
            .unwrap()
            .contains("polyglot.python")
    );
}

#[test]
fn other_languages_are_left_to_exec_lang() {
    let src = "fn main() {\n    @bash {\n        echo hi\n    }\n}\n";
    let program = compile(src).unwrap();
    assert!(
        crush_lang_sdk::effects::used_by(&program)
            .unwrap()
            .contains("polyglot.bash")
    );
}

#[test]
fn javascript_blocks_lower_with_closures_and_outputs() {
    let src = block(
        "javascript",
        " -> out",
        "    let n = 4\n",
        "const xs = [];\nfor (let i = 0; i < n; i++) { xs.push(i * i); }\nfunction sum(a) { let t = 0; for (const v of a) { t += v; } return t + n; }\nlet out = sum(xs);\nconsole.log(\"js\", out, xs);",
        "    print(out)\n",
    );
    // As `crush-run --polyglot` prints it (node's output trimmed, #312).
    assert_eq!(run(&src).unwrap(), "js 18 [ 0, 1, 4, 9 ]18\n");
}

#[test]
fn a_javascript_construct_the_walker_cannot_lower_names_the_crush_line() {
    let src = block(
        "javascript",
        "",
        "    let z = 1\n",
        "let a = 1;\nclass A { static { } }",
        "",
    );
    let e = compile_err(&src);
    assert!(
        e.contains("@javascript") && e.contains("line 3") && e.contains("a class"),
        "{e}"
    );
    assert!(e.contains("not as Node"), "{e}");
    // Where the walker knows the construct's position, that `.crush` line too.
    // (Plain `a?.c` lowers since CRUSH-289; a chain through a call
    // still refuses, with the chain's position.)
    let src = block(
        "javascript",
        "",
        "    let z = 1\n",
        "let a = 1;\nlet b = f()?.c;",
        "",
    );
    let e = compile_err(&src);
    assert!(e.contains("line 3:") && e.contains("at line 5"), "{e}");
}

#[test]
fn javascript_top_level_return_is_a_syntax_error() {
    let e = compile_err(&block("javascript", "", "", "return 1;", ""));
    assert!(e.contains("syntax error"), "{e}");
}

/// The JS walker's node corpus, each program as a `@javascript` block body,
/// run with the stdlib (ambient, as in the corpus's own harness). Every
/// program must print exactly what node printed or fail loudly — never print
/// something else. The JS walker's own harness keeps the list of which are
/// loud; here the count of exact ones guards against the lowering losing any.
#[test]
fn node_corpus_as_javascript_blocks_is_exact_or_loud() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crush-lang-js/tests/node_corpus");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("corpus dir")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "js"))
        .collect();
    files.sort();
    let caps = crush_lang_sdk::HostCapsBuilder::new().stdlib(true).build();
    let quotas = crush_vm::Quotas {
        max_steps: 10_000_000,
        ..Default::default()
    };
    let (mut exact, mut loud, mut silent) = (Vec::new(), Vec::new(), Vec::new());
    for path in &files {
        let body = std::fs::read_to_string(path).unwrap();
        // As for the CPython corpus: node's stdout as EXEC_LANG reduces it.
        let expected = crush_vm::block_capture::visible_text(
            &std::fs::read_to_string(path.with_extension("out")).unwrap(),
        );
        let name = path.file_stem().unwrap().to_string_lossy().into_owned();
        // An explicit output, as for the CPython corpus.
        let source = block(
            "javascript",
            " -> done",
            "",
            &format!("{body}\nlet done = 1;\n"),
            "",
        );
        let got = compile(&source)
            .and_then(|p| Ok(crush_vm::run_with_caps(&p, &quotas, Some(&caps))?.output));
        match got {
            Ok(out) if out == expected => exact.push(name),
            Ok(out) => silent.push(format!(
                "{name}:\n  node:    {expected:?}\n  lowered: {out:?}"
            )),
            Err(e) => loud.push(format!(
                "{name}: {}",
                format!("{e:#}").lines().next().unwrap_or("")
            )),
        }
    }
    eprintln!(
        "node corpus as @javascript blocks: {} exact, {} loud",
        exact.len(),
        loud.len()
    );
    for l in &loud {
        eprintln!("  loud {l}");
    }
    assert!(silent.is_empty(), "silently wrong:\n{}", silent.join("\n"));
    assert!(
        exact.len() >= MIN_EXACT_JS,
        "only {} exact (expected >= {MIN_EXACT_JS}): {exact:?}",
        exact.len()
    );
}

/// Exact node-corpus programs as `@javascript` blocks: every program the boa
/// lowering runs exactly. The Crush lexer captures comment quotes correctly
/// (crush-ast#616 — five programs used to be false-loud here, dying with
/// `Unterminated string` on a `'` inside a comment before the lowering ran).
const MIN_EXACT_JS: usize = 87;

/// Run a lowered script on both VMs (stdlib registered, as the JS corpus's
/// own harness does) and require them to agree.
fn run_script(lang: &str, source: &str) -> Result<String, String> {
    let program = crush_lang_sdk::compile::compile_lowered_script(lang, source)
        .map_err(|e| format!("compile: {e:#}"))?;
    let caps = crush_lang_sdk::HostCapsBuilder::new().stdlib(true).build();
    let quotas = crush_vm::Quotas {
        max_steps: 10_000_000,
        ..Default::default()
    };
    let native = crush_vm::run_with_caps(&program, &quotas, Some(&caps))
        .map(|r| r.output)
        .map_err(|e| format!("runtime: {e}"));
    let mut vm = crush_vm::portable_vm::PortableVm::new(program);
    vm.set_quotas(quotas);
    vm.set_host_caps(caps);
    let portable = vm
        .run()
        .map(|r| r.output)
        .map_err(|e| format!("runtime: {e}"));
    assert_eq!(
        native, portable,
        "scheduler and portable VMs disagree on:\n{source}"
    );
    native
}

#[test]
fn cpython_corpus_as_lowered_scripts_matches_cpython() {
    let mut failures = Vec::new();
    for path in corpus() {
        let source = std::fs::read_to_string(&path).unwrap();
        let expected = std::fs::read_to_string(path.with_extension("out")).unwrap();
        match run_script("py", &source) {
            Ok(got) if got == expected => {}
            Ok(got) => failures.push(format!(
                "{}:\n  cpython: {expected:?}\n  lowered: {got:?}",
                path.display()
            )),
            Err(e) => failures.push(format!("{}: {e}", path.display())),
        }
    }
    assert!(
        failures.is_empty(),
        "{} script(s) diverge from CPython:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn node_corpus_as_lowered_scripts_is_exact_or_loud() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../crush-lang-js/tests/node_corpus");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("corpus dir")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "js"))
        .collect();
    files.sort();
    let (mut exact, mut silent) = (0, Vec::new());
    for path in &files {
        let source = std::fs::read_to_string(path).unwrap();
        let expected = std::fs::read_to_string(path.with_extension("out")).unwrap();
        match run_script("js", &source) {
            Ok(out) if out == expected => exact += 1,
            Ok(out) => silent.push(format!(
                "{}:\n  node:    {expected:?}\n  lowered: {out:?}",
                path.display()
            )),
            Err(_) => {}
        }
    }
    assert!(silent.is_empty(), "silently wrong:\n{}", silent.join("\n"));
    // The boa lowering's own count on this corpus.
    assert!(exact >= 81, "only {exact} exact");
}

#[test]
fn a_lowered_script_refuses_what_the_walker_cannot_lower() {
    for (lang, source, construct) in [
        (
            "py",
            "x = (1, 2)\nprint(x)\n",
            "tuples are not supported yet",
        ),
        (
            "py",
            "print(sum([1, 2]))\n",
            "`sum` is not supported by the walker yet",
        ),
        ("py", "class A:\n    pass\n", "class definitions"),
        ("js", "class A { static { } }\n", "a class"),
    ] {
        let e = format!(
            "{:#}",
            crush_lang_sdk::compile::compile_lowered_script(lang, source).unwrap_err()
        );
        assert!(
            e.contains(construct) && e.contains("runs as Crush"),
            "{source:?}: {e}"
        );
    }
}

/// #312: a lowered block prints what the same block prints under `EXEC_LANG`
/// (`crush-run --polyglot`): its output trimmed, with no trailing newline.
#[test]
fn a_blocks_output_is_trimmed_as_exec_lang_trims_it() {
    let py = block(
        "python",
        "",
        "    print(\"one\")\n",
        "print(\"two\")",
        "    print(\"three\")\n",
    );
    assert_eq!(run(&py).unwrap(), "one\ntwothree\n");
    let js = block(
        "javascript",
        "",
        "    print(\"one\")\n",
        "console.log(\"two\");",
        "    print(\"three\")\n",
    );
    assert_eq!(run(&js).unwrap(), "one\ntwothree\n");
    // Leading and trailing whitespace go too; inner lines stay.
    let lines = block(
        "python",
        "",
        "",
        "print()\nprint(\"  a\")\nprint(\"b\")\nprint()",
        "    print(\"!\")\n",
    );
    assert_eq!(run(&lines).unwrap(), "a\nb!\n");
}

/// #312: the held output is not streamed before the block ends, so a host
/// reading the stream (crush-web) sees what the final output says.
#[test]
fn a_blocks_output_is_not_streamed_untrimmed() {
    let src = block(
        "python",
        "",
        "    print(\"one\")\n",
        "print(\"two\")",
        "    print(\"three\")\n",
    );
    let program = compile(&src).unwrap();
    let mut streamed = String::new();
    let result = crush_vm::vm::run_with_caps_streaming(
        &program,
        &crush_vm::Quotas::default(),
        None,
        &mut |part| streamed.push_str(part),
    )
    .unwrap();
    assert_eq!(streamed, "one\ntwothree\n");
    assert_eq!(result.output, streamed);
}

/// #312: a block that raises fails as a failing `EXEC_LANG` block does: the
/// same error, naming the `.crush` line, fatal even inside a Crush `try`, and
/// what it printed before raising is dropped.
#[test]
fn a_block_that_raises_fails_like_exec_lang() {
    let src = "fn f() {\n    print(\"a\")\n    @python {\n        print(\"partial\")\n        raise ValueError(\"x\")\n    }\n    print(\"not reached\")\n}\nfn main() {\n    try {\n        f()\n    } catch e {\n        print(\"caught\")\n    }\n}\n";
    assert_eq!(
        run(src).unwrap_err(),
        "runtime: @python block raised a runtime error: (at .crush line 3) ValueError: x"
    );
    let program = compile(src).unwrap();
    let mut streamed = String::new();
    let _ = crush_vm::vm::run_with_caps_streaming(
        &program,
        &crush_vm::Quotas::default(),
        None,
        &mut |part| streamed.push_str(part),
    );
    assert_eq!(streamed, "a\n", "the block's partial output is dropped");
}

/// #312: a refusal names what the author wrote, not the walker intrinsic it
/// lowers to (`x in y` was reported as `__crush_contains__`).
#[test]
fn an_unlowered_operator_is_named_as_written() {
    let src = block("python", " -> r", "", "r = 2 in [1, 2]", "    print(r)\n");
    let e = compile_err(&src);
    assert!(
        e.contains("the `in` operator (`x in y`) is not supported"),
        "{e}"
    );
    assert!(!e.contains("__crush_contains__"), "{e}");
}

/// #312: a throw caught inside the block stays inside it.
#[test]
fn a_throw_caught_inside_the_block_is_not_a_failure() {
    let src = block(
        "python",
        "",
        "",
        "try:\n    raise ValueError(\"x\")\nexcept ValueError:\n    print(\"handled\")\nprint(\"on\")",
        "    print(\"!\")\n",
    );
    assert_eq!(run(&src).unwrap(), "handled\non!\n");
}

/// V3b (#522): a lowered block, and every helper its lowering makes, is owned
/// by the package of the function it stands in. Without that a block inside
/// another package's function would run as the root package's code.
#[test]
fn a_lowered_block_takes_the_package_of_its_function() {
    let src = "fn work(n) {\n    @python -> r {\n        def twice(v):\n            return v * 2\n        r = twice(n)\n    }\n    return r\n}\nfn main() {\n    io.print(work(3))\n}\n";
    let mut program = crush_frontend::parse_source(src).unwrap();
    program
        .functions
        .get_mut("work")
        .unwrap()
        .meta
        .insert("package".to_string(), serde_json::json!("pkg:x"));
    let (casm, _) = crush_lang_sdk::compile::compile_cast_to_casm(program, &LOWER).unwrap();
    let cosm = casm.cosm.as_ref().expect("owners");
    let blocks: Vec<&String> = casm
        .functions
        .keys()
        .filter(|f| f.starts_with("__crush_python_block_"))
        .collect();
    assert!(!blocks.is_empty(), "{:?}", casm.functions.keys());
    // Everything but `main` comes from `work`: the block, whatever helpers
    // its lowering made, and whatever compiling them lifted.
    for f in casm.functions.keys().filter(|f| *f != "main") {
        assert_eq!(cosm.function_package(f), Some("pkg:x"), "{f}");
    }
    assert_eq!(cosm.function_package("work"), Some("pkg:x"));
    assert_eq!(cosm.function_package("main"), None);

    // In the root package, nothing is recorded.
    let (casm, _) = crush_lang_sdk::compile::compile_cast_to_casm(
        crush_frontend::parse_source(src).unwrap(),
        &LOWER,
    )
    .unwrap();
    assert!(casm.cosm.is_none(), "{:?}", casm.cosm);
}
