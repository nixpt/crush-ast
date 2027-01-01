//! CRUSH-193: a `@python` / `@javascript` block takes its inputs in and gives
//! its outputs back wherever it stands: inside `try`, a lambda, a `match` arm,
//! a method. It used to be left alone there, so its output was an "Undefined
//! variable", or its change of a Crush variable was lost.
//!
//! Every program runs both ways: in the real interpreter (`crush-run
//! --polyglot`) and lowered inline (`PolyglotMode::Lower`).
#![cfg(all(feature = "polyglot-python", feature = "polyglot-javascript"))]

use std::process::{Command, Stdio};

use crush_lang_sdk::compile::{CompileOptions, PolyglotMode, compile_crush_source_with};

/// stdout and stderr of `crush-run run --polyglot`.
fn exec(name: &str, source: &str) -> (String, String) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(format!("{name}.crush"));
    std::fs::write(&path, source).expect("write");
    let bin = option_env!("CARGO_BIN_EXE_crush-run").unwrap_or("crush-run");
    let out = Command::new(bin)
        .args(["run", "--polyglot"])
        .arg(&path)
        .stdin(Stdio::null())
        .output()
        .expect("spawn crush-run");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn lowered(source: &str) -> Result<String, String> {
    let options = CompileOptions {
        polyglot: PolyglotMode::Lower,
    };
    let program = compile_crush_source_with(source, &options).map_err(|e| format!("{e:#}"))?;
    crush_vm::run_with_caps(&program, &crush_vm::Quotas::default(), None)
        .map(|r| r.output)
        .map_err(|e| e.to_string())
}

#[track_caller]
fn assert_both(name: &str, source: &str, want: &str) {
    let (stdout, stderr) = exec(name, source);
    assert_eq!(
        stdout, want,
        "{name}, real interpreter:\n{source}\n{stderr}"
    );
    assert_eq!(
        lowered(source).as_deref(),
        Ok(want),
        "{name}, lowered:\n{source}"
    );
}

#[test]
fn a_block_marshals_in_every_body() {
    for (name, source, want) in [
        (
            "try",
            "let n = 5\ntry {\n  @python -> m { m = n * 2 }\n  print(m)\n} catch e { }\n",
            "10\n",
        ),
        (
            "try_updates_an_outer_variable",
            "let n = 5\ntry {\n  @python { n = n * 2 }\n} catch e { }\nprint(n)\n",
            "10\n",
        ),
        (
            "catch_sees_the_error_variable",
            "let n = 5\ntry { throw \"boom\" } catch e {\n  @python -> m { m = [e.upper(), n] }\n  print(m)\n}\n",
            "[BOOM, 5]\n",
        ),
        (
            "try_in_a_loop",
            "let n = 5\nwhile n > 3 {\n  try { @python -> n { n -= 1 } } catch e { }\n}\nprint(n)\n",
            "3\n",
        ),
        (
            "javascript_in_try",
            "let n = 5\ntry {\n  @javascript -> m { let m = n * 2 }\n  print(m)\n} catch e { }\n",
            "10\n",
        ),
        (
            "lambda",
            "let f = |x| {\n  @python -> m { m = x * 2 }\n  return m\n}\nprint(f(4))\n",
            "8\n",
        ),
        (
            "lambda_reads_an_outer_variable",
            "let n = 5\nlet f = |x| {\n  @python -> m { m = x * n }\n  return m\n}\nn = 6\nprint(f(4))\n",
            "24\n",
        ),
        (
            "lambda_changes_an_outer_variable",
            "let n = 5\nlet f = |x| {\n  @python -> n { n = x * n }\n  return 0\n}\nf(4)\nprint(n)\n",
            "20\n",
        ),
        (
            "nested_lambdas",
            "let n = 2\nlet f = |x| {\n  let g = |y| {\n    @python -> m { m = x * y * n }\n    return m\n  }\n  return g(3)\n}\nprint(f(4))\n",
            "24\n",
        ),
        (
            "lambda_reads_a_blocks_output",
            "@python -> m { m = 3 }\nlet f = |x| x + m\n@python -> m { m = m + 1 }\nprint(f(4))\n",
            "8\n",
        ),
        (
            "scope",
            "let n = 5\nscope {\n  @python -> m { m = n * 2 }\n  print(m)\n}\n",
            "10\n",
        ),
        (
            "match_arm_with_a_binding",
            "match 7 {\n  k => {\n    @python -> m { m = k * 2 }\n    print(m)\n  }\n}\n",
            "14\n",
        ),
        (
            "match_in_an_argument",
            "let n = 5\nprint(match n {\n  5 => {\n    @python -> m { m = n * 2 }\n    m\n  }\n  _ => 0\n})\n",
            "10\n",
        ),
        (
            "method",
            "struct S { v }\nimpl S {\n  fn go(self, k) {\n    @python -> m { m = k * 2 }\n    return m\n  }\n}\nlet s = S { v: 1 }\nprint(s.go(4))\n",
            "8\n",
        ),
        (
            "trait_method",
            "struct S { v }\ntrait T {\n  fn go(self, k) {\n    @python -> m { m = k * 3 }\n    return m\n  }\n}\nimpl T for S { }\nlet s = S { v: 1 }\nprint(s.go(4))\n",
            "12\n",
        ),
        (
            "member_call_on_an_output",
            "@python -> xs { xs = [1] }\nxs.push(2)\nprint(xs)\n",
            "[1, 2]\n",
        ),
    ] {
        assert_both(name, source, want);
    }
}

/// `use @lang` at the top of the file reaches the blocks there too.
#[test]
fn a_use_import_reaches_methods_and_try() {
    assert_both(
        "use_lang",
        "use @lang python \"math\"\nstruct S { v }\nimpl S {\n  fn go(self) {\n    @python -> m { m = math.sqrt(4) }\n    return m\n  }\n}\nlet s = S { v: 1 }\nprint(s.go())\ntry {\n  @python -> k { k = math.sqrt(9) }\n  print(k)\n} catch e { }\n",
        "2.0\n3.0\n",
    );
}

/// The error variable is the handler's own: a later block does not get it.
#[test]
fn the_error_variable_ends_with_the_handler() {
    let source = "try { throw \"x\" } catch e { print(e) }\n@python { print(\"e\" in globals()) }\n@python { print(e) }\n";
    let (stdout, stderr) = exec("error_variable", source);
    assert_eq!(stdout, "x\nFalse", "{stderr}");
    assert!(
        stderr.contains("NameError: name 'e' is not defined"),
        "{stderr}"
    );
}

/// A name that a Python block reads before it assigns it is an input: Python
/// runs the block from top to bottom. It was `NameError: name 'n' is not
/// defined`.
#[test]
fn a_python_block_reads_a_variable_before_it_changes_it() {
    for (name, body, want) in [
        ("times", "n = n * 2", "10\n"),
        ("augmented", "n += 1", "6\n"),
        ("conditional", "if n > 1: n = 0", "0\n"),
        ("loop", "while n < 9: n = n + 1", "9\n"),
        ("function", "def f(): return n\nn = f() + 2", "7\n"),
    ] {
        assert_both(
            name,
            &format!("let n = 5\n@python -> n {{\n{body}\n}}\nprint(n)\n"),
            want,
        );
    }
    // Without a `->` list the assignment at the top level is exported.
    for body in ["n = n * 2", "n += 5"] {
        assert_both(
            "implicit",
            &format!("let n = 5\n@python {{ {body} }}\nprint(n)\n"),
            "10\n",
        );
    }
    // The subscript of a store is read.
    assert_both(
        "subscript",
        "let k = \"a\"\n@python -> d {\nd = {}\nd[k] = 1\n}\nprint(d)\n",
        "{a: 1}\n",
    );
}

/// A change that no output carries out of the block is said to be lost.
#[test]
fn a_change_that_stays_in_the_block_is_warned_about() {
    let (stdout, stderr) = exec(
        "lost",
        "let n = 5\n@python {\nif n > 1: n = 0\n}\nprint(n)\n",
    );
    assert_eq!(stdout, "5\n", "{stderr}");
    assert!(
        stderr.contains("@python block changes `n`") && stderr.contains("`->` list"),
        "{stderr}"
    );
    // A declared list says what the block gives back.
    let (stdout, stderr) = exec(
        "declared",
        "let n = 5\n@python -> m {\nif n > 1: n = 0\nm = n\n}\nprint(m)\n",
    );
    assert_eq!((stdout.as_str(), stderr.as_str()), ("0\n", ""));
}
