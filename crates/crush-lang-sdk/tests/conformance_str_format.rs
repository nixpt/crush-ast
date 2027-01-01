//! How values become text: `str.format`, `"" + x`, `print` and the conversion
//! capabilities. Expected strings are written out by hand, so engines that are
//! uniformly wrong fail.
//!
//! Coverage, stated plainly:
//!   * `concat` cases run through `differential_run` on the interpreter,
//!     PortableVm and FastVM. FastVM returns a reference for a heap string, so
//!     the program itself compares and returns a Bool.
//!   * `stdlib` cases (`str.format`, `print`, `conv.*`, `json.*`) need host
//!     capabilities, which `differential_run` does not register: interpreter
//!     and PortableVm only.
//!   * AOT (Rust or C) and the JIT are NOT run.
//!
//! Plain `print(1.5)` is left to the float-printing cases.
//!
//! Operands go through `any` parameters so the optimizer cannot fold the
//! operation under test.

#![cfg(feature = "native-plugins")]

use crush_lang_sdk::differential::{FastOutcome, Norm, StackOutcome, differential_run};

/// (name, Crush expression for `x`, the text of `x`)
type Concat = (&'static str, &'static str, &'static str);

/// Both operand orders: `"" + x` and `x + ""`, plus a non-ASCII neighbour.
fn check_concat(cases: &[Concat]) {
    let mut wrong = Vec::new();
    for (name, x, text) in cases {
        for (expr, want) in [
            ("\"\" + a", (*text).to_string()),
            ("a + \"\"", (*text).to_string()),
            ("\"क्ष\" + a + \"👍🏽\"", format!("क्ष{text}👍🏽")),
        ] {
            let head = format!("fn cat(a: any) {{ return {expr}; }}\n");
            // The printed form shows the actual text when a case fails.
            let printed = format!("{head}fn main() {{ print(cat({x})); }}");
            let compared = format!("{head}fn main() {{ return cat({x}) == \"{want}\"; }}");
            let p = differential_run(&printed).unwrap_or_else(|e| panic!("{printed}\n{e}"));
            let c = differential_run(&compared).unwrap_or_else(|e| panic!("{compared}\n{e}"));
            for (engine, got) in [("interpreter", &p.interpreter), ("portable", &p.portable)] {
                let ok = matches!(got, StackOutcome::Ok { output, .. } if *output == format!("{want}\n"));
                if !ok {
                    wrong.push(format!(
                        "{name} [{expr}]: {engine} got {got:?}, expected {want:?}"
                    ));
                }
            }
            if c.fastvm != FastOutcome::Finished(Some(Norm::Bool(true))) {
                wrong.push(format!(
                    "{name} [{expr}]: fastvm `== {want:?}` got {:?}",
                    c.fastvm
                ));
            }
            for d in &c.divergences {
                wrong.push(format!("{name} [{expr}]: {d}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn concat_scalars() {
    check_concat(&[
        ("int", "42", "42"),
        ("negative int", "-7", "-7"),
        ("i64 max", "9223372036854775807", "9223372036854775807"),
        ("float", "2.5", "2.5"),
        ("0.1+0.2", "0.1 + 0.2", "0.30000000000000004"),
        ("true", "true", "true"),
        ("false", "false", "false"),
        ("null", "null", "null"),
        ("empty string", "\"\"", ""),
        ("devanagari", "\"नमस्ते\"", "नमस्ते"),
        ("NFD", "\"e\\u{301}\"", "e\u{301}"),
        ("ZWJ", "\"क्\\u{200d}ष\"", "क्\u{200d}ष"),
    ]);
}

#[test]
fn concat_whole_floats() {
    check_concat(&[
        ("3.0", "3.0", "3.0"),
        ("-0.0", "-0.0", "-0.0"),
        ("1e21", "1e21", "1000000000000000000000.0"),
    ]);
}

#[test]
fn concat_non_finite() {
    check_concat(&[
        ("inf", "1e308 * 10.0", "inf"),
        ("-inf", "-1e308 * 10.0", "-inf"),
        ("NaN", "1e308 * 10.0 - 1e308 * 10.0", "NaN"),
    ]);
}

#[test]
fn concat_containers() {
    check_concat(&[
        ("empty array", "[]", "[]"),
        ("array", "[1, 2, 3]", "[1, 2, 3]"),
        ("nested", "[[1], [], [[2.0]]]", "[[1], [], [[2.0]]]"),
        ("mixed", "[null, true, \"क\"]", "[null, true, क]"),
        ("empty map", "{}", "{}"),
        ("one-key map", "{\"क\": [1.0]}", "{क: [1.0]}"),
    ]);
}

#[test]
#[ignore = "#810: FastVM writes a map's keys in hash order, not insertion order"]
fn concat_map_key_order() {
    check_concat(&[(
        "map order",
        "{\"z\": 1, \"a\": 2, \"m\": 3, \"b\": 4, \"y\": 5}",
        "{z: 1, a: 2, m: 3, b: 4, y: 5}",
    )]);
}

#[cfg(feature = "stdlib")]
mod stdlib {
    use crush_lang_sdk::{HostCapsBuilder, Runtime};
    use crush_vm::PortableVm;

    const SKIPPED: &str = "skipped (no stdlib in differential_run): fastvm, aot_rust, aot_c, jit";

    #[derive(Debug, Clone, Copy)]
    enum Want {
        /// The whole output of `main`.
        Out(&'static str),
        /// Both engines must fail, with this in the message.
        Err(&'static str),
    }
    use Want::{Err as Fails, Out};

    /// (name, body of `main`, expected). `id` hides a value from the optimizer.
    type Case = (&'static str, &'static str, Want);

    fn run(source: &str) -> [(&'static str, Result<String, String>); 2] {
        let compiled = crush_lang_sdk::compile::compile_crush_source(source)
            .unwrap_or_else(|e| panic!("{source}\n{e}"));
        let caps = || HostCapsBuilder::new().stdlib(true).build();
        let interpreter = Runtime::new()
            .with_host_caps(caps())
            .run(&compiled)
            .map(|r| r.output)
            .map_err(|e| e.to_string());
        let mut vm = PortableVm::new(compiled.clone());
        vm.set_host_caps(caps());
        let portable = vm.run().map(|r| r.output).map_err(|e| e.to_string());
        [("interpreter", interpreter), ("portable", portable)]
    }

    fn check(cases: &[Case]) {
        let mut wrong = Vec::new();
        for (name, body, want) in cases {
            let source = format!("fn id(a: any) {{ return a; }}\nfn main() {{ {body} }}");
            for (engine, got) in run(&source) {
                let ok = match (&got, want) {
                    (Ok(output), Out(text)) => output == text,
                    (Err(e), Fails(part)) => e.contains(part),
                    _ => false,
                };
                if !ok {
                    wrong.push(format!("{name}: {engine} got {got:?}, expected {want:?}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{SKIPPED}\n{}", wrong.join("\n"));
    }

    #[test]
    fn format_one_argument() {
        check(&[
            (
                "int",
                r#"print(str.format("n={}", id(42)));"#,
                Out("n=42\n"),
            ),
            (
                "negative",
                r#"print(str.format("{}", id(-7)));"#,
                Out("-7\n"),
            ),
            ("3.0", r#"print(str.format("{}", id(3.0)));"#, Out("3.0\n")),
            (
                "-0.0",
                r#"print(str.format("{}", id(-0.0)));"#,
                Out("-0.0\n"),
            ),
            (
                "inf",
                r#"print(str.format("{}", id(1e308) * 10.0));"#,
                Out("inf\n"),
            ),
            (
                "-inf",
                r#"print(str.format("{}", id(-1e308) * 10.0));"#,
                Out("-inf\n"),
            ),
            (
                "NaN",
                r#"let i = id(1e308) * 10.0; print(str.format("{}", i - i));"#,
                Out("NaN\n"),
            ),
            (
                "1e21",
                r#"print(str.format("{}", id(1e21)));"#,
                Out("1000000000000000000000.0\n"),
            ),
            (
                "0.1+0.2",
                r#"print(str.format("{}", id(0.1) + 0.2));"#,
                Out("0.30000000000000004\n"),
            ),
            (
                "bool",
                r#"print(str.format("{}", id(false)));"#,
                Out("false\n"),
            ),
            (
                "null",
                r#"print(str.format("{}", id(null)));"#,
                Out("null\n"),
            ),
            (
                "empty array",
                r#"print(str.format("{}", id([])));"#,
                Out("[]\n"),
            ),
            (
                "array",
                r#"print(str.format("{}", id([1, "a", null])));"#,
                Out("[1, a, null]\n"),
            ),
            (
                "empty map",
                r#"print(str.format("{}", id({})));"#,
                Out("{}\n"),
            ),
            (
                "map",
                r#"print(str.format("{}", id({"z": 1, "a": [2.0, {"क": "👍"}]})));"#,
                Out("{z: 1, a: [2.0, {क: 👍}]}\n"),
            ),
        ]);
    }

    #[test]
    fn format_non_ascii_is_not_split() {
        check(&[
            (
                "around",
                r#"print(str.format("नमस्ते {} जी", id("क्षत्रिय")));"#,
                Out("नमस्ते क्षत्रिय जी\n"),
            ),
            (
                "astral",
                r#"print(str.format("👍🏽{}👍🏽", id("🙏")));"#,
                Out("👍🏽🙏👍🏽\n"),
            ),
            (
                "virama before",
                r#"print(str.format("क्{}", id("ष")));"#,
                Out("क्ष\n"),
            ),
            (
                "matra after",
                r#"print(str.format("{}े", id("त")));"#,
                Out("ते\n"),
            ),
            (
                "NFD arg",
                r#"print(str.format("é{}", id("e\u{301}")));"#,
                Out("ée\u{301}\n"),
            ),
            (
                "length",
                r#"print(str.len(str.format("क्{}ते", id("👍🏽"))));"#,
                Out("6\n"),
            ),
        ]);
    }

    /// Pins today's behaviour: only the two-byte text `{}` is a placeholder.
    /// There is no escape for it, no numbered or named form, and a placeholder
    /// with no argument stays in the text.
    #[test]
    fn format_braces_and_leftover_placeholders() {
        check(&[
            (
                "no placeholder drops the arg",
                r#"print(str.format("abc", id(1)));"#,
                Out("abc\n"),
            ),
            (
                "empty template",
                r#"print(str.format("", id(1)));"#,
                Out("\n"),
            ),
            (
                "too few args",
                r#"print(str.format("{} {}", id(1)));"#,
                Out("1 {}\n"),
            ),
            (
                "doubled braces",
                r#"print(str.format("{{}}", id(1)));"#,
                Out("{1}\n"),
            ),
            (
                "lone open",
                r#"print(str.format("{ {}", id(1)));"#,
                Out("{ 1\n"),
            ),
            (
                "lone close",
                r#"print(str.format("} {}", id(1)));"#,
                Out("} 1\n"),
            ),
            (
                "spaced",
                r#"print(str.format("{ }", id(1)));"#,
                Out("{ }\n"),
            ),
            (
                "numbered",
                r#"print(str.format("{0}", id(1)));"#,
                Out("{0}\n"),
            ),
            (
                "arg holds braces",
                r#"print(str.format("<{}>", id("{}")));"#,
                Out("<{}>\n"),
            ),
        ]);
    }

    #[test]
    fn format_several_arguments() {
        check(&[
            (
                "two",
                r#"print(str.format("{} {}", id(1), id(2)));"#,
                Out("1 2\n"),
            ),
            (
                "three",
                r#"print(str.format("{}-{}-{}", id("क"), id("ख"), id("ग")));"#,
                Out("क-ख-ग\n"),
            ),
            (
                "a value holding braces is not filled by the next",
                r#"print(str.format("{} {}", id("{}"), id(2)));"#,
                Out("{} 2\n"),
            ),
            (
                "more values than placeholders",
                r#"print(str.format("{}", id(1), id(2)));"#,
                Out("1\n"),
            ),
        ]);
    }

    /// `str.format` takes any number of values after the template (#849).
    #[test]
    fn format_argument_count() {
        check(&[
            (
                "no value leaves the placeholder",
                r#"print(str.format("{}"));"#,
                Out("{}\n"),
            ),
            (
                "no template",
                r#"print(str.format());"#,
                Fails("str.format"),
            ),
            (
                "template not a string",
                r#"print(str.format(id(1), id(2)));"#,
                Out("1\n"),
            ),
        ]);
    }

    /// Native Crush has no string interpolation.
    #[test]
    fn braces_in_literals_are_literal() {
        check(&[
            ("braces", r#"let x = 1; print("{x} {}");"#, Out("{x} {}\n")),
            (
                "dollar",
                r#"let x = 1; print("${x} $x");"#,
                Out("${x} $x\n"),
            ),
            (
                "single quotes",
                r#"let x = 1; print('#{x} {x}');"#,
                Out("#{x} {x}\n"),
            ),
        ]);
    }

    #[test]
    fn print_containers() {
        check(&[
            ("empty array", "print(id([]));", Out("[]\n")),
            ("empty map", "print(id({}));", Out("{}\n")),
            ("empty string", r#"print(id(""));"#, Out("\n")),
            (
                "array of empties",
                r#"print(id([[], {}, ""]));"#,
                Out("[[], {}, ]\n"),
            ),
            (
                "nested",
                "print(id([1, [2, [3.0, []]], {\"k\": [true, null]}]));",
                Out("[1, [2, [3.0, []]], {k: [true, null]}]\n"),
            ),
            (
                "map keeps insertion order",
                r#"print(id({"z": 1, "a": 2, "m": 3}));"#,
                Out("{z: 1, a: 2, m: 3}\n"),
            ),
            (
                "later key appends",
                r#"let m = {"b": 1}; m["a"] = 2; m["b"] = 3; print(m);"#,
                Out("{b: 3, a: 2}\n"),
            ),
            (
                "non-ASCII",
                r#"print(id({"क्ष": "👍🏽", "e\u{301}": ["ते"]}));"#,
                Out("{क्ष: 👍🏽, e\u{301}: [ते]}\n"),
            ),
            (
                "floats",
                "let i = id(1e308) * 10.0; print([id(-0.0), id(1e21), id(0.1) + 0.2, i, -i, i - i]);",
                Out("[-0.0, 1000000000000000000000.0, 0.30000000000000004, inf, -inf, NaN]\n"),
            ),
            (
                "struct",
                r#"struct P { x, y } print(P { x: 1, y: "क" });"#,
                Out("{x: 1, y: क}\n"),
            ),
        ]);
    }

    /// Pins today's behaviour: strings inside a container are not quoted or
    /// escaped, so different values print the same text.
    #[test]
    fn print_does_not_quote_nested_strings() {
        check(&[
            ("one string", r#"print(id(["a, b"]));"#, Out("[a, b]\n")),
            ("two strings", r#"print(id(["a", "b"]));"#, Out("[a, b]\n")),
            (
                "string null",
                r#"print(id(["null", null]));"#,
                Out("[null, null]\n"),
            ),
            (
                "map value",
                r#"print(id({"a": "1, b: 2"}));"#,
                Out("{a: 1, b: 2}\n"),
            ),
        ]);
    }

    /// Pins today's behaviour: `print` takes exactly one value.
    #[test]
    fn print_takes_one_value() {
        for (body, found) in [("print();", 0), ("print(1, 2);", 2)] {
            let source = format!("fn main() {{ {body} }}");
            let error = crush_lang_sdk::compile::compile_crush_source(&source)
                .err()
                .unwrap_or_else(|| panic!("{body} compiled"))
                .to_string();
            let want = format!("expects 1 arguments, found {found}");
            assert!(error.contains(&want), "{body}: {error}");
        }
        check(&[
            (
                "two calls",
                r#"print(id("ते")); print(id("👍"));"#,
                Out("ते\n👍\n"),
            ),
            ("embedded newline", r#"print(id("a\nb"));"#, Out("a\nb\n")),
        ]);
    }

    /// Pins today's behaviour; open question: should a function value have a
    /// text form at all?
    #[test]
    fn function_values_have_a_text_form() {
        check(&[
            ("print", "print(id(id));", Out("<fn id>\n")),
            ("in array", "print([id(id)]);", Out("[<fn id>]\n")),
            ("concat", "print(\"\" + id(id));", Out("<fn id>\n")),
            (
                "format",
                "print(str.format(\"{}\", id(id)));",
                Out("<fn id>\n"),
            ),
            ("to_str", "print(conv.to_str(id(id)));", Out("<fn id>\n")),
            (
                "json",
                "print(json.stringify(id(id)));",
                Out("\"<fn id>\"\n"),
            ),
        ]);
    }

    /// `conv.text` prints a float in the host language's style: no forced `.0`.
    #[test]
    fn conv_text_styles() {
        check(&[
            ("js whole", "print(conv.text(id(3.0), \"js\"));", Out("3\n")),
            (
                "rust whole",
                "print(conv.text(id(3.0), \"rust\"));",
                Out("3\n"),
            ),
            (
                "js large",
                "print(conv.text(id(1e21), \"js\"));",
                Out("1e+21\n"),
            ),
            (
                "rust large",
                "print(conv.text(id(1e21), \"rust\"));",
                Out("1000000000000000000000\n"),
            ),
            (
                "js -inf",
                "print(conv.text(id(-1e308) * 10.0, \"js\"));",
                Out("-Infinity\n"),
            ),
            (
                "rust -inf",
                "print(conv.text(id(-1e308) * 10.0, \"rust\"));",
                Out("-inf\n"),
            ),
            (
                "string",
                "print(conv.text(id(\"क्ष👍🏽\"), \"js\"));",
                Out("क्ष👍🏽\n"),
            ),
            // Inside a container the Crush rule applies.
            (
                "in array",
                "print(conv.text(id([1.0]), \"js\"));",
                Out("[1.0]\n"),
            ),
        ]);
    }

    #[test]
    fn other_conversion_names_do_not_exist() {
        for name in ["str", "to_string"] {
            let source = format!("fn main() {{ print({name}(1)); }}");
            let error = crush_lang_sdk::compile::compile_crush_source(&source)
                .err()
                .unwrap_or_else(|| panic!("{name} compiled"))
                .to_string();
            assert!(error.contains("Undefined function"), "{name}: {error}");
        }
        check(&[(
            "method",
            "print(id(1).to_string());",
            Fails("member calls resolve on"),
        )]);
    }

    #[test]
    fn conv_to_str() {
        check(&[
            ("int", "print(conv.to_str(id(-7)));", Out("-7\n")),
            ("3.0", "print(conv.to_str(id(3.0)));", Out("3.0\n")),
            ("-0.0", "print(conv.to_str(id(-0.0)));", Out("-0.0\n")),
            (
                "1e21",
                "print(conv.to_str(id(1e21)));",
                Out("1000000000000000000000.0\n"),
            ),
            (
                "NaN",
                "let i = id(1e308) * 10.0; print(conv.to_str(i - i));",
                Out("NaN\n"),
            ),
            ("bool", "print(conv.to_str(id(true)));", Out("true\n")),
            ("null", "print(conv.to_str(id(null)));", Out("null\n")),
            (
                "string",
                r#"print(conv.to_str(id("क्ष👍🏽")));"#,
                Out("क्ष👍🏽\n"),
            ),
            (
                "nested",
                r#"print(conv.to_str(id([1, {"b": [], "a": {}}])));"#,
                Out("[1, {b: [], a: {}}]\n"),
            ),
            (
                "is a string",
                r#"print(conv.to_str(id(1)) == "1");"#,
                Out("true\n"),
            ),
        ]);
    }

    #[test]
    fn str_join_and_concat() {
        check(&[
            (
                "join mixed",
                r#"print(str.join(id([1, 2.0, true, null, "क", [3], {}]), "|"));"#,
                Out("1|2.0|true|null|क|[3]|{}\n"),
            ),
            ("join empty", r#"print(str.join(id([]), "|"));"#, Out("\n")),
            (
                "join emoji separator",
                r#"print(str.join(id(["क", "ख"]), "👍🏽"));"#,
                Out("क👍🏽ख\n"),
            ),
            (
                "concat",
                r#"print(str.concat(id("क्"), id("ष")));"#,
                Out("क्ष\n"),
            ),
            (
                "concat int",
                r#"print(str.concat(id(1), id(2.0)));"#,
                Out("12.0\n"),
            ),
        ]);
    }

    #[test]
    fn json_stringify() {
        check(&[
            (
                "non-ASCII unescaped",
                r#"print(json.stringify(id("क्ष👍🏽")));"#,
                Out("\"क्ष👍🏽\"\n"),
            ),
            (
                "quotes strings",
                r#"print(json.stringify(id(["a, b", null, true, 3.0])));"#,
                Out("[\"a, b\",null,true,3.0]\n"),
            ),
            (
                "map order",
                r#"print(json.stringify(id({"z": 1, "a": {}})));"#,
                Out("{\"z\":1,\"a\":{}}\n"),
            ),
            ("-0.0", "print(json.stringify(id(-0.0)));", Out("-0.0\n")),
            ("1e21", "print(json.stringify(id(1e21)));", Out("1e+21\n")),
        ]);
    }

    /// JSON has no non-finite numbers; they are written as `null`, as
    /// JavaScript's `JSON.stringify` does, not as `0` (#850).
    #[test]
    fn json_stringify_non_finite_is_null() {
        for (body, want) in [
            ("print(json.stringify(id(1e308) * 10.0));", "null\n"),
            ("print(json.stringify(id(1e308) * -10.0));", "null\n"),
            (
                "let i = id(1e308) * 10.0; print(json.stringify(i - i));",
                "null\n",
            ),
            (
                "print(json.stringify([1.5, {\"x\": id(1e308) * 10.0}]));",
                "[1.5,{\"x\":null}]\n",
            ),
            (
                "print(json.stringify_pretty([id(1e308) * 10.0]));",
                "[\n  null\n]\n",
            ),
        ] {
            let source = format!("fn id(a: any) {{ return a; }}\nfn main() {{ {body} }}");
            for (engine, got) in run(&source) {
                assert_eq!(got.as_deref(), Ok(want), "{engine}: {body}");
            }
        }
    }
}
