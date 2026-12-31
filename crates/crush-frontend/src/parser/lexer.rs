//! Crush Language Parser
//!
//! Handwritten recursive descent parser for Crush source code.
//! Converts text into AST for compilation.

use casm::ident::{is_ident_continue, is_ident_start};
use thiserror::Error;

#[derive(Debug, Error, Clone)]
pub enum ParseError {
    #[error("Unexpected token at line {line}, column {col}: {msg}")]
    UnexpectedToken {
        line: usize,
        col: usize,
        msg: String,
    },

    #[error("Expected {expected} but found {found} at line {line}, column {col}")]
    Expected {
        line: usize,
        col: usize,
        expected: String,
        found: String,
    },

    #[error("Unexpected end of input at line {line}, column {col}")]
    UnexpectedEOF { line: usize, col: usize },

    #[error("Invalid number literal at line {line}, column {col}: {value}")]
    InvalidNumber {
        line: usize,
        col: usize,
        value: String,
    },

    #[error("Unterminated string at line {line}, column {col}")]
    UnterminatedString { line: usize, col: usize },

    /// CRUSH-27: an `@<name>` token whose name is not in the recognised
    /// annotation set (`module`, `invariant`, `errors`, `reads`,
    /// `writes`, `covers`, `does-not-write`, `relies-on`, `complexity`,
    /// `wip`, `temporary`, `decision`, `exhaustive-match-sites`,
    /// `invalidates`, `must-call-before`, `must-call-after`, or any of
    /// the polyglot-block-start keywords). Layout mirrors the other
    /// variants — flat `(name, line, col)` rather than a `SourceLocation`
    /// struct — so destructuring patterns stay consistent.
    #[error("Unknown annotation: @{name} at line {line}, column {col}")]
    UnknownAnnotation {
        name: String,
        line: usize,
        col: usize,
    },
}

/// Source location information
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SourceLocation {
    pub line: usize,
    pub col: usize,
}

/// Token types for Crush lexer with source location tracking
#[derive(Debug, Clone, PartialEq)]
pub enum Token {
    // Literals
    Int(i64, SourceLocation),
    Float(f64, SourceLocation),
    String(String, SourceLocation),
    Bool(bool, SourceLocation),
    Null(SourceLocation),

    // Keywords
    Let(SourceLocation),
    Mut(SourceLocation),
    Fn(SourceLocation),
    If(SourceLocation),
    Else(SourceLocation),
    While(SourceLocation),
    For(SourceLocation),
    In(SourceLocation),
    Return(SourceLocation),
    Try(SourceLocation),
    Catch(SourceLocation),
    Throw(SourceLocation),
    Break(SourceLocation),
    Continue(SourceLocation),
    Struct(SourceLocation),
    Use(SourceLocation),
    Capability(SourceLocation),
    Async(SourceLocation),
    Await(SourceLocation),
    Spawn(SourceLocation),
    Yield(SourceLocation),
    New(SourceLocation),
    Export(SourceLocation),
    Lang(SourceLocation),
    Import(SourceLocation),
    Match(SourceLocation),

    // Identifiers
    Ident(String, SourceLocation),

    // Operators
    Plus(SourceLocation),        // +
    Minus(SourceLocation),       // -
    Star(SourceLocation),        // *
    Slash(SourceLocation),       // /
    Percent(SourceLocation),     // %
    Eq(SourceLocation),          // ==
    Neq(SourceLocation),         // !=
    Lt(SourceLocation),          // <
    Gt(SourceLocation),          // >
    Lte(SourceLocation),         // <=
    Gte(SourceLocation),         // >=
    And(SourceLocation),         // &&
    Or(SourceLocation),          // ||
    Not(SourceLocation),         // !
    BitAnd(SourceLocation),      // &   (CRUSH-378)
    BitXor(SourceLocation),      // ^   (CRUSH-378)
    BitNot(SourceLocation),      // ~   (CRUSH-378)
    Shl(SourceLocation),         // <<  (CRUSH-378)
    Shr(SourceLocation),         // >>  (CRUSH-378)
    Assign(SourceLocation),      // =
    Pipe(SourceLocation),        // |>
    Bar(SourceLocation),         // |   (lambda parameters)
    Arrow(SourceLocation),       // ->
    FatArrow(SourceLocation),    // =>  (match arm separator)
    DoubleColon(SourceLocation), // ::

    // Delimiters
    LParen(SourceLocation),    // (
    RParen(SourceLocation),    // )
    LBrace(SourceLocation),    // {
    RBrace(SourceLocation),    // }
    LBracket(SourceLocation),  // [
    RBracket(SourceLocation),  // ]
    Comma(SourceLocation),     // ,
    Colon(SourceLocation),     // :
    Semicolon(SourceLocation), // ;
    Dot(SourceLocation),       // .
    DotDot(SourceLocation),    // ..
    DotDotEq(SourceLocation),  // ..=
    Question(SourceLocation),  // ?

    // Special
    Newline(SourceLocation),
    EOF(SourceLocation),
    Comment(String, SourceLocation),
    AtIdent(String, SourceLocation), // @mcp, @cap, @lang, etc
    /// Raw body of `@python { ... }`, `@javascript { ... }`, etc, plus the
    /// optional `@lang[dep1, dep2]` dependency list (CRUSH-20) — empty if
    /// the block had no bracketed annotation — and the optional `-> name` /
    /// `-> (a, b)` output list (CRUSH-270), empty if no arrow was written.
    LangBody(String, SourceLocation, Vec<String>, Vec<String>),
}

impl Token {
    /// Identifier-shaped spelling of a keyword token, if it has one —
    /// `Some("match")` for `Token::Match`, `Some("if")` for `Token::If`, etc.
    ///
    /// Field access after `.` accepts these as field/capability names
    /// (CRUSH-367): past a dot the word cannot start a statement or
    /// expression, so `regex.match(...)`, `x.if`, `s.for` are unambiguous
    /// and parse. Everywhere else the word stays a keyword — match
    /// expressions, bare `match(...)`, statement starts — because this
    /// helper is only consulted right after a `.`.
    ///
    /// Multilingual keyword spellings read back as their canonical English
    /// form (the token doesn't record which spelling was written, e.g.
    /// `函数` lexes straight to `Token::Fn`).
    pub fn keyword_name(&self) -> Option<&'static str> {
        match self {
            Token::Let(_) => Some("let"),
            Token::Mut(_) => Some("mut"),
            Token::Fn(_) => Some("fn"),
            Token::If(_) => Some("if"),
            Token::Else(_) => Some("else"),
            Token::While(_) => Some("while"),
            Token::For(_) => Some("for"),
            Token::In(_) => Some("in"),
            Token::Return(_) => Some("return"),
            Token::Try(_) => Some("try"),
            Token::Catch(_) => Some("catch"),
            Token::Throw(_) => Some("throw"),
            Token::Break(_) => Some("break"),
            Token::Continue(_) => Some("continue"),
            Token::Struct(_) => Some("struct"),
            Token::Use(_) => Some("use"),
            Token::Capability(_) => Some("capability"),
            Token::Async(_) => Some("async"),
            Token::Await(_) => Some("await"),
            Token::Spawn(_) => Some("spawn"),
            Token::Yield(_) => Some("yield"),
            Token::New(_) => Some("new"),
            Token::Export(_) => Some("export"),
            Token::Lang(_) => Some("lang"),
            Token::Import(_) => Some("import"),
            Token::Match(_) => Some("match"),
            // `And`/`Or`/`Not` are deliberately absent: the lexer emits the
            // same tokens for `&&`/`||`/`!`, so accepting them here would
            // turn `obj.!(1)` or `obj.&&` into field names.
            _ => None,
        }
    }

    /// Human-readable description for error messages — e.g. `` `=` `` for
    /// `Assign`, `` `foo` `` for `Ident("foo", _)`, `"end of input"` for
    /// `EOF`. Every parser error site should use this (or `Display`, which
    /// forwards here) instead of `{:?}` — the derived `Debug` impl embeds
    /// each variant's `SourceLocation`, which leaks internal struct syntax
    /// (e.g. `Assign(SourceLocation { line: 3, col: 11 })`) into
    /// user-facing diagnostics and duplicates the location the diagnostic
    /// renderer already shows in its `file:line:col` header (CRUSH-17).
    pub fn describe(&self) -> String {
        match self {
            Token::Int(n, _) => format!("`{n}`"),
            Token::Float(n, _) => format!("`{n}`"),
            Token::String(s, _) => format!("string {s:?}"),
            Token::Bool(b, _) => format!("`{b}`"),
            Token::Null(_) => "`null`".to_string(),

            Token::Let(_) => "`let`".to_string(),
            Token::Mut(_) => "`mut`".to_string(),
            Token::Fn(_) => "`fn`".to_string(),
            Token::If(_) => "`if`".to_string(),
            Token::Else(_) => "`else`".to_string(),
            Token::While(_) => "`while`".to_string(),
            Token::For(_) => "`for`".to_string(),
            Token::In(_) => "`in`".to_string(),
            Token::Return(_) => "`return`".to_string(),
            Token::Try(_) => "`try`".to_string(),
            Token::Catch(_) => "`catch`".to_string(),
            Token::Throw(_) => "`throw`".to_string(),
            Token::Break(_) => "`break`".to_string(),
            Token::Continue(_) => "`continue`".to_string(),
            Token::Struct(_) => "`struct`".to_string(),
            Token::Use(_) => "`use`".to_string(),
            Token::Capability(_) => "`capability`".to_string(),
            Token::Async(_) => "`async`".to_string(),
            Token::Await(_) => "`await`".to_string(),
            Token::Spawn(_) => "`spawn`".to_string(),
            Token::Yield(_) => "`yield`".to_string(),
            Token::New(_) => "`new`".to_string(),
            Token::Export(_) => "`export`".to_string(),
            Token::Lang(_) => "`lang`".to_string(),
            Token::Import(_) => "`import`".to_string(),
            Token::Match(_) => "`match`".to_string(),

            Token::Ident(name, _) => format!("`{name}`"),

            Token::Plus(_) => "`+`".to_string(),
            Token::Minus(_) => "`-`".to_string(),
            Token::Star(_) => "`*`".to_string(),
            Token::Slash(_) => "`/`".to_string(),
            Token::Percent(_) => "`%`".to_string(),
            Token::Eq(_) => "`==`".to_string(),
            Token::Neq(_) => "`!=`".to_string(),
            Token::Lt(_) => "`<`".to_string(),
            Token::Gt(_) => "`>`".to_string(),
            Token::Lte(_) => "`<=`".to_string(),
            Token::Gte(_) => "`>=`".to_string(),
            Token::And(_) => "`&&`".to_string(),
            Token::Or(_) => "`||`".to_string(),
            Token::Not(_) => "`!`".to_string(),
            Token::BitAnd(_) => "`&`".to_string(),
            Token::BitXor(_) => "`^`".to_string(),
            Token::BitNot(_) => "`~`".to_string(),
            Token::Shl(_) => "`<<`".to_string(),
            Token::Shr(_) => "`>>`".to_string(),
            Token::Assign(_) => "`=`".to_string(),
            Token::Pipe(_) => "`|>`".to_string(),
            Token::Bar(_) => "`|`".to_string(),
            Token::Arrow(_) => "`->`".to_string(),
            Token::FatArrow(_) => "`=>`".to_string(),
            Token::DoubleColon(_) => "`::`".to_string(),

            Token::LParen(_) => "`(`".to_string(),
            Token::RParen(_) => "`)`".to_string(),
            Token::LBrace(_) => "`{`".to_string(),
            Token::RBrace(_) => "`}`".to_string(),
            Token::LBracket(_) => "`[`".to_string(),
            Token::RBracket(_) => "`]`".to_string(),
            Token::Comma(_) => "`,`".to_string(),
            Token::Colon(_) => "`:`".to_string(),
            Token::Semicolon(_) => "`;`".to_string(),
            Token::Dot(_) => "`.`".to_string(),
            Token::DotDot(_) => "`..`".to_string(),
            Token::DotDotEq(_) => "`..=`".to_string(),
            Token::Question(_) => "`?`".to_string(),

            Token::Newline(_) => "newline".to_string(),
            Token::EOF(_) => "end of input".to_string(),
            Token::Comment(_, _) => "comment".to_string(),
            Token::AtIdent(name, _) => format!("`@{name}`"),
            Token::LangBody(_, _, _, _) => "language block body".to_string(),
        }
    }
}

impl std::fmt::Display for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.describe())
    }
}

/// Name a character the language has no token for, so the reader can tell
/// which one it is (CRUSH-343). ASCII is quoted (`` `$` ``); anything else
/// also gets its code point, because the usual culprits look like something
/// legal (`\u{2013}` for `-`, `\u{201C}` for `"`). A character with
/// nothing to show (a control, format or combining character) is named by its
/// code point alone.
fn describe_char(ch: char) -> String {
    let code = format!("U+{:04X}", ch as u32);
    // `escape_debug` rewrites control, format and combining characters. It
    // also escapes a backslash, which prints fine.
    if ch != '\\' && ch.escape_debug().ne([ch]) {
        code
    } else if ch == '`' {
        "'`'".to_string()
    } else if ch.is_ascii() {
        format!("`{ch}`")
    } else {
        format!("`{ch}` ({code})")
    }
}

/// Lexer for Crush language
pub struct Lexer {
    input: Vec<char>,
    pos: usize,
    line: usize,
    col: usize,
    /// Buffered next token. Used by the polyglot block path: after emitting
    /// `@python` (AtIdent) the lexer pre-extracts the raw body and buffers
    /// a `LangBody` here to hand back on the next call.
    pending: Option<Token>,
    /// The previous token was a `.`. Past a dot the word forms `and`/`or`/
    /// `not` are field names (`obj.not(1)`), not operators; the punctuation
    /// spellings `&&`/`||`/`!` never are (CRUSH-394).
    after_dot: bool,
}

/// How comments start in a polyglot block's language, for the body scan.
///
/// The body scan tracks string literals so braces inside them don't
/// unbalance the brace count. It must not track a quote that opens no
/// string at all: a `'` inside a comment used to open a bogus string
/// span that swallowed code until the next quote, corrupting the brace
/// count or running to EOF — five node-corpus programs were false-loud
/// as `@javascript` blocks because of it (crush-ast#616). Comment
/// starts are keyed by the block's `@<lang>`; a language this table
/// doesn't know keeps the quote-only scan.
#[derive(Clone, Copy, PartialEq, Eq)]
enum CommentStyle {
    /// `//` to end of line and `/* … */` (JS/TS, Rust, C, Go, Zig, Dart, Java).
    Slash,
    /// `#` to end of line, anywhere outside a string (Python).
    Hash,
    /// `#` to end of line where a comment can start a word (Bash/Zsh:
    /// `echo a#b` is one word, `echo a #b` comments out `#b`).
    HashAtWordStart,
    /// No comment syntax known to this table — quotes are tracked
    /// everywhere, as before.
    None,
}

fn comment_style(lang: &str) -> CommentStyle {
    match lang {
        "javascript" | "js" | "typescript" | "ts" | "jsx" | "tsx" | "rust" | "rs" | "c" | "cpp"
        | "cxx" | "go" | "zig" | "dart" | "java" => CommentStyle::Slash,
        "python" | "py" => CommentStyle::Hash,
        "bash" | "sh" | "zsh" | "shell" => CommentStyle::HashAtWordStart,
        _ => CommentStyle::None,
    }
}

/// `#` starts a Bash/Zsh comment only where a word could start: at the
/// body's opening brace, after whitespace, or after a word separator.
/// Not mid-word (`a#b`) and not after `$` (`$#` is the argument count). The
/// caller rules out `${…}`, where `#` never starts a comment.
fn hash_starts_a_word(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) => matches!(
            c,
            ' ' | '\t' | '\r' | '\n' | ';' | '|' | '&' | '(' | ')' | '{' | '}' | '<' | '>'
        ),
    }
}

impl Lexer {
    pub fn new(input: &str) -> Self {
        Self {
            input: input.chars().collect(),
            pos: 0,
            line: 1,
            col: 1,
            pending: None,
            after_dot: false,
        }
    }

    fn peek(&self) -> Option<char> {
        self.input.get(self.pos).copied()
    }

    fn peek_ahead(&self, n: usize) -> Option<char> {
        self.input.get(self.pos + n).copied()
    }

    fn advance(&mut self) -> Option<char> {
        let ch = self.input.get(self.pos).copied();
        if let Some(c) = ch {
            self.pos += 1;
            if c == '\n' {
                self.line += 1;
                self.col = 1;
            } else {
                self.col += 1;
            }
        }
        ch
    }

    fn skip_whitespace(&mut self) {
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() && ch != '\n' {
                self.advance();
            } else {
                break;
            }
        }
    }

    fn read_string(&mut self) -> Result<Token, ParseError> {
        self.read_quoted('"')
    }

    /// A string literal delimited by `quote` (`"` or `'`; #142). Same escapes
    /// for both, plus `\'` and `\"` either way.
    fn read_quoted(&mut self, quote: char) -> Result<Token, ParseError> {
        let start_line = self.line;
        let start_col = self.col;
        self.advance(); // Skip opening quote

        let mut value = String::new();
        while let Some(ch) = self.peek() {
            if ch == quote {
                self.advance(); // Skip closing quote
                return Ok(Token::String(
                    value,
                    SourceLocation {
                        line: start_line,
                        col: start_col,
                    },
                ));
            } else if ch == '\\' {
                let esc_line = self.line;
                let esc_col = self.col;
                self.advance();
                match self.advance() {
                    Some('n') => value.push('\n'),
                    Some('t') => value.push('\t'),
                    Some('r') => value.push('\r'),
                    Some('\\') => value.push('\\'),
                    Some('"') => value.push('"'),
                    Some('\'') => value.push('\''),
                    Some('u') => value.push(self.read_unicode_escape(false, esc_line, esc_col)?),
                    Some('U') => value.push(self.read_unicode_escape(true, esc_line, esc_col)?),
                    Some('x') => value.push(self.read_hex_escape(esc_line, esc_col)?),
                    // An unknown escape used to drop the backslash and keep the
                    // character (`"\q"` was `"q"`), so the string silently became
                    // different text (#648). Refuse it instead.
                    Some(c) => {
                        // A backslash before a line break, tab or other control
                        // character names it by code point, so the message stays
                        // on one line.
                        let escape = if c.is_control() || c.is_whitespace() {
                            format!("a backslash before U+{:04X}", c as u32)
                        } else {
                            format!("`\\{c}`")
                        };
                        return Err(ParseError::UnexpectedToken {
                            line: esc_line,
                            col: esc_col,
                            msg: format!(
                                "unknown string escape {escape}; supported escapes are \
                                 \\n \\t \\r \\\\ \\\" \\' \\xHH (ASCII) \\uXXXX \\u{{X...}} \\UXXXXXXXX \
                                 (write `\\\\` for a literal backslash)"
                            ),
                        });
                    }
                    None => {
                        return Err(ParseError::UnterminatedString {
                            line: start_line,
                            col: start_col,
                        });
                    }
                }
            } else {
                value.push(ch);
                self.advance();
            }
        }

        Err(ParseError::UnterminatedString {
            line: start_line,
            col: start_col,
        })
    }

    /// Parse `\xHH`: exactly two hex digits naming an ASCII character
    /// (`\x01`..`\x7F`), as in Rust. A byte above 0x7F would not be a valid
    /// one-byte UTF-8 string, so it is refused with a pointer at `\u`.
    fn read_hex_escape(&mut self, line: usize, col: usize) -> Result<char, ParseError> {
        let mut hex = String::new();
        for _ in 0..2 {
            match self.advance() {
                Some(c) if c.is_ascii_hexdigit() => hex.push(c),
                _ => {
                    return Err(ParseError::UnexpectedToken {
                        line,
                        col,
                        msg: format!("invalid hex escape `\\x{hex}`: expected 2 hex digits"),
                    });
                }
            }
        }
        let code = u8::from_str_radix(&hex, 16).map_err(|_| ParseError::UnexpectedToken {
            line,
            col,
            msg: format!("invalid hex escape `\\x{hex}`"),
        })?;
        match code {
            0 => Err(ParseError::UnexpectedToken {
                line,
                col,
                msg: "NUL escape `\\x00` is not supported in string literals".to_string(),
            }),
            0x01..=0x7F => Ok(code as char),
            _ => Err(ParseError::UnexpectedToken {
                line,
                col,
                msg: format!(
                    "hex escape `\\x{hex}` is above 0x7F; use `\\u{{{code:X}}}` for that code point"
                ),
            }),
        }
    }

    /// Parse `\uXXXX`, `\u{X..XXXXXX}`, or `\UXXXXXXXX` Unicode scalar escape.
    fn read_unicode_escape(
        &mut self,
        long_form: bool,
        line: usize,
        col: usize,
    ) -> Result<char, ParseError> {
        let mut hex = String::new();
        if !long_form && self.peek() == Some('{') {
            self.advance(); // consume '{'
            let mut closed = false;
            while let Some(c) = self.peek() {
                if c == '}' {
                    self.advance();
                    closed = true;
                    break;
                }
                if c.is_ascii_hexdigit() && hex.len() < 6 {
                    hex.push(c);
                    self.advance();
                } else {
                    return Err(ParseError::UnexpectedToken {
                        line,
                        col,
                        msg: format!("invalid unicode escape `\\u{{{hex}{c}...`"),
                    });
                }
            }
            if !closed {
                return Err(ParseError::UnexpectedToken {
                    line,
                    col,
                    msg: format!("unterminated unicode escape `\\u{{{hex}`"),
                });
            }
            if hex.is_empty() {
                return Err(ParseError::UnexpectedToken {
                    line,
                    col,
                    msg: "empty unicode escape `\\u{}`".to_string(),
                });
            }
        } else {
            let expected = if long_form { 8 } else { 4 };
            let prefix = if long_form { "\\U" } else { "\\u" };
            for _ in 0..expected {
                match self.advance() {
                    Some(c) if c.is_ascii_hexdigit() => hex.push(c),
                    _ => {
                        return Err(ParseError::UnexpectedToken {
                            line,
                            col,
                            msg: format!(
                                "invalid unicode escape `{prefix}{hex}`: expected {expected} hex digits"
                            ),
                        });
                    }
                }
            }
        }
        let code = u32::from_str_radix(&hex, 16).map_err(|_| ParseError::UnexpectedToken {
            line,
            col,
            msg: format!("invalid unicode escape hex `{hex}`"),
        })?;
        if code == 0 {
            return Err(ParseError::UnexpectedToken {
                line,
                col,
                msg: "NUL unicode escape (U+0000) is not supported in string literals".to_string(),
            });
        }
        char::from_u32(code).ok_or_else(|| ParseError::UnexpectedToken {
            line,
            col,
            msg: format!("invalid unicode scalar value U+{code:04X}"),
        })
    }

    fn read_number(&mut self) -> Result<Token, ParseError> {
        let start_line = self.line;
        let start_col = self.col;

        // Check for hex (0x) or binary (0b) prefix
        if self.peek() == Some('0')
            && let Some(next) = self.peek_ahead(1)
        {
            if next == 'x' || next == 'X' {
                return self.read_radix_number(16, start_line, start_col);
            } else if next == 'b' || next == 'B' {
                return self.read_radix_number(2, start_line, start_col);
            }
        }

        let mut value = String::new();
        let mut is_float = false;
        let mut has_exponent = false;

        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() {
                value.push(ch);
                self.advance();
            } else if ch == '.' && !is_float {
                match self.peek_ahead(1) {
                    Some(next) if next.is_ascii_digit() => {
                        is_float = true;
                        value.push(ch);
                        self.advance();
                    }
                    // CRUSH-221: `1.e5` is not a float (a fraction needs
                    // digits after the `.`, as `1.` never was one). Say so,
                    // rather than lexing `1 . e5` and failing later with a
                    // field-access error.
                    Some('e' | 'E') if self.exponent_at(1) => {
                        value.push(ch);
                        self.advance();
                        return Err(self.malformed_number(value, start_line, start_col));
                    }
                    _ => break,
                }
            } else if (ch == 'e' || ch == 'E') && !has_exponent && self.exponent_at(0) {
                // CRUSH-221: a decimal exponent, `e`/`E`, an optional sign,
                // then at least one digit, on an int or fraction mantissa.
                has_exponent = true;
                is_float = true;
                value.push(ch);
                self.advance();
                if let Some(sign @ ('+' | '-')) = self.peek() {
                    value.push(sign);
                    self.advance();
                }
                while let Some(digit) = self.peek() {
                    if digit.is_ascii_digit() {
                        value.push(digit);
                        self.advance();
                    } else {
                        break;
                    }
                }
            } else if ch == 'e' || ch == 'E' {
                // An `e` glued to digits that does not complete an exponent
                // (`1e`, `1e+`, `1.5e`, `1ex`, `1e5e5`) is malformed. It is
                // not an identifier after a number, so it is not split off.
                value.push(ch);
                self.advance();
                return Err(self.malformed_number(value, start_line, start_col));
            } else {
                break;
            }
        }

        if is_float {
            match value.parse::<f64>() {
                Ok(f) => Ok(Token::Float(
                    f,
                    SourceLocation {
                        line: start_line,
                        col: start_col,
                    },
                )),
                Err(_) => Err(ParseError::InvalidNumber {
                    line: start_line,
                    col: start_col,
                    value,
                }),
            }
        } else {
            match value.parse::<i64>() {
                Ok(i) => Ok(Token::Int(
                    i,
                    SourceLocation {
                        line: start_line,
                        col: start_col,
                    },
                )),
                Err(_) => Err(ParseError::InvalidNumber {
                    line: start_line,
                    col: start_col,
                    value,
                }),
            }
        }
    }

    /// Whether the character `e_offset` ahead is an `e`/`E` that begins a
    /// complete decimal exponent: an optional `+`/`-`, then at least one digit.
    fn exponent_at(&self, e_offset: usize) -> bool {
        if !matches!(self.peek_ahead(e_offset), Some('e' | 'E')) {
            return false;
        }
        match (self.peek_ahead(e_offset + 1), self.peek_ahead(e_offset + 2)) {
            (Some('+' | '-'), Some(digit)) => digit.is_ascii_digit(),
            (Some(digit), _) => digit.is_ascii_digit(),
            _ => false,
        }
    }

    /// Build the `InvalidNumber` error for a malformed literal. `value` holds
    /// the literal so far; the rest of the word is appended so the diagnostic
    /// names all of it (`1ex`, `1.e+5`).
    fn malformed_number(&mut self, mut value: String, line: usize, col: usize) -> ParseError {
        while let Some(c) = self.peek() {
            let after_e = matches!(value.chars().last(), Some('e' | 'E'));
            if c.is_alphanumeric() || c == '_' || (after_e && (c == '+' || c == '-')) {
                value.push(c);
                self.advance();
            } else {
                break;
            }
        }
        ParseError::InvalidNumber { line, col, value }
    }

    /// Read a hex (0x) or binary (0b) integer literal. The `0x`/`0b` prefix
    /// has not been consumed yet when this is called.
    fn read_radix_number(
        &mut self,
        radix: u32,
        start_line: usize,
        start_col: usize,
    ) -> Result<Token, ParseError> {
        // Consume the '0' and the 'x'/'b' prefix
        self.advance();
        self.advance();

        let mut value = String::new();
        while let Some(ch) = self.peek() {
            let valid = match radix {
                16 => ch.is_ascii_hexdigit(),
                2 => ch == '0' || ch == '1',
                _ => false,
            };
            if valid {
                value.push(ch);
                self.advance();
            } else {
                break;
            }
        }

        if value.is_empty() {
            return Err(ParseError::InvalidNumber {
                line: start_line,
                col: start_col,
                value: format!("0{}", if radix == 16 { "x" } else { "b" }),
            });
        }

        match i64::from_str_radix(&value, radix) {
            Ok(i) => Ok(Token::Int(
                i,
                SourceLocation {
                    line: start_line,
                    col: start_col,
                },
            )),
            Err(_) => Err(ParseError::InvalidNumber {
                line: start_line,
                col: start_col,
                value,
            }),
        }
    }

    /// Like `read_identifier` but also accepts `-` (hyphen) for kebab-case `@annotation-names`.
    /// Returns the raw string — callers convert to a Token::Ident by themselves.
    fn read_at_identifier(&mut self) -> String {
        let mut value = String::new();
        while let Some(ch) = self.peek() {
            if is_ident_continue(ch) || ch == '-' {
                value.push(ch);
                self.advance();
            } else {
                break;
            }
        }
        value
    }

    fn read_identifier(&mut self) -> Token {
        let start_line = self.line;
        let start_col = self.col;
        let mut value = String::new();

        while let Some(ch) = self.peek() {
            if is_ident_continue(ch) {
                value.push(ch);
                self.advance();
            } else {
                break;
            }
        }

        let location = SourceLocation {
            line: start_line,
            col: start_col,
        };

        // Check for keywords
        match value.as_str() {
            "let" | "manau" | "设" | "させ" => Token::Let(location),
            "mut" => Token::Mut(location),
            "fn" | "karya" | "函数" | "関数" => Token::Fn(location),
            "if" | "yadi" | "如果" | "もし" => Token::If(location),
            "else" | "natra" | "否则" | "それ以外" => Token::Else(location),
            "while" | "jaba_samma" | "只要" | "間" => Token::While(location),
            "for" => Token::For(location),
            "in" => Token::In(location),
            "return" | "farkau" | "返回" | "戻る" => Token::Return(location),
            "try" => Token::Try(location),
            "catch" => Token::Catch(location),
            "throw" => Token::Throw(location),
            "break" => Token::Break(location),
            "continue" => Token::Continue(location),
            "struct" => Token::Struct(location),
            "use" => Token::Use(location),
            "capability" => Token::Capability(location),
            "async" => Token::Async(location),
            "await" => Token::Await(location),
            "spawn" => Token::Spawn(location),
            "yield" => Token::Yield(location),
            "new" => Token::New(location),
            "export" => Token::Export(location),
            "lang" => Token::Lang(location),
            "import" => Token::Import(location),
            "match" => Token::Match(location),
            "true" | "sahi" | "真" | "本当" => Token::Bool(true, location),
            "false" | "galat" | "假" | "偽" => Token::Bool(false, location),
            "null" => Token::Null(location),
            // Word forms of the logical operators (the guide documents them as
            // identical to `&&` / `||` / `!`).
            "and" | "or" | "not" if self.after_dot => Token::Ident(value, location),
            "and" => Token::And(location),
            "or" => Token::Or(location),
            "not" => Token::Not(location),
            _ => Token::Ident(value, location),
        }
    }

    fn read_comment(&mut self) -> Token {
        let start_line = self.line;
        let start_col = self.col;
        let mut value = String::new();
        self.advance(); // Skip second / (first was skipped in next_token)

        while let Some(ch) = self.peek() {
            if ch == '\n' {
                break;
            } else {
                value.push(ch);
                self.advance();
            }
        }

        Token::Comment(
            value,
            SourceLocation {
                line: start_line,
                col: start_col,
            },
        )
    }

    /// After reading `@<id>`, decide whether to enter polyglot raw-body mode.
    ///
    /// `@mcp`, `@cap`, `@lang`, `@git`, `@http`, `@file` are import keywords
    /// — they stay regular AtIdent tokens so the normal import parser can
    /// pick them up. Any other identifier (`@python`, `@javascript`, `@rust`,
    /// etc.) is treated as a polyglot block: if the next non-space char is
    /// `{`, the body up to the matching closing `}` is consumed as a single
    /// `LangBody` token. String literals inside the body (single/double/
    /// backtick quotes, plus Python triple quotes) are tracked so braces
    /// inside strings don't unbalance the count — and so are the language's
    /// comments, since a quote in a comment opens no string (see
    /// `comment_style`).
    fn maybe_consume_polyglot_body(
        &mut self,
        id: String,
        at_location: SourceLocation,
    ) -> Result<Token, ParseError> {
        // These @-names are NOT polyglot block starters — they are either import
        // keywords or AI-native manifest/annotation keywords.  Their `{` (if any)
        // must be parsed by the normal token stream, not consumed as a LangBody.
        const IMPORT_KEYWORDS: &[&str] = &[
            // import / capability keywords
            "mcp",
            "cap",
            "lang",
            "git",
            "http",
            "file",
            // AI-native annotation keywords (Step 2 — manifest + function annotations)
            "module",
            "invariant",
            "exhaustive-match-sites",
            "errors",
            "reads",
            "writes",
            "does-not-write",
            "covers",
            "relies-on",
            "complexity",
            // Phase 2a additions
            "wip",
            "temporary",
            "decision",
            // Phase 2b additions — mutation surface
            "invalidates",
            "must-call-before",
            "must-call-after",
            // COSM K1.2 — `@kind(…)` on a struct
            "kind",
        ];
        if IMPORT_KEYWORDS.contains(&id.as_str()) {
            return Ok(Token::AtIdent(id, at_location));
        }

        let saved = (self.pos, self.line, self.col);
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() {
                self.advance();
            } else {
                break;
            }
        }

        // Optional `[dep1, dep2]` dependency-annotation list (CRUSH-20,
        // extended by CRUSH-66): `@python[pypi:numpy@1.26, scipy] { ... }`.
        // Each entry is an OPAQUE `buckets` package spec — a bare bottle
        // alias (`openssl@^1.1`) or a registry spec (`pypi:six`,
        // `npm:is-number@7`). The lexer accepts the full spec character set
        // (see `is_dep_spec_char`) and passes the string through verbatim;
        // `bucket_exec` validates and provisions it. See
        // `Statement::LangBlock::deps`'s doc comment.
        let deps = if self.peek() == Some('[') {
            match self.read_dep_list() {
                Some(deps) => deps,
                None => {
                    // Malformed bracket list — bail to plain AtIdent and let
                    // the normal token stream surface a parse error on the
                    // stray `[`, same as any other unexpected-token case
                    // this function already defers.
                    self.pos = saved.0;
                    self.line = saved.1;
                    self.col = saved.2;
                    return Ok(Token::AtIdent(id, at_location));
                }
            }
        } else {
            Vec::new()
        };

        // Optional `-> name` / `-> (a, b)` output list (CRUSH-270). Only the
        // raw identifier names are captured here; the SDK's polyglot pass
        // checks each against the block's own bindings.
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() {
                self.advance();
            } else {
                break;
            }
        }
        let outputs = if self.peek() == Some('-') && self.peek_ahead(1) == Some('>') {
            self.advance(); // '-'
            self.advance(); // '>'
            match self.read_output_list() {
                Some(outputs) => outputs,
                None => {
                    // Malformed output list — restore and bail to a plain
                    // AtIdent so the normal token stream surfaces an error on
                    // the stray `-`, same as the malformed-bracket path.
                    self.pos = saved.0;
                    self.line = saved.1;
                    self.col = saved.2;
                    return Ok(Token::AtIdent(id, at_location));
                }
            }
        } else {
            Vec::new()
        };

        while let Some(ch) = self.peek() {
            if ch.is_whitespace() {
                self.advance();
            } else {
                break;
            }
        }

        if self.peek() != Some('{') {
            self.pos = saved.0;
            self.line = saved.1;
            self.col = saved.2;
            return Ok(Token::AtIdent(id, at_location));
        }

        let brace_loc = SourceLocation {
            line: self.line,
            col: self.col,
        };
        self.advance(); // consume opening '{'
        let body = self.read_lang_body(brace_loc, &id)?;
        self.pending = Some(Token::LangBody(body, brace_loc, deps, outputs));
        Ok(Token::AtIdent(id, at_location))
    }

    /// Read a `-> name` / `-> a, b` / `-> (a, b)` output list, starting just
    /// after the arrow has been consumed. Returns `None` on any malformed
    /// list (no identifier, a stray comma, an unclosed `(`) — the caller
    /// restores its checkpoint, same convention as `read_dep_list`.
    fn read_output_list(&mut self) -> Option<Vec<String>> {
        let mut outputs = Vec::new();
        while let Some(ch) = self.peek() {
            if ch.is_whitespace() {
                self.advance();
            } else {
                break;
            }
        }
        if self.peek() == Some('(') {
            self.advance(); // consume '('
            loop {
                while let Some(ch) = self.peek() {
                    if ch.is_whitespace() {
                        self.advance();
                    } else {
                        break;
                    }
                }
                outputs.push(self.read_output_ident()?);
                while let Some(ch) = self.peek() {
                    if ch.is_whitespace() {
                        self.advance();
                    } else {
                        break;
                    }
                }
                match self.peek() {
                    Some(',') => {
                        self.advance();
                    }
                    Some(')') => {
                        self.advance();
                        return Some(outputs);
                    }
                    _ => return None,
                }
            }
        } else {
            // Bare form: `-> a` or `-> a, b, c` — comma-separated names
            // terminated by the block's `{` (the caller checks for it). A
            // trailing comma leaves the next name missing, which fails the
            // same malformed-list bail as any other broken list.
            loop {
                while let Some(ch) = self.peek() {
                    if ch.is_whitespace() {
                        self.advance();
                    } else {
                        break;
                    }
                }
                let name = self.read_output_ident()?;
                outputs.push(name);
                while let Some(ch) = self.peek() {
                    if ch.is_whitespace() {
                        self.advance();
                    } else {
                        break;
                    }
                }
                match self.peek() {
                    Some(',') => {
                        self.advance();
                    }
                    _ => return Some(outputs),
                }
            }
        }
    }

    /// Read a bare identifier at the character level (letters/digits/`_`,
    /// same predicate as `read_identifier`), or `None` if the cursor isn't on
    /// one. Used by the `->` output-list parser, which runs in raw-body mode
    /// where the normal token stream isn't available.
    fn read_output_ident(&mut self) -> Option<String> {
        let mut name = String::new();
        while let Some(ch) = self.peek() {
            if is_ident_continue(ch) {
                name.push(ch);
                self.advance();
            } else {
                break;
            }
        }
        if name.is_empty() { None } else { Some(name) }
    }

    /// Read a `[dep1, dep2, ...]` bracketed dependency list starting at the
    /// opening `[` (not yet consumed). Returns `None` on any malformed list
    /// (no closing `]`, empty entry from a stray comma, unexpected char) —
    /// caller is responsible for restoring its own saved checkpoint in that
    /// case, same convention as the rest of this speculative-lookahead code.
    ///
    /// Each entry is an OPAQUE `buckets` package spec (CRUSH-66): a bare
    /// bottle alias (`openssl@^1.1`) or a registry spec (`pypi:six`,
    /// `npm:is-number@7`, scoped `npm:@scope/name`). The accepted character
    /// set is `is_dep_spec_char` — letters/digits plus `_ - . : @ /` — which
    /// covers every form `buckets::resolve_multi` understands. The string is
    /// passed through verbatim; semantic validation (e.g. rejecting scoped
    /// npm, which BUCKETS-15 v1 cannot resolve) happens in `bucket_exec`,
    /// which can raise a proper `SandboxSetup` diagnostic rather than
    /// silently dropping the dep here.
    fn read_dep_list(&mut self) -> Option<Vec<String>> {
        self.advance(); // consume '['
        let mut deps = Vec::new();
        loop {
            while let Some(ch) = self.peek() {
                if ch.is_whitespace() {
                    self.advance();
                } else {
                    break;
                }
            }
            match self.peek() {
                Some(']') => {
                    self.advance();
                    return Some(deps);
                }
                Some(ch) if Self::is_dep_spec_char(ch) => {
                    let mut name = String::new();
                    while let Some(ch) = self.peek() {
                        if Self::is_dep_spec_char(ch) {
                            name.push(ch);
                            self.advance();
                        } else {
                            break;
                        }
                    }
                    deps.push(name);
                    while let Some(ch) = self.peek() {
                        if ch.is_whitespace() {
                            self.advance();
                        } else {
                            break;
                        }
                    }
                    match self.peek() {
                        Some(',') => {
                            self.advance();
                        }
                        Some(']') => {
                            self.advance();
                            return Some(deps);
                        }
                        _ => return None,
                    }
                }
                _ => return None,
            }
        }
    }

    /// Characters legal inside a single `@lang[...]` dependency spec
    /// (CRUSH-66). Superset of the CRUSH-20 bottle-alias set (alphanumerics
    /// plus `_ - .`) extended with:
    /// - `:` — registry scheme (`pypi:`/`npm:`/`cargo:`),
    /// - `@` — version pin (`pkg@7`) and scoped npm (`@scope/name`),
    /// - `/` — scoped-package separator,
    /// - `^ ~ * = < >` — semver version-constraint operators, so a bare
    ///   bottle spec like `openssl@^1.1` (CRUSH-20's canonical example)
    ///   lexes intact rather than truncating at the constraint.
    ///
    /// Deliberately excludes `,` `[` `]` `{` `}` and whitespace so the
    /// bracketed list structure stays unambiguous (a `,` ends an entry; a
    /// `]` ends the list). Multi-range constraints that need spaces or
    /// commas (`>=1.0 <2.0`, `1.x || 2.x`) are not expressible in a bracket
    /// list — use a single contiguous constraint.
    fn is_dep_spec_char(ch: char) -> bool {
        ch.is_alphanumeric()
            || matches!(
                ch,
                '_' | '-' | '.' | ':' | '@' | '/' | '^' | '~' | '*' | '=' | '<' | '>'
            )
    }

    /// Read the raw body of a polyglot block starting at depth 1 (caller
    /// has already consumed the opening `{`). Returns the body text with
    /// the closing `}` consumed but not included.
    fn read_lang_body(&mut self, start: SourceLocation, lang: &str) -> Result<String, ParseError> {
        let comments = comment_style(lang);
        let mut body = String::new();
        let mut depth: usize = 1;
        // Depths at which a shell `${` opened. Inside a parameter expansion
        // `#` is an operator or plain text (`${#x}`, `${x:-a #b}`), never a
        // comment.
        let mut expansions: Vec<usize> = Vec::new();
        // The last character scanned outside a string or comment, for the
        // word-start check `CommentStyle::HashAtWordStart` needs.
        let mut prev: Option<char> = None;

        while let Some(ch) = self.peek() {
            match ch {
                '{' => {
                    depth += 1;
                    if comments == CommentStyle::HashAtWordStart && prev == Some('$') {
                        expansions.push(depth);
                    }
                    body.push(ch);
                    self.advance();
                    prev = Some(ch);
                }
                '}' => {
                    if expansions.last() == Some(&depth) {
                        expansions.pop();
                    }
                    depth -= 1;
                    if depth == 0 {
                        self.advance();
                        return Ok(body);
                    }
                    body.push(ch);
                    self.advance();
                    prev = Some(ch);
                }
                '"' | '\'' => {
                    let quote = ch;
                    if self.peek_ahead(1) == Some(quote) && self.peek_ahead(2) == Some(quote) {
                        self.consume_triple_quoted(&mut body, quote)?;
                    } else {
                        self.consume_quoted(&mut body, quote)?;
                    }
                    prev = Some(quote);
                }
                '`' => {
                    self.consume_quoted(&mut body, '`')?;
                    prev = Some('`');
                }
                '/' if comments == CommentStyle::Slash && self.peek_ahead(1) == Some('/') => {
                    self.consume_line_comment(&mut body);
                    prev = None;
                }
                '/' if comments == CommentStyle::Slash && self.peek_ahead(1) == Some('*') => {
                    self.consume_block_comment(&mut body)?;
                    prev = None;
                }
                '#' if comments == CommentStyle::Hash
                    || (comments == CommentStyle::HashAtWordStart
                        && expansions.is_empty()
                        && hash_starts_a_word(prev)) =>
                {
                    self.consume_line_comment(&mut body);
                    prev = None;
                }
                _ => {
                    body.push(ch);
                    self.advance();
                    prev = Some(ch);
                }
            }
        }

        Err(ParseError::UnexpectedEOF {
            line: start.line,
            col: start.col,
        })
    }

    fn consume_quoted(&mut self, body: &mut String, quote: char) -> Result<(), ParseError> {
        let start_line = self.line;
        let start_col = self.col;
        body.push(quote);
        self.advance(); // opening quote
        while let Some(ch) = self.peek() {
            if ch == '\\' {
                body.push(ch);
                self.advance();
                if let Some(escaped) = self.peek() {
                    body.push(escaped);
                    self.advance();
                }
                continue;
            }
            body.push(ch);
            self.advance();
            if ch == quote {
                return Ok(());
            }
        }
        Err(ParseError::UnterminatedString {
            line: start_line,
            col: start_col,
        })
    }

    fn consume_triple_quoted(&mut self, body: &mut String, quote: char) -> Result<(), ParseError> {
        let start_line = self.line;
        let start_col = self.col;
        for _ in 0..3 {
            body.push(quote);
            self.advance();
        }
        while let Some(ch) = self.peek() {
            if ch == quote && self.peek_ahead(1) == Some(quote) && self.peek_ahead(2) == Some(quote)
            {
                for _ in 0..3 {
                    body.push(quote);
                    self.advance();
                }
                return Ok(());
            }
            body.push(ch);
            self.advance();
        }
        Err(ParseError::UnterminatedString {
            line: start_line,
            col: start_col,
        })
    }

    /// Consume a line comment (`// …` or `# …`) verbatim, up to but not
    /// including the newline — the main scan pushes that itself.
    fn consume_line_comment(&mut self, body: &mut String) {
        while let Some(ch) = self.peek() {
            if ch == '\n' {
                break;
            }
            body.push(ch);
            self.advance();
        }
    }

    /// Consume a `/* … */` block comment verbatim, delimiters included.
    fn consume_block_comment(&mut self, body: &mut String) -> Result<(), ParseError> {
        let open_line = self.line;
        let open_col = self.col;
        for _ in 0..2 {
            if let Some(ch) = self.peek() {
                body.push(ch);
                self.advance();
            }
        }
        while let Some(ch) = self.peek() {
            body.push(ch);
            self.advance();
            if ch == '*' && self.peek() == Some('/') {
                body.push('/');
                self.advance();
                return Ok(());
            }
        }
        Err(ParseError::UnexpectedToken {
            line: open_line,
            col: open_col,
            msg: "unterminated block comment (no `*/` before the end of the block)".to_string(),
        })
    }

    pub fn next_token(&mut self) -> Result<Token, ParseError> {
        let token = self.next_token_inner()?;
        self.after_dot = matches!(token, Token::Dot(_));
        Ok(token)
    }

    fn next_token_inner(&mut self) -> Result<Token, ParseError> {
        if let Some(buffered) = self.pending.take() {
            return Ok(buffered);
        }

        self.skip_whitespace();

        let ch = match self.peek() {
            Some(c) => c,
            None => {
                return Ok(Token::EOF(SourceLocation {
                    line: self.line,
                    col: self.col,
                }));
            }
        };

        let location = SourceLocation {
            line: self.line,
            col: self.col,
        };

        match ch {
            '\n' => {
                self.advance();
                Ok(Token::Newline(location))
            }
            // #557: `"""..."""` / `'''...'''` are not in the language (the guide:
            // "Triple-quoted strings are parse errors"). Lexed as quotes they
            // became `""`, `"..."`, `""` and ran as the empty string; refuse
            // them at the opening quote instead.
            '"' | '\'' if self.peek_ahead(1) == Some(ch) && self.peek_ahead(2) == Some(ch) => {
                Err(ParseError::UnexpectedToken {
                    line: location.line,
                    col: location.col,
                    msg: format!(
                        "triple-quoted strings ({ch}{ch}{ch}...{ch}{ch}{ch}) are not supported; \
                         use a {ch}...{ch} string, which may span lines"
                    ),
                })
            }
            '"' => self.read_string(),
            '\'' => self.read_quoted('\''),
            '0'..='9' => self.read_number(),
            // `b"..."`: bytes literals have no runtime type yet (the guide lists
            // them as not available). Say so instead of "Undefined variable: b".
            'b' if self.peek_ahead(1) == Some('"') => Err(ParseError::UnexpectedToken {
                line: location.line,
                col: location.col,
                msg: "bytes literals (b\"...\") are not supported yet; use a string, or an array of byte values".to_string(),
            }),
            c if is_ident_start(c) => Ok(self.read_identifier()),
            '+' => {
                self.advance();
                Ok(Token::Plus(location))
            }
            '-' => {
                self.advance();
                if self.peek() == Some('>') {
                    self.advance();
                    Ok(Token::Arrow(location))
                } else {
                    Ok(Token::Minus(location))
                }
            }
            '*' => {
                self.advance();
                Ok(Token::Star(location))
            }
            '/' => {
                self.advance();
                if self.peek() == Some('/') {
                    Ok(self.read_comment())
                } else {
                    Ok(Token::Slash(location))
                }
            }
            '%' => {
                self.advance();
                Ok(Token::Percent(location))
            }
            '(' => {
                self.advance();
                Ok(Token::LParen(location))
            }
            ')' => {
                self.advance();
                Ok(Token::RParen(location))
            }
            '{' => {
                self.advance();
                Ok(Token::LBrace(location))
            }
            '}' => {
                self.advance();
                Ok(Token::RBrace(location))
            }
            '[' => {
                self.advance();
                Ok(Token::LBracket(location))
            }
            ']' => {
                self.advance();
                Ok(Token::RBracket(location))
            }
            ',' => {
                self.advance();
                Ok(Token::Comma(location))
            }
            ';' => {
                self.advance();
                Ok(Token::Semicolon(location))
            }
            '?' => {
                self.advance();
                Ok(Token::Question(location))
            }
            ':' => {
                self.advance();
                if self.peek() == Some(':') {
                    self.advance();
                    Ok(Token::DoubleColon(location))
                } else {
                    Ok(Token::Colon(location))
                }
            }
            '.' => {
                self.advance();
                if self.peek() == Some('.') {
                    self.advance();
                    if self.peek() == Some('=') {
                        self.advance();
                        Ok(Token::DotDotEq(location))
                    } else {
                        Ok(Token::DotDot(location))
                    }
                } else {
                    Ok(Token::Dot(location))
                }
            }
            '=' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::Eq(location))
                } else if self.peek() == Some('>') {
                    self.advance();
                    Ok(Token::FatArrow(location))
                } else {
                    Ok(Token::Assign(location))
                }
            }
            '!' => {
                self.advance();
                if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::Neq(location))
                } else {
                    Ok(Token::Not(location))
                }
            }
            '<' => {
                self.advance();
                if self.peek() == Some('<') {
                    self.advance();
                    Ok(Token::Shl(location))
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::Lte(location))
                } else {
                    Ok(Token::Lt(location))
                }
            }
            '>' => {
                self.advance();
                if self.peek() == Some('>') {
                    self.advance();
                    Ok(Token::Shr(location))
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::Gte(location))
                } else {
                    Ok(Token::Gt(location))
                }
            }
            '&' => {
                self.advance();
                if self.peek() == Some('&') {
                    self.advance();
                    Ok(Token::And(location))
                } else {
                    Ok(Token::BitAnd(location))
                }
            }
            '^' => {
                self.advance();
                Ok(Token::BitXor(location))
            }
            '~' => {
                self.advance();
                Ok(Token::BitNot(location))
            }
            '|' => {
                self.advance();
                if self.peek() == Some('>') {
                    self.advance();
                    Ok(Token::Pipe(location))
                } else if self.peek() == Some('|') {
                    self.advance();
                    Ok(Token::Or(location))
                } else {
                    Ok(Token::Bar(location)) // `|`: lambda parameter delimiters (#78)
                }
            }
            '#' => {
                // Single-line comment (same as //)
                self.advance();
                let mut value = String::new();
                while let Some(ch) = self.peek() {
                    if ch == '\n' {
                        break;
                    }
                    value.push(ch);
                    self.advance();
                }
                Ok(Token::Comment(value, location))
            }
            '@' => {
                self.advance();
                let id = self.read_at_identifier();
                if id.is_empty() {
                    let line = self.line;
                    let col = self.col;
                    Err(ParseError::UnexpectedToken {
                        line,
                        col,
                        msg: "Expected identifier after @".to_string(),
                    })
                } else {
                    self.maybe_consume_polyglot_body(id, location)
                }
            }
            _ => {
                let line = self.line;
                let col = self.col;
                self.advance();
                Err(ParseError::UnexpectedToken {
                    line,
                    col,
                    msg: format!("Unexpected character: {}", describe_char(ch)),
                })
            }
        }
    }

    /// Tokenize entire input into a vector
    pub fn tokenize(&mut self) -> Result<Vec<Token>, ParseError> {
        let mut tokens = Vec::new();
        loop {
            let token = self.next_token()?;
            if matches!(token, Token::EOF(_)) {
                tokens.push(token);
                break;
            }
            tokens.push(token);
        }
        Ok(tokens)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lex_int() {
        let mut lexer = Lexer::new("42");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Int(42, SourceLocation { line: 1, col: 1 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::EOF(SourceLocation { line: 1, col: 3 })
        );
    }

    #[test]
    #[allow(clippy::approx_constant)] // the fixture lexes the literal "3.14"
    fn test_lex_float() {
        let mut lexer = Lexer::new("3.14");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Float(3.14, SourceLocation { line: 1, col: 1 })
        );
    }

    #[test]
    fn test_lex_float_with_exponent() {
        // CRUSH-221: `[0-9]+(\.[0-9]+)?[eE][+-]?[0-9]+` lexes as one Float.
        let cases: &[(&str, f64)] = &[
            ("1e10", 1e10),
            ("1E10", 1e10),
            ("1.5e10", 1.5e10),
            ("1.5E10", 1.5e10),
            ("1e-7", 1e-7),
            ("1E-7", 1e-7),
            ("2.5e+3", 2.5e3),
            ("2.5E+3", 2.5e3),
            ("0e0", 0.0),
        ];
        for (source, expected) in cases {
            let mut lexer = Lexer::new(source);
            match lexer.next_token().unwrap() {
                Token::Float(value, SourceLocation { line: 1, col: 1 }) => {
                    assert_eq!(value, *expected, "lexing `{source}`");
                }
                other => panic!("expected Float for `{source}`, got {other:?}"),
            }
            assert!(
                matches!(lexer.next_token().unwrap(), Token::EOF(_)),
                "the rest of `{source}` should be EOF"
            );
        }
    }

    #[test]
    fn test_lex_malformed_exponent_is_a_lexer_error() {
        // An `e`/`E` glued to digits must start a complete exponent. Anything
        // else is an InvalidNumber naming the whole literal, not a silent
        // `Int Ident` split.
        for source in [
            "1e", "1e+", "1E-", "1ex", "3e", "1.5e", "1.5e+", "1e5e5", "1.e5", "1.e+5",
        ] {
            let mut lexer = Lexer::new(source);
            match lexer.next_token() {
                Err(ParseError::InvalidNumber {
                    line: 1,
                    col: 1,
                    value,
                }) => {
                    assert_eq!(value, source, "diagnostic for `{source}`");
                }
                other => panic!("expected InvalidNumber for `{source}`, got {other:?}"),
            }
        }
    }

    #[test]
    fn test_lex_dot_without_exponent_is_unchanged() {
        // `e` after a dot that is not an exponent is still field access, so
        // these keep the pre-CRUSH-221 token stream.
        let mut lexer = Lexer::new("1.e");
        assert!(matches!(lexer.next_token().unwrap(), Token::Int(1, _)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Dot(_)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Ident(..)));
        let mut lexer = Lexer::new("1.foo");
        assert!(matches!(lexer.next_token().unwrap(), Token::Int(1, _)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Dot(_)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Ident(..)));
        // `.5` never was a float literal and still is not.
        let mut lexer = Lexer::new(".5");
        assert!(matches!(lexer.next_token().unwrap(), Token::Dot(_)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Int(5, _)));
    }

    #[test]
    fn test_lex_string() {
        let mut lexer = Lexer::new("\"hello world\"");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::String(
                "hello world".to_string(),
                SourceLocation { line: 1, col: 1 }
            )
        );
    }

    #[test]
    fn test_lex_keywords() {
        let mut lexer = Lexer::new("let fn if else return");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Let(SourceLocation { line: 1, col: 1 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Fn(SourceLocation { line: 1, col: 5 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::If(SourceLocation { line: 1, col: 8 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Else(SourceLocation { line: 1, col: 11 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Return(SourceLocation { line: 1, col: 16 })
        );
    }

    #[test]
    fn test_lex_operators() {
        let mut lexer = Lexer::new("+ - * / == != < > <= >= && || |> ->");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Plus(SourceLocation { line: 1, col: 1 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Minus(SourceLocation { line: 1, col: 3 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Star(SourceLocation { line: 1, col: 5 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Slash(SourceLocation { line: 1, col: 7 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Eq(SourceLocation { line: 1, col: 9 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Neq(SourceLocation { line: 1, col: 12 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Lt(SourceLocation { line: 1, col: 15 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Gt(SourceLocation { line: 1, col: 17 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Lte(SourceLocation { line: 1, col: 19 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Gte(SourceLocation { line: 1, col: 22 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::And(SourceLocation { line: 1, col: 25 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Or(SourceLocation { line: 1, col: 28 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Pipe(SourceLocation { line: 1, col: 31 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Arrow(SourceLocation { line: 1, col: 34 })
        );
    }

    #[test]
    fn test_lex_bitwise_operators() {
        // CRUSH-378: `& | ^ << >> ~` lex as their own tokens. `|` stays
        // Bar (lambda delimiters share the spelling); `&&`, `||`, `|>`,
        // `<=`, `>=` keep their two-char tokens, and a bare `<`/`>` is
        // still a comparison, not half a shift.
        let mut lexer = Lexer::new("& | ^ << >> ~");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::BitAnd(SourceLocation { line: 1, col: 1 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Bar(SourceLocation { line: 1, col: 3 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::BitXor(SourceLocation { line: 1, col: 5 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Shl(SourceLocation { line: 1, col: 7 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Shr(SourceLocation { line: 1, col: 10 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::BitNot(SourceLocation { line: 1, col: 13 })
        );
        assert!(matches!(lexer.next_token().unwrap(), Token::EOF(_)));

        let mut lexer = Lexer::new("a&b && c||d |> e <= f >= g < h > i");
        assert!(matches!(lexer.next_token().unwrap(), Token::Ident(..)));
        assert!(matches!(lexer.next_token().unwrap(), Token::BitAnd(_)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Ident(..)));
        assert!(matches!(lexer.next_token().unwrap(), Token::And(_)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Ident(..)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Or(_)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Ident(..)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Pipe(_)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Ident(..)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Lte(_)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Ident(..)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Gte(_)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Ident(..)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Lt(_)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Ident(..)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Gt(_)));
        assert!(matches!(lexer.next_token().unwrap(), Token::Ident(..)));
    }

    #[test]
    fn test_lex_comment() {
        let mut lexer = Lexer::new("// this is a comment\n42");
        match lexer.next_token().unwrap() {
            Token::Comment(s, _) => assert_eq!(s, " this is a comment"),
            _ => panic!("Expected comment"),
        }
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Newline(SourceLocation { line: 1, col: 21 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Int(42, SourceLocation { line: 2, col: 1 })
        );
    }

    /// CRUSH-66: a `pypi:` registry spec survives lexing as an opaque dep.
    #[test]
    fn test_lex_lang_block_with_pypi_dep() {
        let mut lexer = Lexer::new("@python[pypi:six] { pass }");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::AtIdent("python".to_string(), SourceLocation { line: 1, col: 1 })
        );
        match lexer.next_token().unwrap() {
            Token::LangBody(body, _, deps, _) => {
                assert_eq!(deps, vec!["pypi:six".to_string()]);
                assert_eq!(body.trim(), "pass");
            }
            other => panic!("expected LangBody, got {other:?}"),
        }
    }

    /// CRUSH-66: an `npm:` spec with an `@version` pin survives lexing.
    #[test]
    fn test_lex_lang_block_with_npm_versioned_dep() {
        let mut lexer = Lexer::new("@javascript[npm:is-number@7] { x }");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::AtIdent("javascript".to_string(), SourceLocation { line: 1, col: 1 })
        );
        match lexer.next_token().unwrap() {
            Token::LangBody(_, _, deps, _) => {
                assert_eq!(deps, vec!["npm:is-number@7".to_string()]);
            }
            other => panic!("expected LangBody, got {other:?}"),
        }
    }

    /// CRUSH-66: a mixed list (registry + bare bottle + pinned bottle) lexes
    /// in order, comma-separated.
    #[test]
    fn test_lex_lang_block_with_multiple_mixed_deps() {
        let mut lexer = Lexer::new("@python[pypi:numpy@1.26, scipy, openssl@^1.1] { pass }");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::AtIdent("python".to_string(), SourceLocation { line: 1, col: 1 })
        );
        match lexer.next_token().unwrap() {
            Token::LangBody(_, _, deps, _) => {
                assert_eq!(
                    deps,
                    vec![
                        "pypi:numpy@1.26".to_string(),
                        "scipy".to_string(),
                        "openssl@^1.1".to_string(),
                    ]
                );
            }
            other => panic!("expected LangBody, got {other:?}"),
        }
    }

    /// CRUSH-66: a scoped npm spec (`npm:@scope/name`) is LEXED verbatim —
    /// the lexer accepts `@`/`/`; rejecting it is `bucket_exec`'s job (it
    /// raises a clear `SandboxSetup` error, since BUCKETS-15 v1 can't
    /// resolve scoped packages).
    #[test]
    fn test_lex_lang_block_with_scoped_npm_dep_is_passed_through() {
        let mut lexer = Lexer::new("@javascript[npm:@types/node] { x }");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::AtIdent("javascript".to_string(), SourceLocation { line: 1, col: 1 })
        );
        match lexer.next_token().unwrap() {
            Token::LangBody(_, _, deps, _) => {
                assert_eq!(deps, vec!["npm:@types/node".to_string()]);
            }
            other => panic!("expected LangBody, got {other:?}"),
        }
    }

    /// Regression: a polyglot block with no `[...]` list still yields an
    /// empty deps vec (CRUSH-20 behavior unchanged).
    #[test]
    fn test_lex_lang_block_without_deps_has_empty_deps() {
        let mut lexer = Lexer::new("@python { pass }");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::AtIdent("python".to_string(), SourceLocation { line: 1, col: 1 })
        );
        match lexer.next_token().unwrap() {
            Token::LangBody(_, _, deps, _) => assert!(deps.is_empty()),
            other => panic!("expected LangBody, got {other:?}"),
        }
    }

    /// CRUSH-270: a `-> name` output list is captured on the LangBody token.
    #[test]
    fn test_lex_lang_block_with_single_output() {
        let mut lexer = Lexer::new("@python -> total { pass }");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::AtIdent("python".to_string(), SourceLocation { line: 1, col: 1 })
        );
        match lexer.next_token().unwrap() {
            Token::LangBody(_, _, deps, outputs) => {
                assert!(deps.is_empty());
                assert_eq!(outputs, vec!["total".to_string()]);
            }
            other => panic!("expected LangBody, got {other:?}"),
        }
    }

    /// CRUSH-270: a `-> (a, b)` multi-output list is captured in order.
    #[test]
    fn test_lex_lang_block_with_multi_output() {
        let mut lexer = Lexer::new("@python -> (mean, stdev) { pass }");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::AtIdent("python".to_string(), SourceLocation { line: 1, col: 1 })
        );
        match lexer.next_token().unwrap() {
            Token::LangBody(_, _, deps, outputs) => {
                assert!(deps.is_empty());
                assert_eq!(outputs, vec!["mean".to_string(), "stdev".to_string()]);
            }
            other => panic!("expected LangBody, got {other:?}"),
        }
    }

    /// CRUSH-358: the documented bare multi-output form `-> a, b` (no
    /// parentheses) is captured in order, same as the parenthesized form.
    #[test]
    fn test_lex_lang_block_with_bare_multi_output() {
        let mut lexer = Lexer::new("@python -> a, b { pass }");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::AtIdent("python".to_string(), SourceLocation { line: 1, col: 1 })
        );
        match lexer.next_token().unwrap() {
            Token::LangBody(_, _, deps, outputs) => {
                assert!(deps.is_empty());
                assert_eq!(outputs, vec!["a".to_string(), "b".to_string()]);
            }
            other => panic!("expected LangBody, got {other:?}"),
        }
    }

    /// CRUSH-358: three bare outputs keep declaration order.
    #[test]
    fn test_lex_lang_block_with_bare_three_outputs() {
        let mut lexer = Lexer::new("@javascript -> a, b, c { pass }");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::AtIdent("javascript".to_string(), SourceLocation { line: 1, col: 1 })
        );
        match lexer.next_token().unwrap() {
            Token::LangBody(_, _, _, outputs) => {
                assert_eq!(
                    outputs,
                    vec!["a".to_string(), "b".to_string(), "c".to_string()]
                );
            }
            other => panic!("expected LangBody, got {other:?}"),
        }
    }

    /// CRUSH-270: `->` works alongside a `[deps]` list.
    #[test]
    fn test_lex_lang_block_with_deps_and_outputs() {
        let mut lexer = Lexer::new("@python[pypi:numpy] -> total { pass }");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::AtIdent("python".to_string(), SourceLocation { line: 1, col: 1 })
        );
        match lexer.next_token().unwrap() {
            Token::LangBody(_, _, deps, outputs) => {
                assert_eq!(deps, vec!["pypi:numpy".to_string()]);
                assert_eq!(outputs, vec!["total".to_string()]);
            }
            other => panic!("expected LangBody, got {other:?}"),
        }
    }
    #[test]
    fn test_lex_dotdoteq() {
        let mut lexer = Lexer::new("1..=5");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Int(1, SourceLocation { line: 1, col: 1 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::DotDotEq(SourceLocation { line: 1, col: 2 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Int(5, SourceLocation { line: 1, col: 5 })
        );
    }

    #[test]
    fn test_lex_hex_literal() {
        let mut lexer = Lexer::new("0xFF");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Int(255, SourceLocation { line: 1, col: 1 })
        );
    }

    #[test]
    fn test_lex_hex_lowercase() {
        let mut lexer = Lexer::new("0xdeadbeef");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Int(0xdeadbeef, SourceLocation { line: 1, col: 1 })
        );
    }

    #[test]
    fn test_lex_hex_zero() {
        let mut lexer = Lexer::new("0x0");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Int(0, SourceLocation { line: 1, col: 1 })
        );
    }

    #[test]
    fn test_lex_binary_literal() {
        let mut lexer = Lexer::new("0b1010");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Int(10, SourceLocation { line: 1, col: 1 })
        );
    }

    #[test]
    fn test_lex_dotdot_still_works() {
        let mut lexer = Lexer::new("1..5");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Int(1, SourceLocation { line: 1, col: 1 })
        );
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::DotDot(SourceLocation { line: 1, col: 2 })
        );
    }

    #[test]
    fn test_lex_binary_all_ones() {
        let mut lexer = Lexer::new("0b11111111");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Int(255, SourceLocation { line: 1, col: 1 })
        );
    }

    #[test]
    fn test_lex_hex_stops_at_non_hexdigit() {
        // 0xFF followed by 'g' lexes as 255 then an identifier
        let mut lexer = Lexer::new("0xFFg");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Int(255, SourceLocation { line: 1, col: 1 })
        );
        match lexer.next_token().unwrap() {
            Token::Ident(name, _) => assert_eq!(name, "g"),
            other => panic!("expected Ident, got {other:?}"),
        }
    }

    #[test]
    fn test_lex_bare_hex_prefix_is_error() {
        let mut lexer = Lexer::new("0x");
        assert!(lexer.next_token().is_err());
    }

    #[test]
    fn test_lex_bare_binary_prefix_is_error() {
        let mut lexer = Lexer::new("0b");
        assert!(lexer.next_token().is_err());
    }

    #[test]
    fn test_lex_binary_rejects_2() {
        // 0b102: '2' is not a binary digit, so this lexes as 2 then '2'
        let mut lexer = Lexer::new("0b102");
        assert_eq!(
            lexer.next_token().unwrap(),
            Token::Int(2, SourceLocation { line: 1, col: 1 })
        );
    }

    /// The error a triple quote at `(line, col)` must produce (#557).
    fn assert_triple_quote_error(result: Result<Token, ParseError>, at: (usize, usize)) {
        match result {
            Err(ParseError::UnexpectedToken { line, col, msg }) => {
                assert_eq!((line, col), at);
                assert!(msg.contains("triple-quoted strings"), "{msg}");
            }
            other => panic!("expected a triple-quote error, got {other:?}"),
        }
    }

    /// #557: `"""hello"""` used to lex as `""`, `"hello"`, `""` and run as the
    /// empty string. A triple quote is refused at the opening quote.
    #[test]
    fn test_lex_triple_double_quote_is_error() {
        let mut lexer = Lexer::new(r#"let s = """hello""""#);
        for _ in 0..3 {
            lexer.next_token().unwrap(); // let s =
        }
        assert_triple_quote_error(lexer.next_token(), (1, 9));
    }

    #[test]
    fn test_lex_triple_single_quote_is_error() {
        let mut lexer = Lexer::new("\n  '''x'''");
        lexer.next_token().unwrap(); // newline
        assert_triple_quote_error(lexer.next_token(), (2, 3));
    }

    /// The empty string, and an escaped quote right after the opening quote,
    /// are not triple quotes.
    #[test]
    fn test_lex_empty_and_escaped_quote_strings_unaffected() {
        let mut lexer = Lexer::new(r#""" '' "\"\"" '\'\''"#);
        let strings: Vec<String> = (0..4)
            .map(|_| match lexer.next_token().unwrap() {
                Token::String(s, _) => s,
                other => panic!("expected a string, got {other:?}"),
            })
            .collect();
        assert_eq!(strings, ["", "", "\"\"", "''"]);
    }

    #[test]
    fn test_lex_unicode_escapes() {
        let mut lexer = Lexer::new(r#""caf\u00e9" "\U0001F600" "\u{1F600}""#);
        let strings: Vec<String> = (0..3)
            .map(|_| match lexer.next_token().unwrap() {
                Token::String(s, _) => s,
                other => panic!("expected a string, got {other:?}"),
            })
            .collect();
        assert_eq!(strings, ["café", "😀", "😀"]);
    }

    #[test]
    fn test_lex_invalid_unicode_escapes_error() {
        for bad in [
            r#""\u00""#,
            r#""\uZZZZ""#,
            r#""\uD800""#,
            r#""\u{}""#,
            r#""\u{110000}""#,
            r#""\u{41"#,
            r#""\U0001""#,
            r#""C:\Users\name""#,
            r#""\user""#,
            r#""a\u0000b""#,
            r#""\u{0}""#,
            r#""\U00000000""#,
        ] {
            let mut lexer = Lexer::new(bad);
            assert!(
                lexer.next_token().is_err(),
                "expected error for invalid escape {bad}"
            );
        }
    }

    /// #648: `\xHH` names an ASCII character, in both quote styles.
    #[test]
    fn test_lex_hex_escapes() {
        let mut lexer = Lexer::new(r#""\x41\x7a" '\x21'"#);
        let strings: Vec<String> = (0..2)
            .map(|_| match lexer.next_token().unwrap() {
                Token::String(s, _) => s,
                other => panic!("expected a string, got {other:?}"),
            })
            .collect();
        assert_eq!(strings, ["Az", "!"]);
    }

    /// #648: an unknown escape used to drop the backslash (`"a\qb"` was
    /// `"aqb"`). It is now a lex error that names the escape and its position.
    #[test]
    fn test_lex_unknown_escapes_error() {
        for (bad, esc) in [
            (r#""a\qb""#, "\\q"),
            (r#"'a\qb'"#, "\\q"),
            (r#""\d+""#, "\\d"),
            (r#""\0""#, "\\0"),
            (r#""\$x""#, "\\$"),
        ] {
            let err = Lexer::new(bad).next_token().unwrap_err().to_string();
            assert!(
                err.contains(&format!("unknown string escape `{esc}`")),
                "{bad}: {err}"
            );
            assert!(err.contains("line 1, column"), "{bad}: {err}");
        }
        for bad in [
            r#""\x4""#,
            r#""\xZZ""#,
            r#""\x00""#,
            r#""\x80""#,
            r#""\xff""#,
        ] {
            assert!(
                Lexer::new(bad).next_token().is_err(),
                "expected error for invalid hex escape {bad}"
            );
        }
        // A backslash before a line break is named, not printed raw.
        let err = Lexer::new("\"a\\\nb\"")
            .next_token()
            .unwrap_err()
            .to_string();
        assert!(err.contains("a backslash before U+000A"), "{err}");
        assert!(!err.contains('\n'), "{err}");
        let err = Lexer::new(r#""\xe9""#)
            .next_token()
            .unwrap_err()
            .to_string();
        assert!(err.contains("\\u{E9}"), "{err}");
    }

    /// crush-ast#616: a `'` inside a JS comment must not open a string span.
    /// It used to swallow code until the next quote, and the capture failed
    /// with `Unterminated string` (or cut the body at the wrong `}`) — five
    /// node-corpus programs were false-loud as `@javascript` blocks.
    #[test]
    fn test_lex_lang_body_ignores_quotes_in_line_comments() {
        // The apostrophe in the comment pairs with `'kept'`'s opening quote;
        // every later quote then pairs shifted, and the final span ran to EOF.
        let mut lexer = Lexer::new(
            r#"@javascript {
// doesn't overwrite an outer `e`.
let e = 'kept';
console.log(e);
}"#,
        );
        lexer.next_token().unwrap(); // @javascript
        match lexer.next_token().unwrap() {
            Token::LangBody(body, _, _, _) => assert_eq!(
                body,
                "\n// doesn't overwrite an outer `e`.\nlet e = 'kept';\nconsole.log(e);\n"
            ),
            other => panic!("expected LangBody, got {other:?}"),
        }
    }

    /// Braces inside comments and strings never count, in combination: the
    /// block comment's `{` and `'`, and the `}` inside the string, are all
    /// inert — the block closes at the real closing brace.
    #[test]
    fn test_lex_lang_body_block_comment_and_string_braces() {
        let mut lexer = Lexer::new(
            r#"@javascript {
/* don't { count */
let o = { a: '}' };
}"#,
        );
        lexer.next_token().unwrap(); // @javascript
        match lexer.next_token().unwrap() {
            Token::LangBody(body, _, _, _) => {
                assert_eq!(body, "\n/* don't { count */\nlet o = { a: '}' };\n")
            }
            other => panic!("expected LangBody, got {other:?}"),
        }
    }

    /// A `/*` with no `*/` is a syntax error in every Slash-style language;
    /// refuse it at the `/*` instead of capturing a broken body. The error
    /// surfaces on the first `next_token()`: the `@javascript` token is
    /// produced only after the body has been read ahead.
    #[test]
    fn test_lex_lang_body_unterminated_block_comment_is_an_error() {
        let mut lexer = Lexer::new("@javascript {\n/* no end\nlet x = 1;\n}");
        match lexer.next_token() {
            Err(ParseError::UnexpectedToken { line, col, msg }) => {
                assert_eq!((line, col), (2, 1));
                assert!(msg.contains("unterminated block comment"), "{msg}");
            }
            other => panic!("expected an unterminated-comment error, got {other:?}"),
        }
    }

    /// Python: a quote in a `#` comment (trailing or whole-line) opens no
    /// string span; the `{` in the comment doesn't count either.
    #[test]
    fn test_lex_lang_body_python_hash_comment_with_quote() {
        let mut lexer = Lexer::new(
            r#"@python {
x = 1  # don't { panic
print(x)
}"#,
        );
        lexer.next_token().unwrap(); // @python
        match lexer.next_token().unwrap() {
            Token::LangBody(body, _, _, _) => {
                assert_eq!(body, "\nx = 1  # don't { panic\nprint(x)\n");
            }
            other => panic!("expected LangBody, got {other:?}"),
        }
    }

    /// Bash/Zsh: `#` comments only where a word can start. A comment
    /// apostrophe opens no span — but `$#` is not a comment, so a quote
    /// after it still opens one and its braces stay inert.
    #[test]
    fn test_lex_lang_body_bash_hash_comments_only_at_word_start() {
        let mut lexer = Lexer::new(
            r#"@bash {
# don't { panic
echo done
}"#,
        );
        lexer.next_token().unwrap(); // @bash
        match lexer.next_token().unwrap() {
            Token::LangBody(body, _, _, _) => {
                assert_eq!(body, "\n# don't { panic\necho done\n");
            }
            other => panic!("expected LangBody, got {other:?}"),
        }
        let mut lexer = Lexer::new(
            r#"@bash {
echo $# 'a{b}'
}"#,
        );
        lexer.next_token().unwrap(); // @bash
        match lexer.next_token().unwrap() {
            Token::LangBody(body, _, _, _) => {
                assert_eq!(body, "\necho $# 'a{b}'\n");
            }
            other => panic!("expected LangBody, got {other:?}"),
        }
    }
}
