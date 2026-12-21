use rustyline::completion::{Completer, FilenameCompleter, Pair};
use rustyline::highlight::{Highlighter, MatchingBracketHighlighter};
use rustyline::hint::{Hinter, HistoryHinter};
use rustyline::validate::{
    MatchingBracketValidator, ValidationContext, ValidationResult, Validator,
};
use rustyline::{Context, Helper, Result};
use std::borrow::Cow;
use std::collections::BTreeSet;

const KEYWORDS: &[&str] = &[
    "fn", "let", "if", "else", "while", "for", "in", "return", "true", "false", "null", "struct",
    "impl", "trait", "pub", "import", "as", "match", "try", "catch", "throw", "spawn", "await",
    "yield", "scope", "break", "continue",
];

const META_COMMANDS: &[&str] = &[
    ".help",
    ".quit",
    ".exit",
    ".reset",
    ".imports",
    ".lib ",
    ".capsule ",
    ".load ",
    ".type ",
    ".ast ",
    ".casm ",
    ".caps",
    ".clear",
];

pub struct CrushHelper {
    filename_completer: FilenameCompleter,
    validator: MatchingBracketValidator,
    hinter: HistoryHinter,
    highlighter: MatchingBracketHighlighter,
    colored_prompt: String,
    symbols: Vec<String>,
}

impl Default for CrushHelper {
    fn default() -> Self {
        Self::new()
    }
}

impl CrushHelper {
    pub fn new() -> Self {
        Self {
            filename_completer: FilenameCompleter::new(),
            validator: MatchingBracketValidator::new(),
            hinter: HistoryHinter {},
            highlighter: MatchingBracketHighlighter::new(),
            colored_prompt: String::new(),
            symbols: Vec::new(),
        }
    }

    pub fn set_prompt(&mut self, prompt: String) {
        self.colored_prompt = prompt;
    }

    /// Update the dynamic completion candidates (session variables, functions,
    /// structs, capsule package names, and `module.fn` qualified names).
    pub fn set_symbols(&mut self, symbols: impl IntoIterator<Item = String>) {
        let unique: BTreeSet<String> = symbols.into_iter().collect();
        self.symbols = unique.into_iter().collect();
    }

    /// Pure completion helper (testable without a `rustyline::Context`).
    pub fn complete_word(&self, line: &str, pos: usize) -> Option<(usize, Vec<Pair>)> {
        let prefix = &line[..pos.min(line.len())];
        let trimmed = prefix.trim_start();

        // After `.load `, `.lib `, or `.capsule `, delegate to filename completion.
        for path_cmd in [".load ", ".lib ", ".capsule "] {
            if trimmed.starts_with(path_cmd) {
                return None;
            }
        }

        // Leading meta-command completion (`.help`, `.capsule `, etc.).
        if trimmed.starts_with('.') && !trimmed.contains(char::is_whitespace) {
            let start = prefix.len() - trimmed.len();
            let matches: Vec<Pair> = META_COMMANDS
                .iter()
                .filter(|cmd| cmd.starts_with(trimmed))
                .map(|cmd| Pair {
                    display: (*cmd).to_string(),
                    replacement: (*cmd).to_string(),
                })
                .collect();
            return Some((start, matches));
        }

        // Identifier or dotted `module.fn` completion.
        let word_start = prefix
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
            .map(|i| i + 1)
            .unwrap_or(0);
        let word = &prefix[word_start..];
        if word.is_empty() {
            return Some((pos, Vec::new()));
        }

        let mut seen = BTreeSet::new();
        let mut matches = Vec::new();
        for sym in &self.symbols {
            if sym.starts_with(word) && seen.insert(sym.as_str()) {
                matches.push(Pair {
                    display: sym.clone(),
                    replacement: sym.clone(),
                });
            }
        }
        if !word.contains('.') {
            for &kw in KEYWORDS {
                if kw.starts_with(word) && seen.insert(kw) {
                    matches.push(Pair {
                        display: kw.to_string(),
                        replacement: kw.to_string(),
                    });
                }
            }
        }
        Some((word_start, matches))
    }
}

/// Highlight Crush keywords on exact identifier word boundaries while leaving
/// string literals (`"..."`) and line comments (`// ...`) untouched.
pub fn highlight_crush_keywords(line: &str) -> String {
    let bytes = line.as_bytes();
    let mut out = String::with_capacity(line.len() + 32);
    let mut i = 0;

    while i < bytes.len() {
        // Line comment `// ...` — copy verbatim to end of line.
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            out.push_str(&line[i..]);
            break;
        }
        // Double-quoted string literal — copy verbatim (respecting `\"` escapes).
        if bytes[i] == b'"' {
            let start = i;
            i += 1;
            let mut escaped = false;
            while i < bytes.len() {
                let b = bytes[i];
                i += 1;
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    break;
                }
            }
            out.push_str(&line[start..i]);
            continue;
        }
        // Identifier token `[A-Za-z_][A-Za-z0-9_]*`.
        if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &line[start..i];
            if KEYWORDS.contains(&word) {
                out.push_str("\x1b[35m");
                out.push_str(word);
                out.push_str("\x1b[0m");
            } else {
                out.push_str(word);
            }
            continue;
        }
        // Any other character (preserve UTF-8 char boundaries).
        let ch = line[i..].chars().next().expect("valid utf8");
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

impl Helper for CrushHelper {}

impl Completer for CrushHelper {
    type Candidate = Pair;

    fn complete(&self, line: &str, pos: usize, ctx: &Context<'_>) -> Result<(usize, Vec<Pair>)> {
        if let Some(res) = self.complete_word(line, pos) {
            return Ok(res);
        }
        self.filename_completer.complete(line, pos, ctx)
    }
}

impl Hinter for CrushHelper {
    type Hint = String;

    fn hint(&self, line: &str, pos: usize, ctx: &Context<'_>) -> Option<String> {
        self.hinter.hint(line, pos, ctx)
    }
}

impl Validator for CrushHelper {
    fn validate(&self, ctx: &mut ValidationContext) -> Result<ValidationResult> {
        self.validator.validate(ctx)
    }

    fn validate_while_typing(&self) -> bool {
        self.validator.validate_while_typing()
    }
}

impl Highlighter for CrushHelper {
    fn highlight<'l>(&self, line: &'l str, pos: usize) -> Cow<'l, str> {
        let highlighted = highlight_crush_keywords(line);
        let val_highlighted = self.highlighter.highlight(&highlighted, pos);
        Cow::Owned(val_highlighted.into_owned())
    }

    fn highlight_prompt<'b, 's: 'b, 'p: 'b>(
        &'s self,
        prompt: &'p str,
        default: bool,
    ) -> Cow<'b, str> {
        if default {
            Cow::Borrowed(&self.colored_prompt)
        } else {
            Cow::Borrowed(prompt)
        }
    }

    fn highlight_hint<'h>(&self, hint: &'h str) -> Cow<'h, str> {
        Cow::Owned(format!("\x1b[90m{}\x1b[0m", hint))
    }

    fn highlight_char(&self, line: &str, pos: usize) -> bool {
        self.highlighter.highlight_char(line, pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_keywords_on_word_boundaries_only() {
        // "format" must NOT highlight "for" mid-word.
        let s = highlight_crush_keywords("let format = \"for in while\" // fn");
        assert!(s.contains("\x1b[35mlet\x1b[0m"));
        assert!(s.contains(" format = \"for in while\" // fn"));
        assert!(!s.contains("\x1b[35mfor\x1b[0m"));
        assert!(!s.contains("\x1b[35mfn\x1b[0m"));
    }

    #[test]
    fn completes_meta_commands_symbols_and_keywords() {
        let mut h = CrushHelper::new();
        h.set_symbols([
            "facet".to_string(),
            "facet.facet_help".to_string(),
            "my_var".to_string(),
        ]);

        let (start, meta) = h.complete_word(".ca", 3).expect("meta");
        assert_eq!(start, 0);
        let meta_names: Vec<&str> = meta.iter().map(|p| p.replacement.as_str()).collect();
        assert!(meta_names.contains(&".caps"));
        assert!(meta_names.contains(&".capsule "));
        assert!(meta_names.contains(&".casm "));

        // Path meta-commands return None so FilenameCompleter handles them.
        assert!(h.complete_word(".load src/m", 11).is_none());
        assert!(h.complete_word(".capsule ../f", 13).is_none());

        // Dotted module.fn completion.
        let (start, dotted) = h.complete_word("facet.facet_", 12).expect("dotted");
        assert_eq!(start, 0);
        assert_eq!(dotted.len(), 1);
        assert_eq!(dotted[0].replacement, "facet.facet_help");

        // Keyword + session symbol completion.
        let (_, syms) = h.complete_word("my_", 3).expect("sym");
        assert_eq!(syms[0].replacement, "my_var");
        let (_, kws) = h.complete_word("sp", 2).expect("kw");
        assert_eq!(kws[0].replacement, "spawn");
    }
}
