//! CRUSH-343 — a character the language has no token for is a lexer error that
//! names the character and its position. It never becomes an identifier, which
//! used to turn `a & 1` into `Undefined variable: &` and `a &= 10` into an
//! assignment to a variable called `&` (#450).

use crush_frontend::compile_crush_source;
use crush_frontend::parser::{Lexer, ParseError, Parser, Token};

/// Every error `Parser::parse` reports for `src`, as the user sees them.
fn parse_errors(src: &str) -> Vec<String> {
    match Parser::parse(src) {
        Ok(_) => panic!("must not parse: {src:?}"),
        Err(errors) => errors.iter().map(ToString::to_string).collect(),
    }
}

#[test]
fn unknown_character_is_named_with_its_position() {
    let cases = [
        // ASCII with no token.
        ('$', "`$`"),
        ('\\', "`\\`"),
        ('`', "'`'"),
        // Look-alikes that arrive by copy and paste: the code point tells
        // them from the ASCII character they resemble.
        ('\u{2013}', "`\u{2013}` (U+2013)"),
        ('\u{201C}', "`\u{201C}` (U+201C)"),
        ('\u{2019}', "`\u{2019}` (U+2019)"),
        ('\u{00D7}', "`\u{00D7}` (U+00D7)"),
        ('\u{2264}', "`\u{2264}` (U+2264)"),
        ('\u{1F600}', "`\u{1F600}` (U+1F600)"),
        // Nothing to see: the code point only.
        ('\u{0000}', "U+0000"),
        ('\u{001B}', "U+001B"),
        ('\u{200B}', "U+200B"),
        ('\u{FEFF}', "U+FEFF"),
        ('\u{0301}', "U+0301"),
    ];
    for (ch, name) in cases {
        let errors = parse_errors(&format!("let a = 3\nlet b = a {ch} 1\nprint(b)\n"));
        assert_eq!(
            errors,
            [format!(
                "Unexpected token at line 2, column 11: Unexpected character: {name}"
            )],
        );
    }
}

#[test]
fn unknown_character_is_an_error_in_every_position() {
    // Statement start, operand, and glued to a word on either side.
    for (src, line, col) in [
        ("$", 1, 1),
        ("$x = 1", 1, 1),
        ("let x$ = 1", 1, 6),
        ("fn main() {\n    print($)\n}", 2, 11),
        ("fn main() {\n    let m = {a: 1}\n    m.$\n}", 3, 7),
    ] {
        assert_eq!(
            parse_errors(src),
            [format!(
                "Unexpected token at line {line}, column {col}: Unexpected character: `$`"
            )],
            "for {src:?}"
        );
    }
}

#[test]
fn unknown_character_is_data_inside_strings_and_comments() {
    let src = "// $ ` \u{2013}\nfn main() { print(\"$ ` \u{2013} \\\\\") } # $\n";
    if let Err(e) = compile_crush_source(src) {
        panic!("must compile: {e}");
    }
}

/// The characters this ticket was opened for have meanings now (CRUSH-378), so
/// pin that each is an operator token and that a stray one is a parse error
/// about the operator, not about a variable with that name.
#[test]
fn formerly_identified_operators_are_tokens() {
    for op in ["&", "^", "~", "|", "<<", ">>"] {
        let token = Lexer::new(op).next_token().expect("lexes");
        assert!(
            !matches!(token, Token::Ident(..)),
            "`{op}` lexed as {token:?}"
        );

        for src in [
            format!("fn main() {{ let a = 3\n let b = a {op}\n print(b) }}"),
            format!("fn main() {{ let a = 3\n a {op}= 10\n print(a) }}"),
        ] {
            let error = match compile_crush_source(&src) {
                Ok(_) => panic!("must not compile: {src:?}"),
                Err(e) => e.to_string(),
            };
            assert!(
                error.contains("Unexpected token at line 2"),
                "{src:?}: {error}"
            );
            assert!(!error.contains("Undefined variable"), "{src:?}: {error}");
        }
    }
}

/// The rule itself, over all of Unicode: a lone character is an identifier
/// only if identifiers can start with it.
#[test]
fn only_letters_and_underscore_lex_as_identifiers() {
    for ch in '\0'..=char::MAX {
        let starts_identifier = ch.is_alphabetic() || ch == '_';
        match Lexer::new(ch.encode_utf8(&mut [0; 4])).next_token() {
            Ok(Token::Ident(name, _)) => {
                assert!(starts_identifier, "{ch:?} lexed as identifier {name:?}");
            }
            // Keywords in other scripts can be a single letter.
            Ok(_) => {}
            Err(ParseError::UnexpectedToken { line: 1, col, .. }) => {
                assert!(!starts_identifier, "{ch:?} is a letter but was refused");
                // `@` alone reports the missing name after it.
                assert_eq!(col, if ch == '@' { 2 } else { 1 }, "{ch:?}");
            }
            Err(ParseError::UnterminatedString { .. }) => assert!(matches!(ch, '"' | '\'')),
            Err(other) => panic!("{ch:?}: {other}"),
        }
    }
}
