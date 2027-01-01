//! CRUSH-191: an annotation block must end in `}`, and what stands in it must
//! be `key: value` entries. A forgotten `}` used to swallow the program's own
//! statements without a word.

use crush_frontend::parser::{ParseError, Parser};

/// The first error of `src`: its line, column and message.
fn first_error(src: &str) -> (usize, usize, String) {
    let errors = Parser::parse(src).expect_err(&format!("must not parse:\n{src}"));
    let first = &errors[0];
    match first {
        ParseError::UnexpectedToken { line, col, .. } | ParseError::Expected { line, col, .. } => {
            (*line, *col, first.to_string())
        }
        other => panic!("unexpected kind of error: {other}"),
    }
}

const OPENERS: [(&str, &str); 6] = [
    ("module", "@module {"),
    ("invariant", "@invariant \"x\" {"),
    ("decision", "@decision \"x\" {"),
    ("wip", "@wip {"),
    ("temporary", "@temporary {"),
    ("errors", "@errors {"),
];

#[test]
fn code_after_an_unclosed_block_is_an_error() {
    for (name, opener) in OPENERS {
        let src = format!("print(\"a\")\n{opener}\nprint(\"b\")\nprint(\"c\")\n");
        let (line, _, msg) = first_error(&src);
        assert_eq!(line, 3, "{name}: {msg}");
        assert!(msg.contains("`print`"), "{name}: {msg}");
        assert!(msg.contains(&format!("`@{name}` block")), "{name}: {msg}");
        assert!(msg.contains("opened at line 2"), "{name}: {msg}");
    }
}

#[test]
fn a_block_open_at_the_end_of_the_file_is_an_error() {
    for (name, opener) in OPENERS {
        for body in ["", "\n", " key: rare", " key: rare,\n"] {
            let src = format!("\n{opener}{body}");
            let (_, _, msg) = first_error(&src);
            assert!(
                msg.contains(&format!(
                    "`}}` to close the `@{name}` block opened at line 2, column {}",
                    opener.len()
                )),
                "{src:?}: {msg}"
            );
        }
    }
}

/// A later `}` must not hide the skipped code.
#[test]
fn code_inside_a_closed_block_is_an_error() {
    for (name, opener) in OPENERS {
        for code in ["print(\"b\")", "let x = 1", "x = 1", "if x { y() }"] {
            let src = format!("{opener}\n  {code}\n}}\nprint(\"c\")\n");
            let (line, _, msg) = first_error(&src);
            assert_eq!(line, 2, "{name}: {code}: {msg}");
            // One mistake, one error: parsing goes on behind the `}`.
            let errors = Parser::parse(&src).unwrap_err();
            assert_eq!(errors.len(), 1, "{name}: {code}: {errors:?}");
        }
    }
}

#[test]
fn a_token_that_cannot_start_a_key_is_an_error() {
    let (line, col, msg) = first_error("@wip { intent: \"t\"\n  (1) }\n");
    assert_eq!((line, col), (2, 3), "{msg}");
    assert!(msg.contains("a key or `}`"), "{msg}");
}

#[test]
fn a_key_without_a_value_is_an_error() {
    let (line, col, msg) = first_error("@module { purpose: }\n");
    assert_eq!((line, col), (1, 20), "{msg}");
    assert!(msg.contains("for `purpose`"), "{msg}");

    let (_, _, msg) = first_error("@wip { todo: \"a\" }\n");
    assert!(msg.contains("a list `[…]` for `todo`"), "{msg}");
}

#[test]
fn an_unclosed_list_is_an_error() {
    for src in [
        "@wip { todo: [\"a\" }\nprint(1)\n",
        "@capabilities [fs.cat\nprint(1)\n",
        "@reads [a\nfn f() { return 1 }\n",
    ] {
        let (_, _, msg) = first_error(src);
        assert!(
            msg.contains("`]` to close the list opened at line 1"),
            "{msg}"
        );
        assert_eq!(Parser::parse(src).unwrap_err().len(), 1, "{src}");
    }
}

#[test]
fn entries_on_one_line_may_be_separated_by_commas() {
    let program = Parser::parse(
        r#"
@module { purpose: "p", exports: ["main"], }
@wip { intent: "t", started_by: "me", todo: ["a"] }
@temporary { reason: "r", added: "2026-07-23" }
@decision "d" { chose: "a", over: ["b"], because: "c", revisit-if: ["e"] }
@invariant "i" { description: "x", applies_to: [main], check: "1 == 1" }
@errors { Timeout: likely, BadJump: rare }
fn main() {}
"#,
    )
    .expect("commas between entries");
    let wip = program.wip.expect("@wip");
    assert_eq!(wip.intent, "t");
    assert_eq!(wip.started_by.as_deref(), Some("me"));
    assert_eq!(wip.todo, ["a"]);
    assert_eq!(program.temporaries[0].added.as_deref(), Some("2026-07-23"));
    assert_eq!(program.decisions[0].because, "c");
    assert_eq!(program.decisions[0].revisit_if, ["e"]);
    let manifest = program.manifest.expect("@module");
    assert_eq!(manifest.exports, ["main"]);
    assert_eq!(
        manifest.invariants[0].check_source.as_deref(),
        Some("1 == 1")
    );
    let errors = &program.functions["main"]
        .annotations
        .as_ref()
        .unwrap()
        .errors_weighted;
    assert_eq!(errors.len(), 2);
}

/// Forms that parsed before and still do.
#[test]
fn lenient_forms_still_parse() {
    for src in [
        // No `:` after a known key.
        "@module { purpose \"x\" }\n",
        // Unknown keys, with any kind of value.
        "@wip { owner: foreman, n: -1, on: true, no: null, at: a.b\n  m: { k: [1, 2] } l: [[1], 2] }\n",
        // A variant with no likelihood is `possible`.
        "@errors { Timeout, BadJump }\nfn f() {}\n",
        "@errors {\n  Timeout\n  BadJump likely // why\n}\nfn f() {}\n",
        // Comments, empty blocks, bare names.
        "@wip { }\n@temporary {\n  // later\n}\n@decision \"d\"\n@invariant \"i\"\n",
    ] {
        if let Err(errors) = Parser::parse(src) {
            panic!("{src}: {errors:?}");
        }
    }
}
