//! CRUSH-191: `fn len(x)` in a file, and a bare call `len(…)` in the same
//! file: the call ran the builtin and the function was ignored in silence. It
//! is an error. Everything that does reach the function, or has nothing to do
//! with it, stays legal.

use crush_frontend::parser::{ParseError, Parser};

/// `(line, column, message)` of every error.
fn errors(src: &str) -> Vec<(usize, usize, String)> {
    let Err(errors) = Parser::parse(src) else {
        return Vec::new();
    };
    errors
        .into_iter()
        .map(|e| match e {
            ParseError::UnexpectedToken { line, col, msg } => (line, col, msg),
            other => panic!("unexpected error: {other}"),
        })
        .collect()
}

#[test]
fn a_bare_call_of_the_builtin_is_an_error() {
    for (name, params, args) in [
        ("len", "x", "[1]"),
        ("print", "x", "1"),
        ("range", "a, b", "1, 2"),
        ("make_range", "a, b", "1, 2"),
        ("arr_get", "a, i", "[1], 0"),
        ("arr_set", "a, i, v", "[1], 0, 2"),
    ] {
        for kw in ["fn", "pub fn", "async fn"] {
            // Before and after the definition, and in its own body.
            let src = format!(
                "let a = {name}({args})\n{kw} {name}({params}) {{\n  return {name}({args})\n}}\n\
                 let b = {name}({args})\n"
            );
            let found = errors(&src);
            let at: Vec<_> = found.iter().map(|(line, col, _)| (*line, *col)).collect();
            assert_eq!(at, [(1, 9), (3, 10), (5, 9)], "{src}{found:?}");
            for (_, _, msg) in &found {
                assert!(
                    msg.contains(&format!("`{name}` is a builtin"))
                        && msg.contains("would run the builtin")
                        && msg.contains(&format!("`fn {name}` defined at line 2"))
                        && msg.contains("rename the function"),
                    "{msg}"
                );
            }
        }
    }
}

#[test]
fn a_call_anywhere_in_the_file_is_found() {
    for call_site in [
        "if true { x(len(xs)) } else { x(1) }",
        "if len(xs) > 0 { x(1) }",
        "while len(xs) > 9 { x(1) }",
        "for len in range(0, len(xs)) { x(1) }",
        "for i in xs { x(len(xs)) }",
        "try { x(len(xs)) } catch e { x(1) }",
        "try { x(1) } catch len { x(2) }\nx(len(xs))",
        "let n = match xs { len => 1 }\nx(len(xs))",
        "let f = |len| len(1)\nx(len(xs))",
        "let f = |y| len(y)",
        "x(xs |> len)",
        "x({ k: [len(xs)] })",
        "struct S { v }\nimpl S { fn size(self) { return len(self.v) } }",
        "let len = |q| 1\nstruct S { v }\nimpl S { fn size(self) { return len(self.v) } }",
        "throw len(xs)",
        "fn g(xs) { return len(xs) }",
    ] {
        let src = format!("fn len(v) {{ return 9 }}\nfn x(v) {{ }}\nlet xs = [1]\n{call_site}\n");
        assert_eq!(errors(&src).len(), 1, "{src}{:?}", errors(&src));
    }
}

#[test]
fn what_does_not_run_the_builtin_is_legal() {
    for rest in [
        // Never called by name.
        "",
        // As a value, or spawned, it is the function.
        "let f = len\nlet n = f([1])",
        "let t = spawn len([1])",
        // A method or a field of that name.
        "struct S { v }\nimpl S { fn len(self) { return 1 } }\nlet s = S { v: 1 }\nlet n = s.len()",
        // A variable, parameter or binding that holds a function.
        "let len = |v| 5\nlet n = len([1])",
        "fn g(len) { return len(3) }",
        "let g = |len| len(3)",
        "let len = |v| 5\nlet g = |y| len(y)",
        "for len in [|v| 5] { let n = len(1) }",
        "try { throw |v| 5 } catch len { let n = len(1) }",
        "let n = match (|v| 5) { len => len(1) }",
        // A variable outlives its block, as when the call is compiled.
        "if true { let len = |v| 5 }\nlet n = len([1])",
        // Bound at the top level, called in `fn main`: one function.
        "let len = |v| 5\nfn main() { let n = len([1]) }",
        // Other builtins are not affected.
        "print(range(0, 3))",
    ] {
        let src = format!("fn len(v) {{ return 9 }}\n{rest}\n");
        assert_eq!(errors(&src), [], "{src}");
    }
    // These builtins give way to a function of the file (CRUSH-802).
    for src in [
        "fn has_key(m, k) { return 1 }\nlet b = has_key({}, \"a\")\n",
        "fn map_get(m, k, d) { return 1 }\nlet b = map_get({}, \"a\", 1)\n",
        "fn parallel_map(xs, f) { return 1 }\nlet b = parallel_map([], 1)\n",
    ] {
        assert_eq!(errors(src), [], "{src}");
    }
}
