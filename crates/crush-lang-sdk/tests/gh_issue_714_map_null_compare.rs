//! crush-ast#714: a map compared with `null` was a compile error, which also
//! made JS `?.` unusable on a map (and on a `null` binding or literal).

use crush_lang_sdk::compile::compile_source;

fn run(language: &str, source: &str) -> String {
    let program = compile_source(language, source)
        .unwrap_or_else(|e| panic!("{language} {source:?} must compile: {e:#}"));
    crush_vm::run_with_caps(&program, &crush_vm::Quotas::default(), None)
        .unwrap_or_else(|e| panic!("{language} {source:?} must run: {e}"))
        .output
        .trim_end()
        .to_string()
}

#[test]
fn map_equality_with_null_answers() {
    let out = run(
        "crush",
        "fn main() {\n    let m = {\"b\": 1}\n    print(m == null)\n    print(m != null)\n    print(null == m)\n    print(null != m)\n}\n",
    );
    assert_eq!(out, "false\ntrue\nfalse\ntrue");
}

// `.js` and `.ts` reach the two lowerings (which one `.js` takes follows the
// build's features), so both are run.
#[cfg(feature = "polyglot-javascript")]
fn check_optional_chain(language: &str) {
    for (source, want) in [
        ("console.log(({b: 1})?.b);", "1"),
        (
            "const m = {b: 2}; console.log(m?.b); console.log(m?.[\"b\"]);",
            "2\n2",
        ),
        ("console.log(null?.b);", "null"),
        (
            "const n = null; console.log(n?.b); console.log(n?.[\"b\"]);",
            "null\nnull",
        ),
        ("const s = \"abcd\"; console.log(s?.length);", "4"),
        ("const a = [1, 2]; console.log(a?.length);", "2"),
    ] {
        assert_eq!(run(language, source), want, "{language}: {source}");
    }
}

#[test]
#[cfg(feature = "polyglot-javascript")]
fn js_optional_chain_on_map_and_null() {
    check_optional_chain("js");
}

#[test]
#[cfg(feature = "polyglot-typescript")]
fn ts_optional_chain_on_map_and_null() {
    check_optional_chain("ts");
}
