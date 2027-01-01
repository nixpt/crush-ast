//! Crush Language Parser
//!
//! Recursive descent parser that converts tokens into AST.
//! Uses Pratt parsing for expressions.

pub mod cson;
mod lexer;
pub use lexer::{Lexer, ParseError, SourceLocation, Token};

use crush_cast::ai as cast_ai;
use crush_cast::manifest::{
    DecisionNode, ErrorLikelihood, FunctionAnnotations, Invariant, ModuleManifest, TemporaryNode,
    WeightedError, WipNode,
};
use crush_cast::*;
use crush_cast::{ExternalResourceType, ImportStatement};
use std::collections::HashMap;

/// A bound separator in `[a:b:c]` slice syntax. `::` (an omitted bound) lexes
/// as the Rust path separator token, `[1::2]` vs `[1:2]`.
fn slice_colon(t: &Token) -> bool {
    matches!(t, Token::Colon(_) | Token::DoubleColon(_))
}

/// Default maximum recursive nesting depth for blocks and expressions.
///
/// Set to 2048 so legitimate deep generated code and `jit_source_stack` tests
/// (~1024 nested expressions) parse cleanly while adversarial nesting still
/// stops with a parse error instead of unbounded recursion. In release builds
/// (~1–2 KiB/frame) 2048 levels fit within the default 8 MiB main-thread stack;
/// in unoptimized debug builds (~16–24 KiB/frame) reaching the full 2048 limit
/// requires a larger thread stack (e.g. 64 MiB) or a lower [`Parser::with_max_depth`].
///
/// 256 on wasm32: in a release build a level costs from ~2.8 KiB of the module's
/// stack (parentheses, calls, arrays) to ~9 KiB (an operator of every precedence
/// before each parenthesis). crush-web links an 8 MiB stack to fit that; rustc's
/// default is 1 MiB. Overrunning it doesn't just fail the call, it leaves the
/// module unusable until the page reloads.
pub const DEFAULT_MAX_PARSE_DEPTH: usize = if cfg!(target_arch = "wasm32") {
    256
} else {
    2048
};

/// Longest flat chain: `a + b + …`, `x.f().f()…`, `if … else if …`.
///
/// A chain isn't nested source, but it builds a tree as deep as it is long, and
/// the rest of the compiler recurses over it. On wasm32 running out of stack
/// there can leave the module unusable (see [`DEFAULT_MAX_PARSE_DEPTH`]), and
/// the shortest chain that did it was about 2500 links, so the limit is 1000.
/// Native has no limit.
const MAX_CHAIN: usize = if cfg!(target_arch = "wasm32") {
    1000
} else {
    usize::MAX
};

/// Drop the newlines (and the comments that end a line) directly inside `(…)`
/// and `[…]`: there a line break only separates tokens, so calls, parameter
/// lists, grouped expressions and indexes can span lines (#627). A `{` inside
/// them turns newlines back on, because a brace may open a block, where a
/// newline ends a statement; a map literal skips its own.
///
/// A bracket that is never closed, or not before the block around it ends,
/// keeps its newlines: the error then points at the line it was left open on,
/// not at the end of the file.
fn join_bracketed_lines(tokens: &mut Vec<Token>) {
    // The brackets open so far, by token index, and the line breaks seen
    // directly inside a `(` or `[`, with that bracket's index.
    let mut open: Vec<usize> = Vec::new();
    let mut closed: Vec<bool> = vec![false; tokens.len()];
    let mut breaks: Vec<(usize, usize)> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        match token {
            Token::LBrace(_) | Token::LParen(_) | Token::LBracket(_) => open.push(index),
            Token::RParen(_) | Token::RBracket(_) => {
                if let Some(&opener) = open.last()
                    && matches!(
                        (&tokens[opener], token),
                        (Token::LParen(_), Token::RParen(_))
                            | (Token::LBracket(_), Token::RBracket(_))
                    )
                {
                    closed[opener] = true;
                    open.pop();
                }
            }
            Token::RBrace(_) => {
                let brace = open
                    .iter()
                    .rposition(|&opener| matches!(tokens[opener], Token::LBrace(_)));
                open.truncate(brace.unwrap_or(open.len()));
            }
            Token::Newline(_) | Token::Comment(_, _) => {
                if let Some(&opener) = open.last()
                    && !matches!(tokens[opener], Token::LBrace(_))
                {
                    breaks.push((index, opener));
                }
            }
            _ => {}
        }
    }
    let mut joined = breaks
        .into_iter()
        .filter(|(_, opener)| closed[*opener])
        .map(|(index, _)| index)
        .peekable();
    if joined.peek().is_none() {
        return;
    }
    let mut index = 0;
    tokens.retain(|_| {
        let keep = joined.next_if_eq(&index).is_none();
        index += 1;
        keep
    });
}

/// Parser for Crush language with error recovery
pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    errors: Vec<ParseError>,
    /// Current recursive nesting depth (expressions + blocks).
    depth: usize,
    /// Maximum allowed recursive nesting depth.
    max_depth: usize,
    /// Height of the tallest expression or `if` parsed so far within the one
    /// being parsed (see [`Parser::nest`]).
    height: usize,
    /// How many `else if`s the parser is inside of.
    else_ifs: usize,
    /// Limit on `height + else_ifs`: [`MAX_CHAIN`].
    max_chain: usize,
    /// Declared structs (name → field names), pre-scanned so `Name { ... }` is
    /// a struct literal only for a declared struct — never for `if x { ... }`.
    structs: HashMap<String, Vec<String>>,
    /// The structs this source declares, each with the line and column of its
    /// `struct`. Unlike `structs`, without those known from outside (a REPL
    /// line may declare a struct of an earlier line anew).
    declared_structs: HashMap<String, (usize, usize)>,
    /// Module mode ([`Parser::parse_module`]): keep the file's top-level
    /// statements apart instead of folding them into `main` (CRUSH-110).
    module_mode: bool,
    /// The top-level statements a module-mode parse collected.
    toplevel: Vec<Statement>,
}

/// An open `@name { … }` annotation block: what an error about it points back to.
struct AnnotationBlock {
    /// The annotation's name, without the `@`.
    name: &'static str,
    /// Where its `{` is.
    line: usize,
    col: usize,
    /// How many errors had been reported when it opened.
    errors_before: usize,
}

/// What an annotation block's key takes, for the error when it is missing.
const AT_STRING: Option<&str> = Some("a string or a name");
const AT_LIST: Option<&str> = Some("a list `[…]`");

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        Self::new_with_structs(tokens, HashMap::new())
    }

    pub fn new_with_structs(
        mut tokens: Vec<Token>,
        mut known_structs: HashMap<String, Vec<String>>,
    ) -> Self {
        join_bracketed_lines(&mut tokens);
        known_structs.extend(Self::scan_struct_decls(&tokens));
        Self {
            tokens,
            pos: 0,
            errors: Vec::new(),
            depth: 0,
            max_depth: DEFAULT_MAX_PARSE_DEPTH,
            height: 0,
            else_ifs: 0,
            max_chain: MAX_CHAIN,
            structs: known_structs,
            declared_structs: HashMap::new(),
            module_mode: false,
            toplevel: Vec::new(),
        }
    }

    /// Override the maximum recursive nesting depth for this parser instance.
    pub fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Parse one tree node with `parse`, keeping `height`: the node is one
    /// taller than the tallest part it parsed, and its parent sees whichever is
    /// taller, this node or a sibling before it.
    fn nest<T>(&mut self, parse: impl FnOnce(&mut Self) -> Result<T, ()>) -> Result<T, ()> {
        let siblings = std::mem::take(&mut self.height);
        let res = parse(self);
        self.height = siblings.max(self.height + 1);
        res
    }

    /// Refuse a tree that has grown past `max_chain`.
    fn check_chain(&mut self) -> Result<(), ()> {
        if self.height.saturating_add(self.else_ifs) <= self.max_chain {
            return Ok(());
        }
        let (line, col) = self.get_location(self.peek());
        self.errors.push(ParseError::UnexpectedToken {
            line,
            col,
            msg: format!(
                "chain of operators, calls or `else if`s is too long (limit {})",
                self.max_chain
            ),
        });
        Err(())
    }

    fn enter_depth(&mut self) -> Result<(), ()> {
        if self.depth >= self.max_depth {
            let (line, col) = self.get_location(self.peek());
            self.errors.push(ParseError::UnexpectedToken {
                line,
                col,
                msg: format!("maximum nesting depth ({}) exceeded", self.max_depth),
            });
            return Err(());
        }
        self.depth += 1;
        Ok(())
    }

    /// `struct Name { a: T, b: U }` anywhere in the token stream → `Name → [a, b]`.
    fn scan_struct_decls(tokens: &[Token]) -> HashMap<String, Vec<String>> {
        let mut out = HashMap::new();
        let mut i = 0;
        while i + 2 < tokens.len() {
            if let (Token::Struct(_), Token::Ident(name, _), Token::LBrace(_)) =
                (&tokens[i], &tokens[i + 1], &tokens[i + 2])
            {
                let mut fields = Vec::new();
                let mut j = i + 3;
                let mut depth = 1usize;
                let mut expect_field = true;
                while j < tokens.len() && depth > 0 {
                    match &tokens[j] {
                        Token::LBrace(_) => depth += 1,
                        Token::RBrace(_) => depth -= 1,
                        Token::Comma(_) | Token::Newline(_) if depth == 1 => expect_field = true,
                        Token::Ident(f, _) if depth == 1 && expect_field => {
                            fields.push(f.clone());
                            expect_field = false;
                        }
                        Token::Comment(_, _) => {}
                        _ => {
                            if depth == 1 {
                                expect_field = false;
                            }
                        }
                    }
                    j += 1;
                }
                out.insert(name.clone(), fields);
                i = j;
            } else {
                i += 1;
            }
        }
        out
    }

    /// `Name { field: expr, other, ... }` for a declared struct (#137). Lowered to an
    /// object literal — field access and printing already work on every engine —
    /// after checking the fields against the declaration (unknown, missing and
    /// duplicate fields are errors). `other` alone is shorthand for `other: other`.
    fn parse_struct_literal(&mut self, name: String) -> Result<Expression, ()> {
        let (line, col) = self.get_location(self.peek());
        self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;
        let declared = self.structs.get(&name).cloned().unwrap_or_default();
        let mut properties: Vec<(String, Expression)> = Vec::new();
        loop {
            self.skip_newlines();
            if matches!(self.peek(), Token::RBrace(_) | Token::EOF(_)) {
                break;
            }
            let field = match self.peek() {
                Token::Ident(f, _) => {
                    let f = f.clone();
                    self.advance();
                    f
                }
                _ => {
                    let (l, c) = self.get_location(self.peek());
                    self.errors.push(ParseError::Expected {
                        line: l,
                        col: c,
                        expected: format!("a field of struct {name}"),
                        found: self.peek().describe(),
                    });
                    return Err(());
                }
            };
            let value = if matches!(self.peek(), Token::Colon(_)) {
                self.advance();
                self.skip_newlines();
                self.parse_expression()?
            } else {
                Expression::Var {
                    name: field.clone(),
                    meta: self.make_meta(),
                }
            };
            if !declared.contains(&field) {
                self.errors.push(ParseError::UnexpectedToken {
                    line,
                    col,
                    msg: format!(
                        "struct {name} has no field `{field}` (fields: {})",
                        declared.join(", ")
                    ),
                });
            } else if properties.iter().any(|(k, _)| k == &field) {
                self.errors.push(ParseError::UnexpectedToken {
                    line,
                    col,
                    msg: format!("field `{field}` given twice in {name} {{ ... }}"),
                });
            }
            properties.push((field, value));
            self.skip_newlines();
            if matches!(self.peek(), Token::Comma(_)) {
                self.advance();
            } else {
                self.skip_newlines();
                break;
            }
        }
        self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;
        let missing: Vec<&String> = declared
            .iter()
            .filter(|f| !properties.iter().any(|(k, _)| k == *f))
            .collect();
        if !missing.is_empty() {
            self.errors.push(ParseError::UnexpectedToken {
                line,
                col,
                msg: format!(
                    "missing field(s) {} in {name} {{ ... }}",
                    missing
                        .iter()
                        .map(|f| format!("`{f}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            });
        }
        // COSM K1.4: the literal remembers its struct, so it builds an
        // instance of that Kind (and a struct pattern can test it).
        let mut meta = self.make_meta();
        meta.insert("struct".to_string(), serde_json::Value::String(name));
        Ok(Expression::ObjectLiteral { properties, meta })
    }

    /// Parse source code into a Program with error recovery
    pub fn parse(source: &str) -> Result<Program, Vec<ParseError>> {
        Self::parse_with_structs(source, &HashMap::new())
    }

    /// Parse source code with previously declared structs pre-populated (used by
    /// `crush-repl` so `Point { x: 1, y: 2 }` parses as a struct literal on a
    /// line after `struct Point { x, y }`).
    pub fn parse_with_structs(
        source: &str,
        known_structs: &HashMap<String, Vec<String>>,
    ) -> Result<Program, Vec<ParseError>> {
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().map_err(|e| vec![e])?;
        let mut parser = Self::new_with_structs(tokens, known_structs.clone());
        match parser.parse_program() {
            Ok(program) => {
                if parser.errors.is_empty() {
                    Ok(program)
                } else {
                    Err(parser.errors)
                }
            }
            Err(_) => {
                // Return collected errors instead of first error
                if parser.errors.is_empty() {
                    Err(vec![ParseError::UnexpectedEOF { line: 0, col: 0 }])
                } else {
                    Err(parser.errors)
                }
            }
        }
    }

    /// Parse a file that is being **imported** (CRUSH-110): like
    /// [`Parser::parse`], but the file's top-level statements (its imports,
    /// `struct` / `impl` / `trait` declarations, and anything else written
    /// outside a function) are returned on their own instead of being folded
    /// into `main`, and an explicit `fn main` stays in `functions` untouched.
    /// The import resolver needs the two apart: a module's `main` is ignored,
    /// and a top-level executable statement in a module is an error.
    pub fn parse_module(source: &str) -> Result<(Program, Vec<Statement>), Vec<ParseError>> {
        let mut lexer = Lexer::new(source);
        let tokens = lexer.tokenize().map_err(|e| vec![e])?;
        let mut parser = Self::new(tokens);
        parser.module_mode = true;
        match parser.parse_program() {
            Ok(program) if parser.errors.is_empty() => {
                let toplevel = std::mem::take(&mut parser.toplevel);
                Ok((program, toplevel))
            }
            _ if parser.errors.is_empty() => {
                Err(vec![ParseError::UnexpectedEOF { line: 0, col: 0 }])
            }
            _ => Err(parser.errors),
        }
    }

    /// Parse an already-tokenized program.
    ///
    /// This exists for benchmark instrumentation that needs to time lexing and
    /// parsing separately without changing the production parser entry point.
    #[doc(hidden)]
    pub fn parse_program_for_benchmark(&mut self) -> Result<Program, Vec<ParseError>> {
        match self.parse_program() {
            Ok(program) => {
                if self.errors.is_empty() {
                    Ok(program)
                } else {
                    Err(self.errors.clone())
                }
            }
            Err(_) => {
                if self.errors.is_empty() {
                    Err(vec![ParseError::UnexpectedEOF { line: 0, col: 0 }])
                } else {
                    Err(self.errors.clone())
                }
            }
        }
    }

    fn peek(&self) -> &Token {
        self.tokens
            .get(self.pos)
            .unwrap_or(&Token::EOF(SourceLocation { line: 0, col: 0 }))
    }

    /// Look `n` tokens past the current one without consuming anything.
    fn peek_ahead(&self, n: usize) -> &Token {
        self.tokens
            .get(self.pos + n)
            .unwrap_or(&Token::EOF(SourceLocation { line: 0, col: 0 }))
    }

    fn advance(&mut self) -> &Token {
        if self.pos < self.tokens.len() - 1 {
            self.pos += 1;
        }
        self.peek()
    }

    /// Helper method to get source location from a token
    fn get_location(&self, token: &Token) -> (usize, usize) {
        match token {
            Token::Int(_, loc) => (loc.line, loc.col),
            Token::Float(_, loc) => (loc.line, loc.col),
            Token::String(_, loc) => (loc.line, loc.col),
            Token::Bool(_, loc) => (loc.line, loc.col),
            Token::Null(loc) => (loc.line, loc.col),
            Token::Let(loc) => (loc.line, loc.col),
            Token::Mut(loc) => (loc.line, loc.col),
            Token::Fn(loc) => (loc.line, loc.col),
            Token::If(loc) => (loc.line, loc.col),
            Token::Else(loc) => (loc.line, loc.col),
            Token::While(loc) => (loc.line, loc.col),
            Token::For(loc) => (loc.line, loc.col),
            Token::In(loc) => (loc.line, loc.col),
            Token::Return(loc) => (loc.line, loc.col),
            Token::Try(loc) => (loc.line, loc.col),
            Token::Catch(loc) => (loc.line, loc.col),
            Token::Throw(loc) => (loc.line, loc.col),
            Token::Break(loc) => (loc.line, loc.col),
            Token::Continue(loc) => (loc.line, loc.col),
            Token::Struct(loc) => (loc.line, loc.col),
            Token::Use(loc) => (loc.line, loc.col),
            Token::Capability(loc) => (loc.line, loc.col),
            Token::Async(loc) => (loc.line, loc.col),
            Token::Await(loc) => (loc.line, loc.col),
            Token::Spawn(loc) => (loc.line, loc.col),
            Token::Yield(loc) => (loc.line, loc.col),
            Token::New(loc) => (loc.line, loc.col),
            Token::Export(loc) => (loc.line, loc.col),
            Token::Lang(loc) => (loc.line, loc.col),
            Token::Import(loc) => (loc.line, loc.col),
            Token::Match(loc) => (loc.line, loc.col),
            Token::Ident(_, loc) => (loc.line, loc.col),
            Token::Plus(loc) => (loc.line, loc.col),
            Token::Minus(loc) => (loc.line, loc.col),
            Token::Star(loc) => (loc.line, loc.col),
            Token::Slash(loc) => (loc.line, loc.col),
            Token::Percent(loc) => (loc.line, loc.col),
            Token::Eq(loc) => (loc.line, loc.col),
            Token::Neq(loc) => (loc.line, loc.col),
            Token::Lt(loc) => (loc.line, loc.col),
            Token::Gt(loc) => (loc.line, loc.col),
            Token::Lte(loc) => (loc.line, loc.col),
            Token::Gte(loc) => (loc.line, loc.col),
            Token::And(loc) => (loc.line, loc.col),
            Token::Or(loc) => (loc.line, loc.col),
            Token::Not(loc) => (loc.line, loc.col),
            Token::BitAnd(loc) => (loc.line, loc.col),
            Token::BitXor(loc) => (loc.line, loc.col),
            Token::BitNot(loc) => (loc.line, loc.col),
            Token::Shl(loc) => (loc.line, loc.col),
            Token::Shr(loc) => (loc.line, loc.col),
            Token::Assign(loc) => (loc.line, loc.col),
            Token::Pipe(loc) => (loc.line, loc.col),
            Token::Bar(loc) => (loc.line, loc.col),
            Token::Arrow(loc) | Token::FatArrow(loc) => (loc.line, loc.col),
            Token::DoubleColon(loc) => (loc.line, loc.col),
            Token::LParen(loc) => (loc.line, loc.col),
            Token::RParen(loc) => (loc.line, loc.col),
            Token::LBrace(loc) => (loc.line, loc.col),
            Token::RBrace(loc) => (loc.line, loc.col),
            Token::LBracket(loc) => (loc.line, loc.col),
            Token::RBracket(loc) => (loc.line, loc.col),
            Token::Comma(loc) => (loc.line, loc.col),
            Token::Colon(loc) => (loc.line, loc.col),
            Token::Semicolon(loc) => (loc.line, loc.col),
            Token::Dot(loc) => (loc.line, loc.col),
            Token::DotDot(loc) => (loc.line, loc.col),
            Token::DotDotEq(loc) => (loc.line, loc.col),
            Token::Question(loc) => (loc.line, loc.col),
            Token::Newline(loc) => (loc.line, loc.col),
            Token::EOF(loc) => (loc.line, loc.col),
            Token::Comment(_, loc) => (loc.line, loc.col),
            Token::AtIdent(_, loc) => (loc.line, loc.col),
            Token::LangBody(_, loc, _, _) => (loc.line, loc.col),
        }
    }

    /// Get the source location of the current peek token.
    fn current_location(&self) -> (usize, usize) {
        self.get_location(self.peek())
    }

    /// Create a meta HashMap stamped with the current token's line and column
    /// for source-level diagnostics and debugger source maps (CRUSH-74).
    fn make_meta(&self) -> HashMap<String, serde_json::Value> {
        let (line, col) = self.current_location();
        let mut meta = HashMap::new();
        meta.insert("line".to_string(), serde_json::Value::from(line));
        meta.insert("col".to_string(), serde_json::Value::from(col));
        meta
    }

    fn expect(&mut self, expected: Token) -> Result<(), ()> {
        let actual = self.peek();
        if std::mem::discriminant(actual) == std::mem::discriminant(&expected) {
            self.advance();
            Ok(())
        } else {
            let (line, col) = self.get_location(actual);

            self.errors.push(ParseError::Expected {
                line,
                col,
                expected: expected.describe(),
                found: actual.describe(),
            });
            Err(())
        }
    }

    fn skip_newlines(&mut self) {
        while matches!(self.peek(), Token::Newline(_) | Token::Comment(_, _)) {
            self.advance();
        }
    }

    /// Optionally consume a semicolon (statement terminator)
    fn maybe_semicolon(&mut self) {
        if matches!(self.peek(), Token::Semicolon(_)) {
            self.advance();
        }
    }

    /// Synchronize to the next statement boundary
    fn synchronize(&mut self) {
        let start_pos = self.pos;

        while !matches!(self.peek(), Token::EOF(_)) {
            match self.peek() {
                Token::Newline(_) => {
                    self.advance();
                    return;
                }
                Token::Let(_)
                | Token::If(_)
                | Token::While(_)
                | Token::For(_)
                | Token::Return(_)
                | Token::Struct(_)
                | Token::Import(_)
                | Token::Use(_)
                | Token::Export(_) => {
                    // Guarantee progress even if already at a boundary token.
                    if self.pos == start_pos {
                        self.advance();
                    }
                    return;
                }
                Token::RBrace(_) => {
                    self.advance();
                    return;
                }
                _ => {
                    self.advance();
                }
            }
        }
    }

    /// Parse a complete program with error recovery
    fn parse_program(&mut self) -> Result<Program, ()> {
        // Location of the script's first token — used for the synthesized
        // script-style `main` (stamping at construction time would record
        // EOF instead of the script start, CRUSH-74).
        let script_start_meta = self.make_meta();
        let mut functions = HashMap::new();
        let mut statements = Vec::new();
        let mut iterations = 0usize;

        // Accumulated annotation state
        let mut pending_manifest: Option<ModuleManifest> = None;
        let mut pending_invariants: Vec<Invariant> = Vec::new();
        let mut pending_exhaustive_types: Vec<String> = Vec::new();
        let mut pending_fn_annotations: Option<FunctionAnnotations> = None;
        let mut pending_wip: Option<WipNode> = None;
        let mut pending_temporaries: Vec<TemporaryNode> = Vec::new();
        let mut pending_decisions: Vec<DecisionNode> = Vec::new();
        let mut pending_capabilities: Option<Vec<String>> = None;

        self.skip_newlines();

        while !matches!(self.peek(), Token::EOF(_)) {
            iterations += 1;
            if iterations > (self.tokens.len().saturating_mul(4)).max(1024) {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::UnexpectedToken {
                    line,
                    col,
                    msg: "Parser iteration limit reached during recovery".to_string(),
                });
                break;
            }

            let loop_start = self.pos;
            self.skip_newlines();

            if matches!(self.peek(), Token::EOF(_)) {
                break;
            }

            // @-annotation tokens at top level
            if let Token::AtIdent(id, _) = self.peek().clone() {
                // Skip if followed by LangBody — that's a polyglot block, handled below
                let next_is_lang_body = matches!(
                    self.tokens.get(self.pos + 1),
                    Some(Token::LangBody(_, _, _, _))
                );
                if !next_is_lang_body {
                    match id.as_str() {
                        "module" => {
                            self.advance();
                            if let Ok(m) = self.parse_module_block() {
                                pending_manifest = Some(m);
                            }
                            continue;
                        }
                        "invariant" => {
                            self.advance();
                            if let Ok(inv) = self.parse_invariant_block() {
                                pending_invariants.push(inv);
                            }
                            continue;
                        }
                        "exhaustive-match-sites" => {
                            self.advance();
                            let items = self.parse_at_items();
                            pending_exhaustive_types.extend(items);
                            continue;
                        }
                        "capabilities" => {
                            // CRUSH-243: `@capabilities [fs.cat, time.now]`.
                            // `@capabilities []` declares a program that uses
                            // nothing beyond the ambient capabilities.
                            self.advance();
                            let items = self.parse_at_items();
                            pending_capabilities
                                .get_or_insert_with(Vec::new)
                                .extend(items);
                            continue;
                        }
                        "errors" | "reads" | "writes" | "does-not-write" | "covers"
                        | "relies-on" | "complexity" | "invalidates" | "must-call-before"
                        | "must-call-after" => {
                            self.advance();
                            let ann = pending_fn_annotations.get_or_insert_with(Default::default);
                            self.parse_fn_annotation_body(&id, ann);
                            continue;
                        }
                        "wip" => {
                            self.advance();
                            pending_wip = Some(self.parse_wip_block());
                            continue;
                        }
                        "temporary" => {
                            self.advance();
                            pending_temporaries.push(self.parse_temporary_block());
                            continue;
                        }
                        "decision" => {
                            self.advance();
                            pending_decisions.push(self.parse_decision_block());
                            continue;
                        }
                        "kind" => {
                            // COSM K1.2: `@kind(key: value, …)` on the next `struct`.
                            let kind_meta = self.make_meta();
                            self.advance();
                            match self.parse_kind_annotation(kind_meta) {
                                Ok(kind) => {
                                    self.skip_newlines();
                                    // `@kind(…) pub struct P { … }` (V1, #519).
                                    let is_pub = self.at_pub_struct();
                                    if is_pub {
                                        self.advance();
                                    }
                                    if !matches!(self.peek(), Token::Struct(_)) {
                                        let (line, col) = self.get_location(self.peek());
                                        self.errors.push(ParseError::Expected {
                                            line,
                                            col,
                                            expected: "a `struct` after `@kind(…)`".to_string(),
                                            found: self.peek().describe(),
                                        });
                                        self.synchronize();
                                        continue;
                                    }
                                    match self.parse_struct_def() {
                                        Ok(Statement::StructDef {
                                            name, fields, meta, ..
                                        }) => {
                                            let def = Statement::StructDef {
                                                name,
                                                fields,
                                                kind: Some(kind),
                                                meta,
                                            };
                                            statements.push(if is_pub {
                                                mark_pub(def)
                                            } else {
                                                def
                                            })
                                        }
                                        Ok(other) => statements.push(other),
                                        Err(_) => self.synchronize(),
                                    }
                                }
                                Err(_) => self.synchronize(),
                            }
                            continue;
                        }
                        _ => {
                            // CRUSH-27: any other `@`-AtIdent at top
                            // level is an unknown annotation — record
                            // the dedicated error variant (the previous
                            // `_ => {}` silently swallowed malformed
                            // forms like `@nonsense { ... }`, making
                            // them invisible to callers). Advance past
                            // the token so the parser makes progress
                            // instead of looping on it.
                            let (line, col) = self.get_location(self.peek());
                            self.errors.push(ParseError::UnknownAnnotation {
                                name: id,
                                line,
                                col,
                            });
                            self.advance();
                            continue;
                        }
                    }
                }
            }

            // Try to parse capability declarations first
            if matches!(self.peek(), Token::Capability(_)) {
                // TODO: Parse capability declarations
                self.advance();
                if let Token::Ident(_name, _) = self.peek() {
                    self.advance();
                    // Parse permission (readonly, readwrite, etc.)
                    if let Token::Ident(_perm, _) = self.peek() {
                        self.advance();
                        // Store capability somewhere
                    }
                }
                continue;
            }

            // Try to parse function definition
            if matches!(self.peek(), Token::Fn(_)) {
                match self.parse_function(false) {
                    Ok((name, mut func)) => {
                        if let Some(ann) = pending_fn_annotations.take() {
                            func.annotations = Some(ann);
                        }
                        self.define_function(&mut functions, name, func);
                    }
                    Err(_) => {
                        pending_fn_annotations = None;
                        // Error recovery: synchronize to next statement
                        self.synchronize();
                    }
                }
                continue;
            }

            // async fn — consume 'async' and delegate to parse_function
            if self.pos + 1 < self.tokens.len()
                && matches!(self.peek(), Token::Async(_))
                && matches!(&self.tokens[self.pos + 1], Token::Fn(_))
            {
                self.advance(); // consume 'async'
                match self.parse_function(true) {
                    Ok((name, mut func)) => {
                        if let Some(ann) = pending_fn_annotations.take() {
                            func.annotations = Some(ann);
                        }
                        self.define_function(&mut functions, name, func);
                    }
                    Err(_) => {
                        pending_fn_annotations = None;
                        self.synchronize();
                    }
                }
                continue;
            }

            // pub async fn — consume 'pub' 'async' and delegate to parse_function
            let is_pub_async_fn = if self.pos + 2 < self.tokens.len() {
                let ident_is_pub = match &self.tokens[self.pos] {
                    Token::Ident(s, _) => s == "pub",
                    _ => false,
                };
                let next_is_async = matches!(&self.tokens[self.pos + 1], Token::Async(_));
                let next_is_fn = matches!(&self.tokens[self.pos + 2], Token::Fn(_));
                ident_is_pub && next_is_async && next_is_fn
            } else {
                false
            };
            if is_pub_async_fn {
                self.advance(); // consume 'pub'
                self.advance(); // consume 'async'
                match self.parse_function(true) {
                    Ok((name, mut func)) => {
                        if let Some(ann) = pending_fn_annotations.take() {
                            func.annotations = Some(ann);
                        }
                        // V1 (#519): `pub` is recorded, not dropped.
                        func.meta
                            .insert("pub".to_string(), serde_json::Value::Bool(true));
                        self.define_function(&mut functions, name, func);
                    }
                    Err(_) => {
                        pending_fn_annotations = None;
                        self.synchronize();
                    }
                }
                continue;
            }

            // pub fn — consume 'pub' and delegate to parse_function
            let is_pub_fn = if self.pos + 1 < self.tokens.len() {
                let ident_is_pub = match &self.tokens[self.pos] {
                    Token::Ident(s, _) => s == "pub",
                    _ => false,
                };
                let next_is_fn = matches!(&self.tokens[self.pos + 1], Token::Fn(_));
                ident_is_pub && next_is_fn
            } else {
                false
            };
            if is_pub_fn {
                self.advance(); // consume 'pub'
                match self.parse_function(false) {
                    Ok((name, mut func)) => {
                        if let Some(ann) = pending_fn_annotations.take() {
                            func.annotations = Some(ann);
                        }
                        func.meta
                            .insert("pub".to_string(), serde_json::Value::Bool(true));
                        self.define_function(&mut functions, name, func);
                    }
                    Err(_) => {
                        pending_fn_annotations = None;
                        self.synchronize();
                    }
                }
                continue;
            }

            // V1 (#519): `pub struct …` / `pub trait …` (top level only). `pub`
            // stays a contextual identifier: only these exact shapes take it as
            // a modifier, so a variable, field or function named `pub` keeps
            // working. The marker is recorded as `meta["pub"]`.
            if self.at_pub_struct() || self.at_pub_trait() {
                let is_struct = self.at_pub_struct();
                self.advance(); // `pub`
                let parsed = if is_struct {
                    self.parse_struct_def()
                } else {
                    self.parse_trait_def()
                };
                match parsed {
                    Ok(stmt) => statements.push(mark_pub(stmt)),
                    Err(_) => self.synchronize(),
                }
                continue;
            }

            // COSM K1.2: `impl …` / `trait …` (top level only).
            if self.at_impl_or_trait() {
                let is_impl = matches!(self.peek(), Token::Ident(kw, _) if kw == "impl");
                let parsed = if is_impl {
                    self.parse_impl_block()
                } else {
                    self.parse_trait_def()
                };
                match parsed {
                    Ok(stmt) => statements.push(stmt),
                    Err(_) => self.synchronize(),
                }
                continue;
            }

            // Parse statement
            match self.parse_statement() {
                Ok(stmt) => statements.push(stmt),
                Err(_) => {
                    // Error recovery: synchronize to next statement
                    self.synchronize();
                }
            }

            self.skip_newlines();

            // Defensive progress check to avoid infinite loops in error recovery.
            if self.pos == loop_start {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::UnexpectedToken {
                    line,
                    col,
                    msg: "Parser made no progress; skipping token during recovery".to_string(),
                });
                self.advance();
            }
        }

        // Create main function from top-level statements.
        //
        // Crush supports BOTH script style (bare top-level statements) and `fn main`. When a
        // file has both, this used to `insert("main", ...)` unconditionally — which SILENTLY
        // CLOBBERED the user's explicit `fn main`. The program then compiled to nothing and
        // exited 0 with no output:
        //
        //     struct P { x }
        //     fn main() { print("hi") }     // exit 0, steps=2, printed NOTHING
        //
        // It looked like "structs are broken", but any top-level statement did it — a `let`, a
        // bare `print`. It is why struct programs have never run.
        //
        // Merge instead of clobber: top-level statements run first (they are module-init:
        // struct decls, constants, setup), then the explicit `main` body. Nothing is discarded.
        if self.module_mode {
            self.toplevel = std::mem::take(&mut statements);
        }
        // The merge below puts the file's top-level imports into `main`'s body, where they
        // cannot be told from an `import` written INSIDE `fn main`. Mark the latter now,
        // while the two are still apart, so the import resolver refuses them like an
        // import in any other function (CRUSH-535).
        if let Some(existing) = functions.get_mut("main") {
            for stmt in &mut existing.body {
                if let Statement::Import {
                    import: ImportStatement::CrushModule { .. },
                    meta,
                } = stmt
                {
                    meta.insert(
                        crate::import_system::IN_FN_MAIN.to_string(),
                        serde_json::Value::Bool(true),
                    );
                }
            }
        }
        if !statements.is_empty() {
            match functions.get_mut("main") {
                Some(existing) => {
                    // A bare top-level `main()` next to `fn main` (the Python/C habit of
                    // calling main yourself) would land inside main's own body and recurse
                    // until the call-depth quota trips. `fn main` already runs, so the call
                    // means "run main" — drop it (CRUSH-129).
                    let mut merged: Vec<Statement> = statements
                        .into_iter()
                        .filter(|stmt| !is_bare_main_call(stmt))
                        .collect();
                    merged.append(&mut existing.body);
                    existing.body = merged;
                }
                None => {
                    functions.insert(
                        "main".to_string(),
                        Function {
                            params: Vec::new(),
                            body: statements,
                            meta: script_start_meta.clone(),
                            ..Default::default()
                        },
                    );
                }
            }
        }

        // An imported file's own functions win over the builtins: the import
        // resolver gives them names of their own.
        if !self.module_mode {
            self.errors
                .extend(crate::builtin_calls::shadowed_builtin_calls(&functions));
        }

        // Build module manifest from accumulated @module / @invariant / @exhaustive-match-sites
        let manifest = if pending_manifest.is_some()
            || !pending_invariants.is_empty()
            || !pending_exhaustive_types.is_empty()
            || pending_capabilities.is_some()
        {
            let mut m = pending_manifest.unwrap_or_default();
            m.invariants.extend(pending_invariants);
            m.exhaustive_types.extend(pending_exhaustive_types);
            if let Some(caps) = pending_capabilities {
                m.capabilities.get_or_insert_with(Vec::new).extend(caps);
            }
            Some(m)
        } else {
            None
        };

        Ok(Program {
            cast_version: crush_cast::CAST_VERSION.to_string(),
            entry: "main".to_string(),
            lang: Some("crush".to_string()),
            functions,
            ai_meta: None,
            manifest,
            wip: pending_wip,
            temporaries: pending_temporaries,
            decisions: pending_decisions,
            ..Default::default()
        })
    }

    /// Record a parsed `fn`. A second one with the same name used to replace
    /// the first with no message.
    fn define_function(
        &mut self,
        functions: &mut HashMap<String, Function>,
        name: String,
        func: Function,
    ) {
        if let Some(first) = functions.get(&name) {
            let at = |f: &Function, key: &str| {
                f.meta.get(key).and_then(|v| v.as_u64()).unwrap_or(0) as usize
            };
            self.errors.push(ParseError::UnexpectedToken {
                line: at(&func, "line"),
                col: at(&func, "col"),
                msg: format!(
                    "function `{name}` is already defined at line {}",
                    at(first, "line")
                ),
            });
        }
        functions.insert(name, func);
    }

    /// Parse a function definition with error recovery
    fn parse_function(&mut self, is_async: bool) -> Result<(String, Function), ()> {
        // Stamp the function node with the location of the `fn` keyword —
        // captured BEFORE the body parses (the peek moves past it, so a
        // late make_meta would record the closing brace instead, CRUSH-74).
        let func_meta = self.make_meta();
        match self.peek() {
            Token::Fn(_) => {
                self.advance();
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "fn keyword".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        }

        let name = match self.peek() {
            Token::Ident(n, _) => {
                let name = n.clone();
                self.advance();
                name
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "function name".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        };

        match self.peek() {
            Token::LParen(_) => {
                self.advance();
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "(".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        }

        let params = self.parse_parameters()?;

        match self.peek() {
            Token::RParen(_) => {
                self.advance();
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: ")".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        }

        // Optional return type (not stored in AST Function currently)
        if matches!(self.peek(), Token::Arrow(_)) {
            self.advance();
            self.refuse_container_syntax(None)?;
            if let Token::Ident(n, _) = self.peek() {
                let name = n.clone();
                self.advance();
                self.refuse_container_syntax(Some(&name))?;
            }
        }

        match self.peek() {
            Token::LBrace(_) => {
                self.advance();
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "{".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        }

        self.skip_newlines();

        let body = self.parse_block()?;

        match self.peek() {
            Token::RBrace(_) => {
                self.advance();
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "}".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        }

        let func = Function {
            params: params.into_iter().map(|p| (p.name, p.type_hint)).collect(),
            body,
            meta: func_meta,
            is_async,
            ..Default::default()
        };

        Ok((name, func))
    }

    /// Parse function parameters with error recovery
    fn parse_parameters(&mut self) -> Result<Vec<Parameter>, ()> {
        let mut params: Vec<Parameter> = Vec::new();

        while !matches!(self.peek(), Token::RParen(_)) {
            let (line, col) = self.get_location(self.peek());
            let name = match self.peek() {
                Token::Ident(n, _) => {
                    let name = n.clone();
                    self.advance();
                    name
                }
                _ => break,
            };

            let type_hint = if matches!(self.peek(), Token::Colon(_)) {
                self.advance();
                self.parse_cast_type()?
            } else {
                CastType::Any
            };

            // `_` is the name for "not used", so it may repeat.
            if name != "_" && params.iter().any(|p| p.name == name) {
                self.errors.push(ParseError::UnexpectedToken {
                    line,
                    col,
                    msg: format!("parameter `{name}` is given twice"),
                });
            }
            params.push(Parameter { name, type_hint });

            if matches!(self.peek(), Token::Comma(_)) {
                self.advance();
            } else {
                break;
            }
        }

        Ok(params)
    }

    fn parse_cast_type(&mut self) -> Result<CastType, ()> {
        self.refuse_container_syntax(None)?;
        match self.peek() {
            Token::Ident(t, _) => {
                let name = t.clone();
                self.advance();
                self.refuse_container_syntax(Some(&name))?;
                match name.as_str() {
                    "Int" | "int" | "i64" => Ok(CastType::Int),
                    "Float" | "float" | "f64" => Ok(CastType::Float),
                    "String" | "string" | "str" => Ok(CastType::String),
                    "Bool" | "bool" | "boolean" => Ok(CastType::Bool),
                    "Null" | "null" | "unit" => Ok(CastType::Null),
                    "Any" | "any" => Ok(CastType::Any),
                    // `Array`, `List`, `Set`, `Map` stay a name here: a declared
                    // struct of that name wins, and only the semantic pass knows
                    // the declared names (#504).
                    _ => Ok(CastType::TypeRef(name)),
                }
            }
            _ => {
                // Default to Any if no type specified after colon (though colon implies type)
                Ok(CastType::Any)
            }
        }
    }

    /// Container element types have no annotation syntax yet (#504): `Array<Int>`,
    /// `Map<String, Int>` and `[Int]` are refused with a message that says so,
    /// instead of the bare "Expected } but found <". Called where a type is
    /// parsed: `after` is the type name just read, `None` at the start of a type.
    /// Neither spelling parsed before (the next token was always an error), so no
    /// program that parses today changes.
    fn refuse_container_syntax(&mut self, after: Option<&str>) -> Result<(), ()> {
        let (line, col) = self.get_location(self.peek());
        let msg = match (after, self.peek()) {
            (Some(name), Token::Lt(_)) if crate::types::bare_container(name).is_some() => {
                format!(
                    "container element types have no annotation syntax yet, so `{name}<...>` \
                     cannot be written. Write the bare `{name}` (elements are then unchecked) \
                     or leave the annotation off"
                )
            }
            (Some(name), Token::Lt(_)) => format!(
                "type arguments have no annotation syntax yet, so `{name}<...>` cannot be \
                 written. Write the plain name `{name}` or leave the annotation off"
            ),
            (None, Token::LBracket(_)) => "container element types have no annotation syntax \
                 yet, so `[T]` cannot be written. Write the bare `Array` (elements are then \
                 unchecked) or leave the annotation off"
                .to_string(),
            _ => return Ok(()),
        };
        self.errors
            .push(ParseError::UnexpectedToken { line, col, msg });
        Err(())
    }

    /// Parse a block of statements with error recovery
    fn parse_block(&mut self) -> Result<Vec<Statement>, ()> {
        self.enter_depth()?;
        let mut statements = Vec::new();

        while !matches!(self.peek(), Token::RBrace(_)) && !matches!(self.peek(), Token::EOF(_)) {
            self.skip_newlines();

            if matches!(self.peek(), Token::RBrace(_)) || matches!(self.peek(), Token::EOF(_)) {
                break;
            }

            match self.parse_statement() {
                Ok(stmt) => statements.push(stmt),
                Err(_) => {
                    // Error recovery: synchronize to next statement
                    self.synchronize();
                }
            }

            self.skip_newlines();
        }

        self.depth -= 1;
        Ok(statements)
    }

    /// Parse a statement with error recovery
    fn parse_statement(&mut self) -> Result<Statement, ()> {
        self.skip_newlines();

        // semantic_switch is a soft keyword (lexed as Token::Ident, not a reserved token)
        if matches!(self.peek(), Token::Ident(n, _) if n == "semantic_switch") {
            return self.parse_semantic_switch_statement();
        }

        if self.at_impl_or_trait() {
            let (line, col) = self.get_location(self.peek());
            let kw = if matches!(self.peek(), Token::Ident(kw, _) if kw == "impl") {
                "impl"
            } else {
                "trait"
            };
            self.errors.push(ParseError::UnexpectedToken {
                line,
                col,
                msg: format!("`{kw}` blocks are only allowed at the top level of a file"),
            });
            return Err(());
        }

        match self.peek() {
            Token::Let(_) => self.parse_let_statement(),
            Token::If(_) => self.parse_if_statement(),
            Token::While(_) => self.parse_while_statement(),
            Token::For(_) => self.parse_for_statement(),
            // bare `yield;` — Yield is an *Expression* in the CAST, and the compiler already
            // lowers it. The parser just never dispatched on Token::Yield, so `yield;` died
            // with "Unexpected token in expression: Yield".
            Token::Yield(_) => {
                self.advance();
                self.maybe_semicolon();
                Ok(Statement::ExprStmt {
                    expr: Expression::Yield {
                        meta: self.make_meta(),
                    },
                    meta: self.make_meta(),
                })
            }
            Token::Return(_) => self.parse_return_statement(),
            Token::Break(_) => {
                self.advance();
                self.maybe_semicolon();
                Ok(Statement::Break {
                    meta: self.make_meta(),
                })
            }
            Token::Continue(_) => {
                self.advance();
                self.maybe_semicolon();
                Ok(Statement::Continue {
                    meta: self.make_meta(),
                })
            }
            Token::Try(_) => self.parse_try_catch(),
            Token::Throw(_) => self.parse_throw_statement(),
            Token::Struct(_) => self.parse_struct_def(),
            Token::Import(_) | Token::Use(_) => self.parse_import_statement(),
            Token::Export(_) => self.parse_export_statement(),
            Token::AtIdent(_, _)
                if matches!(
                    self.tokens.get(self.pos + 1),
                    Some(Token::LangBody(_, _, _, _))
                ) =>
            {
                self.parse_lang_block()
            }
            _ => self.parse_expression_statement(),
        }
    }

    /// Parse let statement: let name = value
    fn parse_let_statement(&mut self) -> Result<Statement, ()> {
        let stmt_meta = self.make_meta();
        self.expect(Token::Let(SourceLocation { line: 0, col: 0 }))?;

        let name = match self.peek() {
            Token::Ident(n, _) => {
                let name = n.clone();
                self.advance();
                name
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "variable name".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        };

        // Optional type annotation
        let type_hint = if matches!(self.peek(), Token::Colon(_)) {
            self.advance();
            Some(self.parse_cast_type()?)
        } else {
            None
        };

        self.expect(Token::Assign(SourceLocation { line: 0, col: 0 }))?;

        let value = self.parse_expression()?;

        self.maybe_semicolon();

        Ok(Statement::VarDecl {
            name,
            value,
            type_hint: type_hint.unwrap_or(CastType::Any),
            meta: stmt_meta,
        })
    }

    /// Parse if statement: if condition { body } else { body }
    fn parse_if_statement(&mut self) -> Result<Statement, ()> {
        self.nest(Self::parse_if_statement_inner)
    }

    fn parse_if_statement_inner(&mut self) -> Result<Statement, ()> {
        let stmt_meta = self.make_meta();
        self.expect(Token::If(SourceLocation { line: 0, col: 0 }))?;

        let condition = self.parse_expression()?;

        self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;
        self.skip_newlines();
        let then_body = self.parse_block()?;
        self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;

        let else_body = if matches!(self.peek(), Token::Else(_)) {
            self.advance();
            if matches!(self.peek(), Token::If(_)) {
                // else if
                self.else_ifs += 1;
                let else_if = match self.check_chain() {
                    Ok(()) => self.parse_if_statement(),
                    Err(()) => Err(()),
                };
                self.else_ifs -= 1;
                vec![else_if?]
            } else {
                self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;
                self.skip_newlines();
                let body = self.parse_block()?;
                self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;
                body
            }
        } else {
            Vec::new()
        };

        Ok(Statement::If {
            condition,
            then_body,
            else_body: if else_body.is_empty() {
                None
            } else {
                Some(else_body)
            },
            meta: stmt_meta,
        })
    }

    /// Parse while statement: while condition { body }
    fn parse_while_statement(&mut self) -> Result<Statement, ()> {
        let stmt_meta = self.make_meta();
        self.expect(Token::While(SourceLocation { line: 0, col: 0 }))?;

        let condition = self.parse_expression()?;

        self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;
        self.skip_newlines();
        let body = self.parse_block()?;
        self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;

        Ok(Statement::While {
            condition: Box::new(condition),
            body,
            meta: stmt_meta,
        })
    }

    /// Parse for statement: for item in iterable { body }
    fn parse_for_statement(&mut self) -> Result<Statement, ()> {
        let stmt_meta = self.make_meta();
        self.expect(Token::For(SourceLocation { line: 0, col: 0 }))?;

        let variable = match self.peek() {
            Token::Ident(n, _) => {
                let name = n.clone();
                self.advance();
                name
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "variable name".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        };

        self.expect(Token::In(SourceLocation { line: 0, col: 0 }))?;

        let iterable = self.parse_expression()?;

        self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;
        self.skip_newlines();
        let body = self.parse_block()?;
        self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;

        Ok(Statement::For {
            variable,
            iterable: Box::new(iterable),
            body,
            meta: stmt_meta,
        })
    }

    /// Parse return statement: return value
    fn parse_return_statement(&mut self) -> Result<Statement, ()> {
        let stmt_meta = self.make_meta();
        self.expect(Token::Return(SourceLocation { line: 0, col: 0 }))?;

        let value = if self.is_expression_start() {
            Some(self.parse_expression()?)
        } else {
            None
        };

        self.maybe_semicolon();

        Ok(Statement::Return {
            value,
            meta: stmt_meta,
        })
    }

    /// Parse try-catch statement
    fn parse_try_catch(&mut self) -> Result<Statement, ()> {
        self.expect(Token::Try(SourceLocation { line: 0, col: 0 }))?;
        self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;
        self.skip_newlines();
        let body = self.parse_block()?;
        self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;

        self.expect(Token::Catch(SourceLocation { line: 0, col: 0 }))?;

        let error_var = match self.peek() {
            Token::Ident(n, _) => {
                let name = n.clone();
                self.advance();
                name
            }
            _ => "error".to_string(),
        };

        self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;
        self.skip_newlines();
        let handler = self.parse_block()?;
        self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;

        Ok(Statement::TryCatch {
            body,
            error_var,
            handler,
            meta: self.make_meta(),
        })
    }

    /// Parse throw statement
    fn parse_throw_statement(&mut self) -> Result<Statement, ()> {
        self.expect(Token::Throw(SourceLocation { line: 0, col: 0 }))?;
        let value = self.parse_expression()?;

        self.maybe_semicolon();

        Ok(Statement::Throw {
            value,
            meta: self.make_meta(),
        })
    }

    /// Parse struct definition
    fn parse_struct_def(&mut self) -> Result<Statement, ()> {
        // Stamp the node at the `struct` keyword (not the closing brace), so
        // COSM diagnostics about the type point at its declaration.
        let struct_meta = self.make_meta();
        let (line, col) = self.current_location();
        self.expect(Token::Struct(SourceLocation { line: 0, col: 0 }))?;

        let name = match self.peek() {
            Token::Ident(n, _) => {
                let name = n.clone();
                self.advance();
                name
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "struct name".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        };

        // A second one used to replace the first with no message.
        if let Some(first) = self.declared_structs.get(&name) {
            self.errors.push(ParseError::UnexpectedToken {
                line,
                col,
                msg: format!(
                    "struct `{name}` is already declared at line {}, column {}",
                    first.0, first.1
                ),
            });
        } else {
            self.declared_structs.insert(name.clone(), (line, col));
        }

        self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;

        let mut fields = Vec::new();
        while !matches!(self.peek(), Token::RBrace(_)) && !matches!(self.peek(), Token::EOF(_)) {
            let field_name = match self.peek() {
                Token::Ident(n, _) => {
                    let name = n.clone();
                    self.advance();
                    name
                }
                _ => break,
            };

            let field_type = if matches!(self.peek(), Token::Colon(_)) {
                self.advance();
                self.parse_cast_type()?
            } else {
                CastType::Any
            };

            fields.push((field_name, field_type));

            if matches!(self.peek(), Token::Comma(_)) {
                self.advance();
            } else {
                break;
            }
        }

        self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;

        Ok(Statement::struct_def(name, fields, struct_meta))
    }

    /// `impl P { … }` / `impl T for P { … }` / `trait T { … }` at the current
    /// position? `impl` and `trait` are contextual keywords (COSM K1.2,
    /// CRUSH-zorro-41): only these exact shapes start a declaration, so a
    /// variable named `impl` or `trait` keeps working.
    fn at_impl_or_trait(&self) -> bool {
        self.at_impl_or_trait_from(0)
    }

    /// `pub struct Name` at the current position (V1, #519)?
    fn at_pub_struct(&self) -> bool {
        matches!(self.peek(), Token::Ident(kw, _) if kw == "pub")
            && matches!(self.peek_ahead(1), Token::Struct(_))
            && matches!(self.peek_ahead(2), Token::Ident(_, _))
    }

    /// `pub trait Name {` at the current position (V1, #519)?
    fn at_pub_trait(&self) -> bool {
        matches!(self.peek(), Token::Ident(kw, _) if kw == "pub")
            && matches!(self.peek_ahead(1), Token::Ident(kw, _) if kw == "trait")
            && self.at_impl_or_trait_from(1)
    }

    /// [`Self::at_impl_or_trait`], looking `at` tokens ahead.
    fn at_impl_or_trait_from(&self, at: usize) -> bool {
        let Token::Ident(kw, _) = self.peek_ahead(at) else {
            return false;
        };
        let ident = |n: usize| matches!(self.peek_ahead(at + n), Token::Ident(_, _));
        let lbrace = |n: usize| matches!(self.peek_ahead(at + n), Token::LBrace(_));
        match kw.as_str() {
            "impl" => {
                ident(1)
                    && (lbrace(2)
                        || (matches!(self.peek_ahead(at + 2), Token::For(_))
                            && ident(3)
                            && lbrace(4)))
            }
            "trait" => ident(1) && lbrace(2),
            _ => false,
        }
    }

    /// `impl P { fn m(self, …) { … } … }` or `impl T for P { … }`.
    fn parse_impl_block(&mut self) -> Result<Statement, ()> {
        let meta = self.make_meta();
        self.advance(); // `impl`
        let first = self.expect_ident("a type name after `impl`")?;
        let (type_name, trait_name) = if matches!(self.peek(), Token::For(_)) {
            self.advance();
            (self.expect_ident("a type name after `for`")?, Some(first))
        } else {
            (first, None)
        };
        let what = match &trait_name {
            Some(t) => format!("impl {t} for {type_name}"),
            None => format!("impl {type_name}"),
        };
        let methods = self.parse_method_list(&what, false)?;
        Ok(Statement::ImplBlock {
            type_name,
            trait_name,
            methods,
            meta,
        })
    }

    /// `trait T { fn m(self) -> R; fn d(self) { … } }`.
    fn parse_trait_def(&mut self) -> Result<Statement, ()> {
        let meta = self.make_meta();
        self.advance(); // `trait`
        let name = self.expect_ident("a trait name after `trait`")?;
        let methods = self.parse_method_list(&format!("trait {name}"), true)?;
        Ok(Statement::TraitDef {
            name,
            methods,
            meta,
        })
    }

    fn expect_ident(&mut self, expected: &str) -> Result<String, ()> {
        match self.peek() {
            Token::Ident(n, _) => {
                let n = n.clone();
                self.advance();
                Ok(n)
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: expected.to_string(),
                    found: self.peek().describe(),
                });
                Err(())
            }
        }
    }

    /// `{ fn …  fn … }` — the body of an `impl` or `trait`. Only methods are
    /// allowed inside; `signatures_ok` permits body-less `fn m(self);`.
    fn parse_method_list(&mut self, what: &str, signatures_ok: bool) -> Result<Vec<MethodDef>, ()> {
        self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;
        let mut methods = Vec::new();
        loop {
            self.skip_newlines();
            while matches!(self.peek(), Token::Semicolon(_)) {
                self.advance();
                self.skip_newlines();
            }
            match self.peek() {
                Token::RBrace(_) => {
                    self.advance();
                    return Ok(methods);
                }
                Token::Fn(_) => methods.push(self.parse_method(what, signatures_ok, false)?),
                Token::Async(_) if matches!(self.peek_ahead(1), Token::Fn(_)) => {
                    self.advance();
                    methods.push(self.parse_method(what, signatures_ok, true)?);
                }
                _ => {
                    let (line, col) = self.get_location(self.peek());
                    self.errors.push(ParseError::Expected {
                        line,
                        col,
                        expected: format!("`fn` or `}}` in `{what}`"),
                        found: self.peek().describe(),
                    });
                    return Err(());
                }
            }
        }
    }

    /// `fn name(params) [-> T] { body }`, or — in a trait — the signature
    /// `fn name(params) [-> T];` (ended by `;` or a newline).
    fn parse_method(
        &mut self,
        what: &str,
        signatures_ok: bool,
        is_async: bool,
    ) -> Result<MethodDef, ()> {
        let meta = self.make_meta();
        self.advance(); // `fn`
        // `new` is a keyword (`new P()`), but `fn new` is the constructor
        // convention, so it is accepted as a method name.
        let name = if matches!(self.peek(), Token::New(_)) {
            self.advance();
            "new".to_string()
        } else {
            self.expect_ident(&format!("a method name in `{what}`"))?
        };
        self.expect(Token::LParen(SourceLocation { line: 0, col: 0 }))?;
        let params = self.parse_parameters()?;
        self.expect(Token::RParen(SourceLocation { line: 0, col: 0 }))?;
        // Optional return type — not kept in the CAST, as for `fn`.
        if matches!(self.peek(), Token::Arrow(_)) {
            self.advance();
            self.refuse_container_syntax(None)?;
            if let Token::Ident(n, _) = self.peek() {
                let name = n.clone();
                self.advance();
                self.refuse_container_syntax(Some(&name))?;
            }
        }
        let params: Vec<(String, CastType)> =
            params.into_iter().map(|p| (p.name, p.type_hint)).collect();
        if !matches!(self.peek(), Token::LBrace(_)) {
            if signatures_ok
                && matches!(
                    self.peek(),
                    Token::Semicolon(_)
                        | Token::Newline(_)
                        | Token::Comment(_, _)
                        | Token::RBrace(_)
                )
            {
                self.maybe_semicolon();
                return Ok(MethodDef {
                    name,
                    params,
                    body: None,
                    is_async,
                    meta,
                });
            }
            let (line, col) = self.get_location(self.peek());
            self.errors.push(ParseError::Expected {
                line,
                col,
                expected: if signatures_ok {
                    format!("`{{` (a default body) or `;` after `fn {name}(…)` in `{what}`")
                } else {
                    format!("`{{` — a method in `{what}` needs a body")
                },
                found: self.peek().describe(),
            });
            return Err(());
        }
        self.advance(); // `{`
        self.skip_newlines();
        let body = self.parse_block()?;
        self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;
        Ok(MethodDef {
            name,
            params,
            body: Some(body),
            is_async,
            meta,
        })
    }

    /// `@kind(key: value, …)` — the `@kind` token is already consumed. Values
    /// are kept as written (`sealed`, `value(copy)`, `[Base, Mixin]`); the
    /// catalogue check happens when the program is lowered to COSM.
    fn parse_kind_annotation(
        &mut self,
        meta: HashMap<String, serde_json::Value>,
    ) -> Result<KindAnnotation, ()> {
        self.expect(Token::LParen(SourceLocation { line: 0, col: 0 }))?;
        let mut args = Vec::new();
        loop {
            self.skip_newlines();
            if matches!(self.peek(), Token::RParen(_)) {
                self.advance();
                break;
            }
            let arg_meta = self.make_meta();
            let key = self.parse_kind_word("a `@kind` key (e.g. `semantics`)")?;
            self.skip_newlines();
            self.expect(Token::Colon(SourceLocation { line: 0, col: 0 }))?;
            self.skip_newlines();
            let value = self.parse_kind_value()?;
            args.push(KindArg {
                key,
                value,
                meta: arg_meta,
            });
            self.skip_newlines();
            match self.peek() {
                Token::Comma(_) => {
                    self.advance();
                }
                Token::RParen(_) => {}
                _ => {
                    let (line, col) = self.get_location(self.peek());
                    self.errors.push(ParseError::Expected {
                        line,
                        col,
                        expected: "`,` or `)` in `@kind(…)`".to_string(),
                        found: self.peek().describe(),
                    });
                    return Err(());
                }
            }
        }
        Ok(KindAnnotation { args, meta })
    }

    /// A bare word in a `@kind` annotation: an identifier, or a keyword
    /// spelled as a name (`fn` in `ctor(fn)`).
    fn parse_kind_word(&mut self, expected: &str) -> Result<String, ()> {
        let word = match self.peek() {
            Token::Ident(n, _) => n.clone(),
            Token::Null(_) => "null".to_string(),
            other => match Self::kw_text(other) {
                Some(kw) => kw.to_string(),
                None => {
                    let (line, col) = self.get_location(self.peek());
                    self.errors.push(ParseError::Expected {
                        line,
                        col,
                        expected: expected.to_string(),
                        found: self.peek().describe(),
                    });
                    return Err(());
                }
            },
        };
        self.advance();
        Ok(word)
    }

    fn parse_kind_value(&mut self) -> Result<KindValue, ()> {
        let list = |p: &mut Self, close: fn(&Token) -> bool| -> Result<Vec<KindValue>, ()> {
            let mut items = Vec::new();
            loop {
                p.skip_newlines();
                if close(p.peek()) {
                    p.advance();
                    return Ok(items);
                }
                items.push(p.parse_kind_value()?);
                p.skip_newlines();
                if matches!(p.peek(), Token::Comma(_)) {
                    p.advance();
                } else if !close(p.peek()) {
                    let (line, col) = p.get_location(p.peek());
                    p.errors.push(ParseError::Expected {
                        line,
                        col,
                        expected: "`,` or a closing bracket in a `@kind` value".to_string(),
                        found: p.peek().describe(),
                    });
                    return Err(());
                }
            }
        };
        if matches!(self.peek(), Token::LBracket(_)) {
            self.advance();
            let items = list(self, |t| matches!(t, Token::RBracket(_)))?;
            return Ok(KindValue::List { items });
        }
        let name =
            self.parse_kind_word("a `@kind` value (e.g. `sealed`, `value(copy)`, `[Base]`)")?;
        if matches!(self.peek(), Token::LParen(_)) {
            self.advance();
            let args = list(self, |t| matches!(t, Token::RParen(_)))?;
            return Ok(KindValue::Apply { name, args });
        }
        Ok(KindValue::Name { name })
    }

    /// Parse export statement
    fn parse_export_statement(&mut self) -> Result<Statement, ()> {
        self.expect(Token::Export(SourceLocation { line: 0, col: 0 }))?;

        let name = match self.peek() {
            Token::Ident(n, _) => {
                let name = n.clone();
                self.advance();
                name
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "name to export".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        };

        let value = if matches!(self.peek(), Token::Assign(_)) {
            self.advance();
            self.parse_expression()?
        } else {
            Expression::Var {
                name: name.clone(),
                meta: self.make_meta(),
            }
        };

        Ok(Statement::Export {
            name,
            value,
            meta: self.make_meta(),
        })
    }

    /// Parse expression statement
    fn parse_expression_statement(&mut self) -> Result<Statement, ()> {
        let stmt_meta = self.make_meta();
        #[allow(unused_assignments)]
        let mut expr = self.parse_expression()?;

        if matches!(self.peek(), Token::Assign(_)) {
            match expr {
                Expression::Var { name, .. } => {
                    self.advance();
                    let value = self.parse_expression()?;
                    self.maybe_semicolon();
                    return Ok(Statement::Assign {
                        target: name,
                        value,
                        meta: stmt_meta,
                    });
                }
                // `p.x = 10` — field assignment. Statement::SetField already exists in the CAST
                // and the compiler already lowers it; the parser simply never built one, so any
                // field assignment died with "Unexpected token in expression: Assign".
                Expression::GetField { target, field, .. } => {
                    self.advance();
                    let value = self.parse_expression()?;
                    self.maybe_semicolon();
                    return Ok(Statement::SetField {
                        target: *target,
                        field,
                        value,
                        meta: stmt_meta,
                    });
                }
                // `xs[0] = 9` — indexed assignment. Lowered to a cap_call "arr_set"
                // since the compiler and VM already support this capability.
                Expression::Index { target, index, .. } => {
                    self.advance();
                    let value = self.parse_expression()?;
                    self.maybe_semicolon();
                    return Ok(Statement::ExprStmt {
                        expr: Expression::CapabilityCall {
                            name: "arr_set".to_string(),
                            args: vec![*target, *index, value],
                            meta: self.make_meta(),
                        },
                        meta: stmt_meta,
                    });
                }
                other => {
                    // Put it back so the ExprStmt fallthrough below still sees it.
                    expr = other;
                }
            }
        }

        self.maybe_semicolon();

        Ok(Statement::ExprStmt {
            expr,
            meta: stmt_meta,
        })
    }

    /// Check if current token can start an expression
    fn is_expression_start(&self) -> bool {
        match self.peek() {
            Token::Int(..)
            | Token::Float(..)
            | Token::String(..)
            | Token::Bool(..)
            | Token::Null(..)
            | Token::Ident(..)
            | Token::LParen(..)
            | Token::LBracket(..)
            | Token::LBrace(..)
            | Token::Minus(..)
            | Token::Not(..)
            | Token::Await(..)
            | Token::Spawn(..)
            // A lambda: `|x| ..`, `|| ..`, legacy `|>x|> ..`. Without these,
            // `return |b| a + b` parsed as a bare `return` (CRUSH-251).
            | Token::Bar(..)
            | Token::Or(..)
            | Token::Pipe(..)
            // Every other token `parse_primary` starts an expression with
            // (#253): without them `return match v { … }`, `return new P()` and
            // `return ~x` parsed as a bare `return` followed by an
            // unreachable statement — the function silently returned null.
            | Token::Match(..)
            | Token::New(..)
            | Token::BitNot(..) => true,
            // `async.*` — the contextual-keyword namespace (`return
            // async.sleep(1)` likewise became a bare `return`).
            Token::Async(..) => matches!(self.peek_ahead(1), Token::Dot(_)),
            _ => false,
        }
    }

    /// Parse expression (Pratt parser)
    fn parse_expression(&mut self) -> Result<Expression, ()> {
        self.enter_depth()?;
        let res = self.parse_expression_with_precedence(0);
        self.depth -= 1;
        if res.is_ok() && matches!(self.peek(), Token::In(_)) {
            let (line, col) = self.current_location();
            self.errors.push(ParseError::UnexpectedToken {
                line,
                col,
                msg: "`in` is not an operator: use `has_key(map, key)` or \
                      `collections.includes(array, value)`"
                    .to_string(),
            });
            return Err(());
        }
        res
    }

    /// Parse expression with given minimum precedence
    fn parse_expression_with_precedence(&mut self, min_prec: u8) -> Result<Expression, ()> {
        self.nest(|p| p.parse_operators(min_prec))
    }

    fn parse_operators(&mut self, min_prec: u8) -> Result<Expression, ()> {
        let mut left = self.parse_primary()?;

        loop {
            let (op, prec, right_assoc) = match self.peek() {
                Token::Pipe(_) => ("|>", 10, false),
                // Range binds looser than every arithmetic/comparison op, so `0..n+1`
                // is `0..(n+1)` — the same choice Rust makes.
                Token::DotDot(_) => ("..", 15, false),
                Token::DotDotEq(_) => ("..=", 15, false),
                Token::Or(_) => ("||", 20, false),
                Token::And(_) => ("&&", 30, false),
                Token::Eq(_) => ("==", 40, false),
                Token::Neq(_) => ("!=", 40, false),
                Token::Lt(_) => ("<", 50, false),
                Token::Gt(_) => (">", 50, false),
                Token::Lte(_) => ("<=", 50, false),
                Token::Gte(_) => (">=", 50, false),
                // Bitwise (CRUSH-378): Python precedence, matching the CAST
                // path from #425 — `|` binds tighter than comparisons,
                // shifts bind tighter than `&` but looser than `+ -`, so
                // `1 + 2 << 1` is `(1 + 2) << 1` and `a | b == c` is
                // `(a | b) == c`, exactly as Python parses them.
                Token::Bar(_) => ("|", 55, false),
                Token::BitXor(_) => ("^", 56, false),
                Token::BitAnd(_) => ("&", 57, false),
                Token::Shl(_) => ("<<", 58, false),
                Token::Shr(_) => (">>", 58, false),
                Token::Plus(_) => ("+", 60, false),
                Token::Minus(_) => ("-", 60, false),
                Token::Star(_) => ("*", 70, false),
                Token::Slash(_) => ("/", 70, false),
                Token::Percent(_) => ("%", 70, false),
                Token::Dot(_) => (".", 80, false),
                Token::LBracket(_) => ("[]", 80, false),
                Token::LParen(_) => ("()", 90, false),
                _ => break,
            };

            if prec < min_prec {
                break;
            }

            // The operator's own position, for a diagnostic about the expression.
            let op_meta = self.make_meta();
            self.advance();

            // `f(…)` and `x.f(…)` are one node each: the call replaces the name
            // or field access already counted.
            let replaces_left =
                op == "()" && matches!(left, Expression::Var { .. } | Expression::GetField { .. });

            let next_min_prec = if right_assoc { prec } else { prec + 1 };

            left = if op == ".." {
                let end = self.parse_expression_with_precedence(next_min_prec)?;
                Expression::Range {
                    start: Box::new(left),
                    end: Box::new(end),
                    meta: self.make_meta(),
                }
            } else if op == "..=" {
                // Inclusive range: desugar `a..=b` to `a..(b+1)`
                let end = self.parse_expression_with_precedence(next_min_prec)?;
                let one = Expression::IntLiteral {
                    value: 1,
                    meta: self.make_meta(),
                };
                let end_plus_one = Expression::BinaryOp {
                    operator: "+".to_string(),
                    left: Box::new(end),
                    right: Box::new(one),
                    meta: self.make_meta(),
                };
                Expression::Range {
                    start: Box::new(left),
                    end: Box::new(end_plus_one),
                    meta: self.make_meta(),
                }
            } else if op == "|>" {
                // Pipeline: left |> right becomes right(left)
                let right = self.parse_expression_with_precedence(next_min_prec)?;
                match right {
                    Expression::Call {
                        function,
                        args,
                        meta,
                    } => {
                        let mut new_args = vec![left];
                        new_args.extend(args);
                        Expression::Call {
                            function,
                            args: new_args,
                            meta,
                        }
                    }
                    Expression::Var { name, meta } => Expression::Call {
                        function: name,
                        args: vec![left],
                        meta,
                    },
                    _ => {
                        let (line, col) = self.get_location(self.peek());
                        self.errors.push(ParseError::UnexpectedToken {
                            line,
                            col,
                            msg: "Pipeline right side must be function".to_string(),
                        });
                        return Err(());
                    }
                }
            } else if op == "." {
                // Field access
                let field = if let Token::Ident(n, _) = self.peek() {
                    let name = n.clone();
                    self.advance();
                    name
                } else if let Some(word) = self.peek().keyword_name() {
                    // CRUSH-367: after `.` the word cannot start a statement
                    // or a new expression, so keyword-shaped capability/field
                    // names parse as fields — `regex.match("^[a-z]+", "…")`,
                    // `x.if`, `m.for`. `match` stays a keyword everywhere
                    // else (match expressions, bare `match(...)`, statement
                    // starts); this only opens the door past a dot. Literal
                    // keywords (`true`/`false`/`null`) are values, not words,
                    // and stay rejected as field names.
                    let word = word.to_string();
                    self.advance();
                    word
                } else {
                    let (line, col) = self.get_location(self.peek());
                    self.errors.push(ParseError::Expected {
                        line,
                        col,
                        expected: "field name".to_string(),
                        found: self.peek().describe(),
                    });
                    return Err(());
                };

                Expression::GetField {
                    target: Box::new(left),
                    field,
                    meta: self.make_meta(),
                }
            } else if op == "[]" {
                // Slice syntax: xs[first:second:third] — any bound may be
                // omitted, the step (third) is optional (`xs[:]`, `xs[::-1]`,
                // `xs[::2]`, `xs[3::2]` all parse). An omitted middle bound
                // lexes as a single `::` (Token::DoubleColon), the Rust path
                // separator — so bound separators are Colon OR DoubleColon.
                // Desugars to the registered `seq.slice` capability, whose
                // `slice_indices` is the shared implementation for strings AND
                // arrays on both VMs, mirrored by the AOT backends. (The
                // earlier `arr_slice` desugar here only ever worked on arrays:
                // slicing a string errored with "expected array, got str".)
                if slice_colon(self.peek()) {
                    // xs[:…] — no start. Which separator was consumed decides
                    // what follows: `::` (empty stop slot) → optional step;
                    // `:` → optional stop, then an optional second separator
                    // with the step (`[:stop:step]`, `[:stop::step]`).
                    let double = matches!(self.peek(), Token::DoubleColon(_));
                    self.advance(); // consume ':' or '::'
                    let mut stop_expr = None;
                    let mut step_expr = None;
                    if double {
                        // xs[::step]
                        if !matches!(self.peek(), Token::RBracket(_)) {
                            step_expr = Some(self.parse_expression()?);
                        }
                    } else if !matches!(self.peek(), Token::RBracket(_)) {
                        // xs[:stop] or xs[:stop:step]
                        stop_expr = Some(self.parse_expression()?);
                        if slice_colon(self.peek()) {
                            self.advance();
                            if !matches!(self.peek(), Token::RBracket(_)) {
                                step_expr = Some(self.parse_expression()?);
                            }
                        }
                    }
                    self.expect(Token::RBracket(SourceLocation { line: 0, col: 0 }))?;

                    let null = || Expression::NullLiteral {
                        meta: self.make_meta(),
                    };
                    Expression::CapabilityCall {
                        name: "seq.slice".to_string(),
                        args: vec![
                            left,
                            null(),
                            stop_expr.unwrap_or_else(null),
                            step_expr.unwrap_or_else(null),
                        ],
                        meta: self.make_meta(),
                    }
                } else {
                    // Parse the start expression
                    let index = self.parse_expression()?;
                    if slice_colon(self.peek()) {
                        // xs[start:…] — `::` (empty stop slot) → optional
                        // step; `:` → optional stop, then optional step via
                        // a second separator (`[a:stop:step]`, `[a:stop::step]`).
                        let double = matches!(self.peek(), Token::DoubleColon(_));
                        self.advance(); // consume ':' or '::'
                        let mut stop_expr = None;
                        let mut step_expr = None;
                        if double {
                            // xs[start::step]
                            if !matches!(self.peek(), Token::RBracket(_)) {
                                step_expr = Some(self.parse_expression()?);
                            }
                        } else if !matches!(self.peek(), Token::RBracket(_)) {
                            // xs[start:stop] or xs[start:stop:step]
                            stop_expr = Some(self.parse_expression()?);
                            if slice_colon(self.peek()) {
                                self.advance();
                                if !matches!(self.peek(), Token::RBracket(_)) {
                                    step_expr = Some(self.parse_expression()?);
                                }
                            }
                        }
                        self.expect(Token::RBracket(SourceLocation { line: 0, col: 0 }))?;

                        let null = || Expression::NullLiteral {
                            meta: self.make_meta(),
                        };
                        Expression::CapabilityCall {
                            name: "seq.slice".to_string(),
                            args: vec![
                                left,
                                index,
                                stop_expr.unwrap_or_else(null),
                                step_expr.unwrap_or_else(null),
                            ],
                            meta: self.make_meta(),
                        }
                    } else {
                        // Regular index access: xs[i]
                        self.expect(Token::RBracket(SourceLocation { line: 0, col: 0 }))?;

                        Expression::Index {
                            target: Box::new(left),
                            index: Box::new(index),
                            meta: self.make_meta(),
                        }
                    }
                }
            } else if op == "()" {
                // Function call
                let args = self.parse_arguments()?;
                self.expect(Token::RParen(SourceLocation { line: 0, col: 0 }))?;

                match left {
                    Expression::Var { name, meta } => Expression::Call {
                        function: name,
                        args,
                        meta,
                    },
                    Expression::GetField { target, field, .. } => match *target {
                        Expression::Var { name: obj, meta } => Expression::CapabilityCall {
                            name: format!("{}.{}", obj, field),
                            args,
                            meta,
                        },
                        // A computed receiver (`f().m(x)`, `S { n: 3 }.size()`,
                        // `h[k].m(x)`): the member resolves on the receiver's
                        // Kind at run time (`call_member`, CRUSH-277 S5).
                        target => Expression::MethodCall {
                            target: Box::new(target),
                            method: field,
                            args,
                            meta: op_meta,
                        },
                    },
                    // Any other postfix expression may be called:
                    // `h[k](41)`, `f(x)(y)`, `make_adder()(3)`, `(|| a)(…)`.
                    // The callee's value is looked up and called at run time
                    // — identical semantics to `let f = …; f(args)`
                    // (CRUSH-251's `call_value`, CRUSH-363).
                    callee => Expression::CallValue {
                        callee: Box::new(callee),
                        args,
                        meta: op_meta,
                    },
                }
            } else {
                // Binary operator
                // `a += 1` / `a &= 10`: compound assignment is not
                // supported. The lexer produces `<op>` then `=` and the
                // RHS parse would die with the generic "unexpected token
                // in expression: `=`". Catch it here, where the operator
                // and the left side are known, and say what to write
                // instead (#655 nit 2; pins #450).
                if matches!(self.peek(), Token::Assign(_))
                    && matches!(
                        op,
                        "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" | "<<" | ">>" | "&&" | "||"
                    )
                {
                    let (line, col) = self.get_location(self.peek());
                    let msg = match &left {
                        Expression::Var { name, .. } => format!(
                            "compound assignment isn't supported; write `{name} = {name} {op} ...`"
                        ),
                        _ => format!("compound assignment isn't supported; write `x = x {op} ...`"),
                    };
                    self.errors
                        .push(ParseError::UnexpectedToken { line, col, msg });
                    return Err(());
                }
                let right = self.parse_expression_with_precedence(next_min_prec)?;
                Expression::BinaryOp {
                    operator: op.to_string(),
                    left: Box::new(left),
                    right: Box::new(right),
                    meta: op_meta,
                }
            };
            // `left` is now one level inside the node just built.
            if !replaces_left {
                self.height += 1;
            }
            self.check_chain()?;
        }

        Ok(left)
    }

    /// The operand of a prefix `-` / `!`: a primary plus its postfix chain
    /// (field access, indexing and calls bind at 80/90), but no binary
    /// operator — so `!f(x)` is `!(f(x))` and `-a[i]` is `-(a[i])`, while
    /// `-2 * 3` stays `(-2) * 3` and `!a && b` stays `(!a) && b` (CRUSH-128).
    fn parse_unary_operand(&mut self) -> Result<Expression, ()> {
        // `!!!…x` nests as deep as parentheses do, so it counts against the same limit.
        self.enter_depth()?;
        let res = self.parse_expression_with_precedence(80);
        self.depth -= 1;
        res
    }

    /// Parse primary expression
    fn parse_primary(&mut self) -> Result<Expression, ()> {
        match self.peek() {
            // `new Point()` — struct instantiation. Expression::NewStruct is in the CAST and
            // compiler.rs emits `new_struct` for it; the lexer did not even have a `new` keyword,
            // so `new P()` lexed as the identifier "new" and died with "Undefined variable: new".
            // Structs were unusable: you could declare one and never instantiate it.
            Token::New(_) => {
                self.advance();
                let name = match self.peek() {
                    Token::Ident(n, _) => {
                        let n = n.clone();
                        self.advance();
                        n
                    }
                    _ => {
                        let (line, col) = self.get_location(self.peek());
                        self.errors.push(ParseError::Expected {
                            line,
                            col,
                            expected: "struct name after `new`".to_string(),
                            found: self.peek().describe(),
                        });
                        return Err(());
                    }
                };
                // `new P { x: 1 }` — the same struct literal as `P { x: 1 }` (#137).
                if self.structs.contains_key(&name) && matches!(self.peek(), Token::LBrace(_)) {
                    return self.parse_struct_literal(name);
                }
                // `new P()` — the parens are accepted but Expression::NewStruct carries no args,
                // so a constructor argument would be SILENTLY DROPPED. Reject it loudly instead.
                if matches!(self.peek(), Token::LParen(_)) {
                    self.advance();
                    if !matches!(self.peek(), Token::RParen(_)) {
                        let (line, col) = self.get_location(self.peek());
                        self.errors.push(ParseError::UnexpectedToken {
                            line,
                            col,
                            msg: format!(
                                "`new {name}(...)` does not take constructor arguments; \
                                 build it with `new {name}()` and assign fields individually"
                            ),
                        });
                        return Err(());
                    }
                    self.advance();
                }
                Ok(Expression::NewStruct {
                    name,
                    meta: self.make_meta(),
                })
            }
            // `async` is a CONTEXTUAL keyword. The lexer emits Token::Async for it
            // unconditionally, which made the `async.*` capability namespace unreachable:
            // `await async.sleep(100)` died with "Unexpected token in expression: Async"
            // before the parser ever saw the `.`. Treat `async` followed by `.` as the plain
            // identifier it is. (`await` was never the problem — it parses fine.)
            Token::Async(_) if matches!(self.peek_ahead(1), Token::Dot(_)) => {
                self.advance();
                Ok(Expression::Var {
                    name: "async".to_string(),
                    meta: self.make_meta(),
                })
            }
            Token::Int(n, _) => {
                let value = *n;
                self.advance();
                Ok(Expression::IntLiteral {
                    value,
                    meta: self.make_meta(),
                })
            }
            Token::Float(n, _) => {
                let value = *n;
                self.advance();
                Ok(Expression::FloatLiteral {
                    value,
                    meta: self.make_meta(),
                })
            }
            Token::String(s, _) => {
                let value = s.clone();
                self.advance();
                Ok(Expression::StringLiteral {
                    value,
                    meta: self.make_meta(),
                })
            }
            Token::Bar(_) => self.parse_lambda(),
            // Legacy spelling `|>x|> -> expr` (the only one that parsed before #78).
            Token::Pipe(_) => self.parse_lambda(),
            // `|| expr` — a lambda with no parameters (`||` lexes as Or).
            Token::Or(_) => self.parse_lambda(),
            Token::Bool(b, _) => {
                let value = *b;
                self.advance();
                Ok(Expression::BoolLiteral {
                    value,
                    meta: self.make_meta(),
                })
            }
            Token::Null(_) => {
                self.advance();
                Ok(Expression::NullLiteral {
                    meta: self.make_meta(),
                })
            }
            Token::Ident(name, _) => {
                let n = name.clone();
                // Stamp the identifier's own position, before advancing past it.
                let ident_meta = self.make_meta();
                self.advance();
                // Contextual `scope { ... }` structured-concurrency block (#176).
                // Only triggers when `scope` is followed immediately by `{`, so
                // `let scope = ...`, `fn f(scope)`, and `obj.scope` stay valid.
                if n == "scope" && matches!(self.peek(), Token::LBrace(_)) {
                    return self.parse_scope_expression(ident_meta);
                }
                if self.structs.contains_key(&n) && matches!(self.peek(), Token::LBrace(_)) {
                    return self.parse_struct_literal(n);
                }
                // `Point::new` / `Shape::describe` — a path to a static member
                // or method lifted from an `impl`/`trait` (COSM K1.2). Kept as
                // one qualified name, the name of the lifted function.
                let segment = |t: &Token| matches!(t, Token::Ident(_, _) | Token::New(_));
                if matches!(self.peek(), Token::DoubleColon(_)) && segment(self.peek_ahead(1)) {
                    let mut path = n;
                    while matches!(self.peek(), Token::DoubleColon(_))
                        && segment(self.peek_ahead(1))
                    {
                        self.advance();
                        path.push_str("::");
                        match self.peek() {
                            Token::Ident(seg, _) => path.push_str(seg),
                            _ => path.push_str("new"),
                        }
                        self.advance();
                    }
                    return Ok(Expression::Var {
                        name: path,
                        meta: ident_meta,
                    });
                }
                Ok(Expression::Var {
                    name: n,
                    meta: ident_meta,
                })
            }
            Token::LParen(_) => {
                self.advance();
                let expr = self.parse_expression()?;
                self.expect(Token::RParen(SourceLocation { line: 0, col: 0 }))?;
                Ok(expr)
            }
            Token::LBracket(_) => self.parse_array_literal(),
            Token::LBrace(_) => self.parse_object_literal(),
            Token::Match(_) => self.parse_match_expression(),
            Token::Minus(_) => {
                self.advance();
                let operand = self.parse_unary_operand()?;
                Ok(Expression::UnaryOp {
                    operator: "-".to_string(),
                    operand: Box::new(operand),
                    meta: self.make_meta(),
                })
            }
            Token::Not(_) => {
                self.advance();
                let operand = self.parse_unary_operand()?;
                Ok(Expression::UnaryOp {
                    operator: "!".to_string(),
                    operand: Box::new(operand),
                    meta: self.make_meta(),
                })
            }
            // Bitwise NOT (CRUSH-378): `~a` is `-a - 1` on i64, Int only
            // (the semantic checker enforces it, as for the binary ops).
            Token::BitNot(_) => {
                self.advance();
                let operand = self.parse_unary_operand()?;
                Ok(Expression::UnaryOp {
                    operator: "~".to_string(),
                    operand: Box::new(operand),
                    meta: self.make_meta(),
                })
            }
            Token::Await(_) => {
                self.advance();
                let expr = self.parse_expression()?;
                Ok(Expression::Await {
                    expression: Box::new(expr),
                    meta: self.make_meta(),
                })
            }
            Token::Spawn(_) => {
                self.advance();
                let func = match self.peek() {
                    Token::Ident(n, _) => {
                        let name = n.clone();
                        self.advance();
                        name
                    }
                    _ => {
                        let (line, col) = self.get_location(self.peek());
                        self.errors.push(ParseError::Expected {
                            line,
                            col,
                            expected: "function name".to_string(),
                            found: self.peek().describe(),
                        });
                        return Err(());
                    }
                };

                self.expect(Token::LParen(SourceLocation { line: 0, col: 0 }))?;
                let args = self.parse_arguments()?;
                self.expect(Token::RParen(SourceLocation { line: 0, col: 0 }))?;

                Ok(Expression::Spawn {
                    function: func,
                    args,
                    meta: self.make_meta(),
                })
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::UnexpectedToken {
                    line,
                    col,
                    msg: format!("unexpected token in expression: {}", self.peek()),
                });
                Err(())
            }
        }
    }

    /// Parse a structured concurrency scope expression: `scope { ... }` (#176).
    fn parse_scope_expression(
        &mut self,
        meta: HashMap<String, serde_json::Value>,
    ) -> Result<Expression, ()> {
        self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;
        self.skip_newlines();
        let body = self.parse_block()?;
        self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;
        Ok(Expression::Scope { body, meta })
    }

    /// Parse array literal: [1, 2, 3]
    fn parse_array_literal(&mut self) -> Result<Expression, ()> {
        self.expect(Token::LBracket(SourceLocation { line: 0, col: 0 }))?;

        // Array literals may span lines (CRUSH-345): newlines are skipped
        // where an element is expected and before the `,`/`]` decision after
        // an element, mirroring the map literal. A trailing comma before `]`
        // is accepted, as before.
        let mut elements = Vec::new();
        loop {
            self.skip_newlines();
            if matches!(self.peek(), Token::RBracket(_)) || matches!(self.peek(), Token::EOF(_)) {
                break;
            }
            let elem = self.parse_expression()?;
            elements.push(elem);

            self.skip_newlines();
            if matches!(self.peek(), Token::Comma(_)) {
                self.advance();
            } else {
                break;
            }
        }

        self.expect(Token::RBracket(SourceLocation { line: 0, col: 0 }))?;

        Ok(Expression::ArrayLiteral {
            elements,
            meta: self.make_meta(),
        })
    }

    /// Parse object literal: {name: "value", age: 30}
    ///
    /// Map literals may span lines (CRUSH-345): newlines are skipped where a
    /// property name is expected and before the `,`/`}` decision after a
    /// value, mirroring how arrays and call arguments cross line breaks. A
    /// trailing comma before `}` is accepted, as in arrays.
    fn parse_object_literal(&mut self) -> Result<Expression, ()> {
        self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;

        let mut properties = Vec::new();
        loop {
            self.skip_newlines();
            if matches!(self.peek(), Token::RBrace(_)) || matches!(self.peek(), Token::EOF(_)) {
                break;
            }
            let key = match self.peek() {
                Token::Ident(n, _) => {
                    let name = n.clone();
                    self.advance();
                    name
                }
                Token::String(s, _) => {
                    let name = s.clone();
                    self.advance();
                    name
                }
                _ => {
                    let (line, col) = self.get_location(self.peek());
                    self.errors.push(ParseError::Expected {
                        line,
                        col,
                        expected: "property name".to_string(),
                        found: self.peek().describe(),
                    });
                    return Err(());
                }
            };

            self.expect(Token::Colon(SourceLocation { line: 0, col: 0 }))?;

            let value = self.parse_expression()?;
            properties.push((key, value));

            self.skip_newlines();
            if matches!(self.peek(), Token::Comma(_)) {
                self.advance();
            } else {
                break;
            }
        }

        self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;

        Ok(Expression::ObjectLiteral {
            properties,
            meta: self.make_meta(),
        })
    }

    /// Parse lambda expression: |args| { body } or |args| => expr
    /// `|a, b| { body }`, `|a| => expr`, `|a| -> expr`, `|a| expr`, and `|| ...`
    /// with no parameters (#78).
    fn parse_lambda(&mut self) -> Result<Expression, ()> {
        let mut params = Vec::new();
        if matches!(self.peek(), Token::Or(_)) {
            self.advance(); // `||`: no parameters
        } else {
            // `|` opens the parameter list; `|>` is the legacy spelling.
            if !matches!(self.peek(), Token::Bar(_) | Token::Pipe(_)) {
                self.expect(Token::Bar(SourceLocation { line: 0, col: 0 }))?;
            }
            self.advance();
            while !matches!(self.peek(), Token::Bar(_) | Token::Pipe(_) | Token::EOF(_)) {
                match self.peek() {
                    Token::Ident(n, _) => {
                        let name = n.clone();
                        self.advance();

                        let type_hint = if matches!(self.peek(), Token::Colon(_)) {
                            self.advance();
                            self.parse_cast_type()?
                        } else {
                            CastType::Any
                        };
                        params.push((name, type_hint));
                    }
                    _ => {
                        let (line, col) = self.get_location(self.peek());
                        self.errors.push(ParseError::Expected {
                            line,
                            col,
                            expected: "parameter name".to_string(),
                            found: self.peek().describe(),
                        });
                        return Err(());
                    }
                }

                if matches!(self.peek(), Token::Comma(_)) {
                    self.advance();
                }
            }
            if matches!(self.peek(), Token::Pipe(_)) {
                self.advance();
            } else {
                self.expect(Token::Bar(SourceLocation { line: 0, col: 0 }))?;
            }
        }

        let body = if matches!(self.peek(), Token::LBrace(_)) {
            self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;
            let b = self.parse_block()?;
            self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;
            b
        } else {
            // `=>` (the documented form) or `->` before an expression body; a bare
            // expression is accepted too. (This used to fall through to an empty body.)
            if matches!(self.peek(), Token::FatArrow(_) | Token::Arrow(_)) {
                self.advance();
            }
            let expr = self.parse_expression()?;
            vec![Statement::Return {
                value: Some(expr),
                meta: self.make_meta(),
            }]
        };

        Ok(Expression::Lambda {
            params,
            body,
            meta: self.make_meta(),
        })
    }

    fn parse_match_expression(&mut self) -> Result<Expression, ()> {
        self.expect(Token::Match(SourceLocation { line: 0, col: 0 }))?;
        let expression = Box::new(self.parse_expression()?);
        self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;
        self.skip_newlines();

        let mut arms = Vec::new();
        while !matches!(self.peek(), Token::RBrace(_)) && !matches!(self.peek(), Token::EOF(_)) {
            arms.push(self.parse_match_arm()?);
            self.skip_newlines();
        }

        self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;

        Ok(Expression::Match {
            expression,
            arms,
            meta: self.make_meta(),
        })
    }

    fn parse_match_arm(&mut self) -> Result<MatchArm, ()> {
        let pattern = self.parse_pattern()?;
        // Accept either `=>` (FatArrow) or `->` (Arrow) as the match arm separator.
        // FatArrow is preferred; Arrow is kept for backward compat with existing fixtures.
        match self.peek() {
            Token::FatArrow(_) | Token::Arrow(_) => {
                self.advance();
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "=> or ->".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        }

        let body = if matches!(self.peek(), Token::LBrace(_)) {
            self.expect(Token::LBrace(SourceLocation { line: 0, col: 0 }))?;
            let b = self.parse_block()?;
            self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;
            b
        } else {
            let expr = self.parse_expression()?;
            // If there's a comma, skip it
            if matches!(self.peek(), Token::Comma(_)) {
                self.advance();
            }
            vec![Statement::ExprStmt {
                expr,
                meta: self.make_meta(),
            }]
        };

        Ok(MatchArm { pattern, body })
    }

    fn parse_pattern(&mut self) -> Result<Pattern, ()> {
        match self.peek() {
            Token::Int(n, _) => {
                let val = *n;
                self.advance();
                Ok(Pattern::Literal {
                    value: Expression::IntLiteral {
                        value: val,
                        meta: self.make_meta(),
                    },
                })
            }
            Token::String(s, _) => {
                let val = s.clone();
                self.advance();
                Ok(Pattern::Literal {
                    value: Expression::StringLiteral {
                        value: val,
                        meta: self.make_meta(),
                    },
                })
            }
            Token::Bool(b, _) => {
                let val = *b;
                self.advance();
                Ok(Pattern::Literal {
                    value: Expression::BoolLiteral {
                        value: val,
                        meta: self.make_meta(),
                    },
                })
            }
            Token::Ident(name, _) => {
                let n = name.clone();
                if n == "_" {
                    self.advance();
                    Ok(Pattern::Wildcard)
                } else {
                    self.advance();
                    if matches!(self.peek(), Token::LBrace(_)) {
                        // name { field: pattern, ... } — named struct pattern
                        self.advance();
                        let mut fields = Vec::new();
                        while !matches!(self.peek(), Token::RBrace(_))
                            && !matches!(self.peek(), Token::EOF(_))
                        {
                            let f_name = match self.peek() {
                                Token::Ident(fnm, _) => {
                                    let fnm = fnm.clone();
                                    self.advance();
                                    fnm
                                }
                                _ => break,
                            };
                            self.expect(Token::Colon(SourceLocation { line: 0, col: 0 }))?;
                            let f_pattern = self.parse_pattern()?;
                            fields.push((f_name, f_pattern));

                            if matches!(self.peek(), Token::Comma(_)) {
                                self.advance();
                            } else {
                                break;
                            }
                        }
                        self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;
                        Ok(Pattern::Struct { name: n, fields })
                    } else if matches!(self.peek(), Token::LParen(_)) {
                        // name(binding) — tuple-style variant pattern; treated as
                        // a Struct with the binding captured as a wildcard field.
                        // The binding variable name is stored in a synthetic "_" field
                        // so callers only see the variant name.
                        self.advance(); // consume (
                        // Skip the binding variable name (if any)
                        while !matches!(self.peek(), Token::RParen(_) | Token::EOF(_)) {
                            self.advance();
                        }
                        if matches!(self.peek(), Token::RParen(_)) {
                            self.advance(); // consume )
                        }
                        Ok(Pattern::Struct {
                            name: n,
                            fields: Vec::new(),
                        })
                    } else {
                        Ok(Pattern::Identifier { name: n })
                    }
                }
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "pattern".to_string(),
                    found: self.peek().describe(),
                });
                Err(())
            }
        }
    }

    fn parse_import_statement(&mut self) -> Result<Statement, ()> {
        // The position of the `import` / `use` keyword itself — stamped
        // before parsing, since the peek has moved past the statement (to
        // the next line) by the end (CRUSH-110: import errors name this line).
        let meta = self.make_meta();
        let is_use = matches!(self.peek(), Token::Use(_));
        self.advance();

        let import_stmt = if is_use {
            match self.peek() {
                Token::AtIdent(id, _) => {
                    let id = id.clone();
                    self.advance();
                    match id.as_str() {
                        "mcp" => self.parse_mcp_import()?,
                        "cap" => self.parse_capability_import()?,
                        "lang" => self.parse_polyglot_import()?,
                        _ => {
                            let (line, col) = self.get_location(self.peek());
                            self.errors.push(ParseError::UnexpectedToken {
                                line,
                                col,
                                msg: format!("Expected @mcp, @cap, or @lang, found @{}", id),
                            });
                            return Err(());
                        }
                    }
                }
                _ => {
                    let (line, col) = self.get_location(self.peek());
                    self.errors.push(ParseError::Expected {
                        line,
                        col,
                        expected: "identifier after 'use'".to_string(),
                        found: self.peek().describe(),
                    });
                    return Err(());
                }
            }
        } else {
            match self.peek() {
                Token::AtIdent(id, _) => {
                    let id = id.clone();
                    self.advance();
                    self.parse_external_import(id)?
                }
                _ => self.parse_module_import()?,
            }
        };

        if matches!(self.peek(), Token::Semicolon(_)) {
            self.advance();
        }

        Ok(Statement::Import {
            import: import_stmt,
            meta,
        })
    }

    fn parse_module_import(&mut self) -> Result<ImportStatement, ()> {
        let mut path = Vec::new();
        match self.peek() {
            Token::Ident(id, _) => {
                path.push(id.clone());
                self.advance();
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "module path".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        }

        while matches!(self.peek(), Token::Dot(_)) {
            self.advance();
            match self.peek() {
                Token::Ident(id, _) => {
                    path.push(id.clone());
                    self.advance();
                }
                _ => break,
            }
        }

        let module_path = path.join(".");
        let mut alias = None;
        if let Token::Ident(s, _) = self.peek()
            && s == "as"
        {
            self.advance();
            match self.peek() {
                Token::Ident(a, _) => {
                    alias = Some(a.clone());
                    self.advance();
                }
                _ => {
                    let (line, col) = self.get_location(self.peek());
                    self.errors.push(ParseError::Expected {
                        line,
                        col,
                        expected: "alias name".to_string(),
                        found: self.peek().describe(),
                    });
                    return Err(());
                }
            }
        }

        let mut selective = Vec::new();
        if matches!(self.peek(), Token::LBrace(_)) {
            self.advance();
            while !matches!(self.peek(), Token::RBrace(_)) && !matches!(self.peek(), Token::EOF(_))
            {
                match self.peek() {
                    Token::Ident(id, _) => {
                        selective.push(id.clone());
                        self.advance();
                    }
                    _ => break,
                }
                if matches!(self.peek(), Token::Comma(_)) {
                    self.advance();
                } else {
                    break;
                }
            }
            self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;
        }

        Ok(ImportStatement::CrushModule {
            module_path,
            alias,
            selective,
        })
    }

    fn parse_mcp_import(&mut self) -> Result<ImportStatement, ()> {
        let server_url = match self.peek() {
            Token::String(s, _) => {
                let s = s.clone();
                self.advance();
                s
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "server URL string".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        };

        let mut tools = Vec::new();
        if matches!(self.peek(), Token::LBrace(_)) {
            self.advance();
            while !matches!(self.peek(), Token::RBrace(_)) && !matches!(self.peek(), Token::EOF(_))
            {
                match self.peek() {
                    Token::String(s, _) => {
                        tools.push(s.clone());
                        self.advance();
                    }
                    _ => break,
                }
                if matches!(self.peek(), Token::Comma(_)) {
                    self.advance();
                } else {
                    break;
                }
            }
            self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;
        }

        let mut alias = None;
        if let Token::Ident(s, _) = self.peek()
            && s == "as"
        {
            self.advance();
            if let Token::Ident(a, _) = self.peek() {
                alias = Some(a.clone());
                self.advance();
            }
        }

        Ok(ImportStatement::MCPImport {
            server_url,
            tools,
            alias,
        })
    }

    fn parse_capability_import(&mut self) -> Result<ImportStatement, ()> {
        let capability_path = match self.peek() {
            Token::String(s, _) => {
                let s = s.clone();
                self.advance();
                s
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "capability path string".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        };

        let mut permissions = Vec::new();
        if matches!(self.peek(), Token::LBrace(_)) {
            self.advance();
            while !matches!(self.peek(), Token::RBrace(_)) && !matches!(self.peek(), Token::EOF(_))
            {
                match self.peek() {
                    Token::String(s, _) => {
                        permissions.push(s.clone());
                        self.advance();
                    }
                    _ => break,
                }
                if matches!(self.peek(), Token::Comma(_)) {
                    self.advance();
                } else {
                    break;
                }
            }
            self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;
        }

        let mut alias = None;
        if let Token::Ident(s, _) = self.peek()
            && s == "as"
        {
            self.advance();
            if let Token::Ident(a, _) = self.peek() {
                alias = Some(a.clone());
                self.advance();
            }
        }

        Ok(ImportStatement::Capability {
            capability_path,
            permissions,
            alias,
        })
    }

    /// Parse a polyglot block: `@<lang> { <opaque body> }`.
    ///
    /// The lexer has already pre-extracted the body as a single `LangBody`
    /// token using string-aware brace counting, so the parser just stitches
    /// the language name and body together into a `Statement::LangBlock`.
    fn parse_lang_block(&mut self) -> Result<Statement, ()> {
        let (lang, line) = match self.peek() {
            Token::AtIdent(id, loc) => {
                let id = id.clone();
                let line = loc.line;
                self.advance();
                (id, line)
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "@<language>".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        };

        let (code, deps, outputs) = match self.peek() {
            Token::LangBody(body, _, deps, outputs) => {
                let body = body.clone();
                let deps = deps.clone();
                let outputs = outputs.clone();
                self.advance();
                (body, deps, outputs)
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "polyglot block body".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        };

        let mut meta = HashMap::new();
        // CRUSH-18: the `.crush`-source line of the `@lang { ... }` block
        // itself, threaded through to EXEC_LANG's compiled spec so a guest
        // runtime error can be tied back to which polyglot block produced
        // it (not the guest's own internal line numbers — a separate,
        // unmapped coordinate space; see VmError::LangRuntimeError).
        meta.insert("line".to_string(), serde_json::json!(line));
        Ok(Statement::LangBlock {
            lang,
            code,
            variables: Vec::new(),
            outputs,
            deps,
            imports: Vec::new(),
            meta,
        })
    }

    fn parse_polyglot_import(&mut self) -> Result<ImportStatement, ()> {
        let language = match self.peek() {
            Token::Ident(id, _) => {
                let id = id.clone();
                self.advance();
                id
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "language identifier".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        };

        let module_path = match self.peek() {
            Token::String(s, _) => {
                let s = s.clone();
                self.advance();
                s
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "module path string".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        };

        let mut selective = Vec::new();
        if matches!(self.peek(), Token::LBrace(_)) {
            self.advance();
            while !matches!(self.peek(), Token::RBrace(_)) && !matches!(self.peek(), Token::EOF(_))
            {
                match self.peek() {
                    Token::String(s, _) => {
                        selective.push(s.clone());
                        self.advance();
                    }
                    _ => break,
                }
                if matches!(self.peek(), Token::Comma(_)) {
                    self.advance();
                } else {
                    break;
                }
            }
            self.expect(Token::RBrace(SourceLocation { line: 0, col: 0 }))?;
        }

        let mut alias = None;
        if let Token::Ident(s, _) = self.peek()
            && s == "as"
        {
            self.advance();
            if let Token::Ident(a, _) = self.peek() {
                alias = Some(a.clone());
                self.advance();
            }
        }

        Ok(ImportStatement::PolyglotModule {
            language,
            module_path,
            alias,
            selective,
        })
    }

    fn parse_external_import(&mut self, id: String) -> Result<ImportStatement, ()> {
        let resource_type = match id.as_str() {
            "http" => ExternalResourceType::Http,
            "git" => ExternalResourceType::Git,
            "file" => ExternalResourceType::File,
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::UnexpectedToken {
                    line,
                    col,
                    msg: format!("Unknown external resource type: @{}", id),
                });
                return Err(());
            }
        };

        let uri = match self.peek() {
            Token::String(s, _) => {
                let s = s.clone();
                self.advance();
                s
            }
            _ => {
                let (line, col) = self.get_location(self.peek());
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: "URI string".to_string(),
                    found: self.peek().describe(),
                });
                return Err(());
            }
        };

        let mut alias = None;
        if let Token::Ident(s, _) = self.peek()
            && s == "as"
        {
            self.advance();
            if let Token::Ident(a, _) = self.peek() {
                alias = Some(a.clone());
                self.advance();
            }
        }

        Ok(ImportStatement::External {
            uri,
            resource_type,
            alias,
        })
    }

    /// Parse function arguments
    fn parse_arguments(&mut self) -> Result<Vec<Expression>, ()> {
        let mut args = Vec::new();

        while !matches!(self.peek(), Token::RParen(_)) && !matches!(self.peek(), Token::EOF(_)) {
            // Strip named-arg key: `ident = expr` → use only the value
            let is_named = matches!(self.peek(), Token::Ident(_, _))
                && matches!(self.tokens.get(self.pos + 1), Some(Token::Assign(_)));
            if is_named {
                self.advance(); // skip identifier name
                self.advance(); // skip =
            }

            let arg = self.parse_expression()?;
            args.push(arg);

            if matches!(self.peek(), Token::Comma(_)) {
                self.advance();
            } else {
                break;
            }
        }

        Ok(args)
    }

    // ── Annotation helpers ───────────────────────────────────────────────────

    /// Consume the `{` of an annotation block (the current token).
    fn open_annotation_block(&mut self, name: &'static str) -> AnnotationBlock {
        let (line, col) = self.current_location();
        self.advance(); // consume {
        AnnotationBlock {
            name,
            line,
            col,
            errors_before: self.errors.len(),
        }
    }

    /// The next key of an open annotation block, and whether a `:` followed it.
    /// `None` at the end of the block: its `}` (consumed), or, with an error,
    /// anything else, the end of the file included.
    fn annotation_key(&mut self, block: &AnnotationBlock) -> Option<(String, bool)> {
        self.skip_newlines();
        if matches!(self.peek(), Token::RBrace(_)) {
            self.advance();
            return None;
        }
        let key = self.read_annotation_key();
        if key.is_empty() {
            let at_end = matches!(self.peek(), Token::EOF(_));
            // An unclosed `[` inside the block has been reported already.
            if !at_end || self.errors.len() == block.errors_before {
                let (line, col) = self.current_location();
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: format!(
                        "{}`}}` to close the `@{}` block opened at line {}, column {}",
                        if at_end { "" } else { "a key or " },
                        block.name,
                        block.line,
                        block.col
                    ),
                    found: self.peek().describe(),
                });
            }
            self.leave_annotation_block();
            return None;
        }
        let colon = matches!(self.peek(), Token::Colon(_));
        if colon {
            self.advance();
        }
        Some((key, colon))
    }

    /// Between two entries: newlines, and at most one comma
    /// (`@module { purpose: "x", capabilities: [fs.cat] }`).
    fn annotation_separator(&mut self) {
        self.skip_newlines();
        if matches!(self.peek(), Token::Comma(_)) {
            self.advance();
            self.skip_newlines();
        }
    }

    /// After an error in an annotation block: go on behind its `}` if it has
    /// one, else right here, so what follows is still parsed as code.
    fn leave_annotation_block(&mut self) {
        let mut depth = 1usize;
        for (i, token) in self.tokens.iter().enumerate().skip(self.pos) {
            match token {
                Token::LBrace(_) => depth += 1,
                Token::RBrace(_) => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                self.pos = i;
                self.advance();
                return;
            }
        }
    }

    /// Parse `{ key: value … }` (the current token is the `{`). `entry` parses
    /// the value of a key it knows and says what that key takes; for any other
    /// key it returns `None`, and the value is skipped.
    ///
    /// Whatever is not an entry is an error, never skipped: with the `}`
    /// forgotten, it is the program's own code (CRUSH-191).
    fn parse_annotation_block(
        &mut self,
        name: &'static str,
        mut entry: impl FnMut(&mut Self, &str) -> Option<&'static str>,
    ) {
        let block = self.open_annotation_block(name);
        loop {
            self.skip_newlines();
            let (key_line, key_col) = self.current_location();
            let Some((key, colon)) = self.annotation_key(&block) else {
                return;
            };
            self.skip_newlines();
            let value_at = self.pos;
            let takes = match entry(self, &key) {
                Some(takes) => takes,
                None if colon => {
                    self.skip_at_value();
                    "a value"
                }
                None => {
                    self.errors.push(ParseError::UnexpectedToken {
                        line: key_line,
                        col: key_col,
                        msg: format!(
                            "`{key}` is not a key of the `@{name}` block opened at line {}, \
                             column {}, and no `:` follows it; is the closing `}}` missing?",
                            block.line, block.col
                        ),
                    });
                    self.leave_annotation_block();
                    return;
                }
            };
            if self.pos == value_at {
                let (line, col) = self.current_location();
                self.errors.push(ParseError::Expected {
                    line,
                    col,
                    expected: format!(
                        "{takes} for `{key}` in the `@{name}` block opened at line {}, column {}",
                        block.line, block.col
                    ),
                    found: self.peek().describe(),
                });
                self.leave_annotation_block();
                return;
            }
            self.annotation_separator();
        }
    }

    /// Parse `@module { purpose: "...", exports: [...], ... }` → `ModuleManifest`.
    fn parse_module_block(&mut self) -> Result<ModuleManifest, ()> {
        self.skip_newlines();
        if !matches!(self.peek(), Token::LBrace(_)) {
            let (line, col) = self.get_location(self.peek());
            self.errors.push(ParseError::Expected {
                line,
                col,
                expected: "{ after @module".to_string(),
                found: self.peek().describe(),
            });
            return Err(());
        }

        let mut manifest = ModuleManifest::default();
        self.parse_annotation_block("module", |p, key| {
            match key {
                "purpose" => {
                    manifest.purpose = p.parse_at_string_value();
                    return AT_STRING;
                }
                "exports" => manifest.exports = p.parse_at_list(),
                "related" => manifest.related = p.parse_at_list(),
                "exhaustive_types" => manifest.exhaustive_types = p.parse_at_list(),
                "capabilities" => {
                    let items = p.parse_at_list();
                    manifest
                        .capabilities
                        .get_or_insert_with(Vec::new)
                        .extend(items)
                }
                "invariants" => {
                    let items = p.parse_at_list();
                    manifest
                        .invariants
                        .extend(items.into_iter().map(|n| Invariant {
                            name: n,
                            description: String::new(),
                            applies_to: Vec::new(),
                            consequence: None,
                            check_source: None,
                        }))
                }
                // A list of strings here is a no-op (needs a richer type).
                "changelog" => {
                    p.parse_at_list();
                }
                _ => return None,
            }
            AT_LIST
        });
        Ok(manifest)
    }

    /// Parse `@invariant "name" { description: "...", applies_to: [...], consequence: "..." }`.
    fn parse_invariant_block(&mut self) -> Result<Invariant, ()> {
        self.skip_newlines();

        let name = self.parse_at_string_value();
        self.skip_newlines();

        if !matches!(self.peek(), Token::LBrace(_)) {
            // Bare `@invariant "name"` with no block is valid — treat as name-only
            return Ok(Invariant {
                name,
                description: String::new(),
                applies_to: Vec::new(),
                consequence: None,
                check_source: None,
            });
        }

        let mut inv = Invariant {
            name,
            description: String::new(),
            applies_to: Vec::new(),
            consequence: None,
            check_source: None,
        };
        self.parse_annotation_block("invariant", |p, key| {
            match key {
                "description" | "reason" => inv.description = p.parse_at_string_value(),
                "applies_to" | "applies-to" => {
                    inv.applies_to = p.parse_at_list();
                    return AT_LIST;
                }
                "consequence" => inv.consequence = p.parse_at_optional_string(),
                "check" => inv.check_source = p.parse_at_optional_string(),
                _ => return None,
            }
            AT_STRING
        });
        Ok(inv)
    }

    /// Parse the body of a function-level annotation after the `@name` has been consumed.
    /// Writes into `ann`.
    fn parse_fn_annotation_body(&mut self, name: &str, ann: &mut FunctionAnnotations) {
        match name {
            "errors" => {
                self.skip_newlines();
                if matches!(self.peek(), Token::LBrace(_)) {
                    ann.errors_weighted.extend(self.parse_weighted_errors());
                } else {
                    ann.errors.extend(self.parse_at_items());
                }
            }
            "reads" => ann.reads.extend(self.parse_at_items()),
            "writes" => ann.writes.extend(self.parse_at_items()),
            "does-not-write" => ann.does_not_write.extend(self.parse_at_items()),
            "covers" => ann.covers.extend(self.parse_at_items()),
            "relies-on" => ann.relies_on.extend(self.parse_at_items()),
            "complexity" => {
                if let Token::Int(n, _) = self.peek() {
                    let v = (*n).clamp(0, 100) as u8;
                    self.advance();
                    ann.complexity = Some(v);
                }
            }
            "invalidates" => ann.invalidates.extend(self.parse_at_items()),
            "must-call-before" => ann.must_call_before.extend(self.parse_at_items()),
            "must-call-after" => ann.must_call_after.extend(self.parse_at_items()),
            _ => {}
        }
    }

    /// Parse a `@decision "name" { chose: ..., over: [...], because: ..., revisit_if: [...] }` block.
    fn parse_decision_block(&mut self) -> DecisionNode {
        self.skip_newlines();
        let name = self.parse_at_string_value();
        self.skip_newlines();
        if !matches!(self.peek(), Token::LBrace(_)) {
            return DecisionNode {
                name,
                chose: String::new(),
                over: Vec::new(),
                because: String::new(),
                revisit_if: Vec::new(),
            };
        }
        let mut node = DecisionNode {
            name,
            chose: String::new(),
            over: Vec::new(),
            because: String::new(),
            revisit_if: Vec::new(),
        };
        self.parse_annotation_block("decision", |p, key| {
            match key {
                "chose" => node.chose = p.parse_at_string_value(),
                "because" | "reason" => node.because = p.parse_at_string_value(),
                "over" => {
                    node.over = p.parse_at_list();
                    return AT_LIST;
                }
                "revisit_if" | "revisit-if" => {
                    node.revisit_if = p.parse_at_list();
                    return AT_LIST;
                }
                _ => return None,
            }
            AT_STRING
        });
        node
    }

    /// Parse an annotation item list: either `[a, b, c]` or a single bare item.
    /// Returns the items as strings. Items may be qualified (`thread.ip`, `Foo::Bar`).
    fn parse_at_items(&mut self) -> Vec<String> {
        self.skip_newlines();
        if matches!(self.peek(), Token::LBracket(_)) {
            self.parse_at_list()
        } else {
            // Single bare item
            let s = self.parse_at_qualified_ident();
            if s.is_empty() { Vec::new() } else { vec![s] }
        }
    }

    /// Parse `[ item, item, ... ]` — items are strings or qualified identifiers.
    fn parse_at_list(&mut self) -> Vec<String> {
        self.skip_newlines();
        if !matches!(self.peek(), Token::LBracket(_)) {
            return Vec::new();
        }
        let (open_line, open_col) = self.current_location();
        self.advance(); // consume [

        let mut items = Vec::new();
        self.skip_newlines();

        while !matches!(self.peek(), Token::RBracket(_)) && !matches!(self.peek(), Token::EOF(_)) {
            let item = match self.peek() {
                Token::String(s, _) => {
                    let s = s.clone();
                    self.advance();
                    s
                }
                Token::Ident(_, _) => self.parse_at_qualified_ident(),
                _ => {
                    self.advance(); // skip unexpected token
                    continue;
                }
            };
            if !item.is_empty() {
                items.push(item);
            }
            self.skip_newlines();
            if matches!(self.peek(), Token::Comma(_)) {
                self.advance();
                self.skip_newlines();
            }
        }

        if matches!(self.peek(), Token::RBracket(_)) {
            self.advance(); // consume ]
        } else {
            let (line, col) = self.current_location();
            self.errors.push(ParseError::Expected {
                line,
                col,
                expected: format!(
                    "`]` to close the list opened at line {open_line}, column {open_col}"
                ),
                found: self.peek().describe(),
            });
        }
        items
    }

    /// Read a single string value: either a `"string"` token or a qualified identifier.
    fn parse_at_string_value(&mut self) -> String {
        self.skip_newlines();
        match self.peek() {
            Token::String(s, _) => {
                let s = s.clone();
                self.advance();
                s
            }
            Token::Ident(_, _) => self.parse_at_qualified_ident(),
            _ => String::new(),
        }
    }

    /// [`Self::parse_at_string_value`], with an empty string as `None`.
    fn parse_at_optional_string(&mut self) -> Option<String> {
        Some(self.parse_at_string_value()).filter(|s| !s.is_empty())
    }

    /// Read a qualified identifier for annotation values.
    ///
    /// Handles:
    /// - `thread.ip`, `vm.types` — dot-qualified
    /// - `VmError::StackUnderflow` — double-colon qualified
    /// - `rc-refcell-not-send` — kebab-case (hyphen chains, annotation names only)
    ///
    /// The hyphen handling is safe here because this method is called exclusively
    /// from annotation parsing helpers where `-` as subtraction cannot appear.
    fn parse_at_qualified_ident(&mut self) -> String {
        let base = match self.peek() {
            Token::Ident(s, _) => {
                let s = s.clone();
                self.advance();
                s
            }
            _ => return String::new(),
        };

        let mut result = base;
        loop {
            match self.peek() {
                Token::Dot(_) => {
                    self.advance();
                    if let Token::Ident(part, _) = self.peek() {
                        let part = part.clone();
                        self.advance();
                        result.push('.');
                        result.push_str(&part);
                    } else {
                        break;
                    }
                }
                Token::DoubleColon(_) => {
                    self.advance();
                    if let Token::Ident(part, _) = self.peek() {
                        let part = part.clone();
                        self.advance();
                        result.push_str("::");
                        result.push_str(&part);
                    } else {
                        break;
                    }
                }
                Token::Minus(_) => {
                    // If the token after `-` is a word (ident or keyword), treat
                    // this as a kebab-case hyphen.  Keywords are valid word-parts
                    // in annotation value paths (e.g. `revisit-if`).
                    let next_is_word = self.tokens.get(self.pos + 1).is_some_and(|t| {
                        matches!(t, Token::Ident(_, _)) || Self::kw_text(t).is_some()
                    });
                    if next_is_word {
                        self.advance(); // consume `-`
                        let kw = Self::kw_text(self.peek());
                        let part = if let Some(s) = kw {
                            let owned = s.to_string();
                            self.advance();
                            owned
                        } else if let Token::Ident(p, _) = self.peek() {
                            let p = p.clone();
                            self.advance();
                            p
                        } else {
                            break;
                        };
                        result.push('-');
                        result.push_str(&part);
                    } else {
                        break;
                    }
                }
                _ => break,
            }
        }
        result
    }

    /// Parse `@wip { intent: "...", todo: [...], ... }` → `WipNode`.
    fn parse_wip_block(&mut self) -> WipNode {
        self.skip_newlines();
        if !matches!(self.peek(), Token::LBrace(_)) {
            return WipNode::default();
        }

        let mut wip = WipNode::default();
        self.parse_annotation_block("wip", |p, key| {
            match key {
                "intent" => {
                    wip.intent = p.parse_at_string_value();
                    return AT_STRING;
                }
                "started_by" | "started-by" => {
                    wip.started_by = p.parse_at_optional_string();
                    return AT_STRING;
                }
                "done" => wip.done = p.parse_at_list(),
                "todo" => wip.todo = p.parse_at_list(),
                "unresolved" => wip.unresolved = p.parse_at_list(),
                _ => return None,
            }
            AT_LIST
        });
        wip
    }

    /// Parse `@temporary { reason: "...", expires_when: "...", ... }` → `TemporaryNode`.
    fn parse_temporary_block(&mut self) -> TemporaryNode {
        self.skip_newlines();
        if !matches!(self.peek(), Token::LBrace(_)) {
            return TemporaryNode::default();
        }

        let mut tmp = TemporaryNode::default();
        self.parse_annotation_block("temporary", |p, key| {
            match key {
                "reason" => tmp.reason = p.parse_at_string_value(),
                "expires_when" | "expires-when" => tmp.expires_when = p.parse_at_optional_string(),
                "owner" => tmp.owner = p.parse_at_optional_string(),
                "added" => tmp.added = p.parse_at_optional_string(),
                _ => return None,
            }
            AT_STRING
        });
        tmp
    }

    /// Parse `{ Variant: likely, ... }` — a weighted-errors block. A variant
    /// alone (`{ Timeout, BadJump }`) is `possible`.
    fn parse_weighted_errors(&mut self) -> Vec<WeightedError> {
        if !matches!(self.peek(), Token::LBrace(_)) {
            return Vec::new();
        }
        let block = self.open_annotation_block("errors");

        let mut items = Vec::new();
        while let Some((variant, colon)) = self.annotation_key(&block) {
            let likelihood_str = if colon {
                self.skip_newlines();
                self.read_annotation_key()
            } else {
                match self.peek() {
                    Token::Ident(s, _) if matches!(s.as_str(), "likely" | "possible" | "rare") => {
                        self.read_annotation_key()
                    }
                    Token::Comma(_)
                    | Token::Newline(_)
                    | Token::Comment(..)
                    | Token::RBrace(_)
                    | Token::EOF(_) => String::new(),
                    _ => {
                        let (line, col) = self.current_location();
                        self.errors.push(ParseError::Expected {
                            line,
                            col,
                            expected: format!(
                                "`:` and a likelihood after `{variant}` in the `@errors` block \
                                 opened at line {}, column {}",
                                block.line, block.col
                            ),
                            found: self.peek().describe(),
                        });
                        self.leave_annotation_block();
                        break;
                    }
                }
            };
            let likelihood = match likelihood_str.as_str() {
                "likely" => ErrorLikelihood::Likely,
                "possible" => ErrorLikelihood::Possible,
                "rare" => ErrorLikelihood::Rare,
                _ => ErrorLikelihood::Possible, // default
            };
            items.push(WeightedError {
                variant,
                likelihood,
            });
            self.annotation_separator();
        }
        items
    }

    /// Read a kebab-case field key from an annotation block.
    ///
    /// Handles names like `revisit-if` where `if` is a reserved keyword: in
    /// annotation context every keyword is a valid bare word.  Returns an empty
    /// string (without advancing) when the current token cannot start a key.
    fn read_annotation_key(&mut self) -> String {
        self.skip_newlines();
        // First segment: plain ident or keyword used as a bare name.
        let kw = Self::kw_text(self.peek());
        let first = if let Some(s) = kw {
            let owned = s.to_string();
            self.advance();
            owned
        } else {
            match self.peek() {
                Token::Ident(k, _) => {
                    let k = k.clone();
                    self.advance();
                    k
                }
                _ => return String::new(),
            }
        };
        // Extend with kebab segments (`-` followed by an ident or keyword).
        let mut result = first;
        loop {
            if !matches!(self.peek(), Token::Minus(_)) {
                break;
            }
            // Look past the Minus: is the next token a word?
            let next_is_word = self
                .tokens
                .get(self.pos + 1)
                .is_some_and(|t| matches!(t, Token::Ident(_, _)) || Self::kw_text(t).is_some());
            if !next_is_word {
                break;
            }
            self.advance(); // consume `-`
            let kw = Self::kw_text(self.peek());
            let part = if let Some(s) = kw {
                let owned = s.to_string();
                self.advance();
                owned
            } else {
                match self.peek() {
                    Token::Ident(p, _) => {
                        let p = p.clone();
                        self.advance();
                        p
                    }
                    _ => break,
                }
            };
            result.push('-');
            result.push_str(&part);
        }
        result
    }

    /// If `token` is a keyword that is valid as a bare word in annotation
    /// field-name position, return its source spelling; otherwise `None`.
    fn kw_text(token: &Token) -> Option<&'static str> {
        match token {
            Token::If(_) => Some("if"),
            // Word-form logical operators (#138) — e.g. `rc-refcell-not-send`.
            // Only consulted after a kebab `-`, so the `&&`/`||`/`!` spellings
            // of these tokens never reach here in practice.
            Token::And(_) => Some("and"),
            Token::Or(_) => Some("or"),
            Token::Not(_) => Some("not"),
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
            Token::Let(_) => Some("let"),
            Token::Mut(_) => Some("mut"),
            Token::Fn(_) => Some("fn"),
            Token::Struct(_) => Some("struct"),
            Token::Use(_) => Some("use"),
            Token::Async(_) => Some("async"),
            Token::Await(_) => Some("await"),
            Token::New(_) => Some("new"),
            Token::Match(_) => Some("match"),
            _ => None,
        }
    }

    /// Skip over an unknown annotation value (string, list, or single token).
    fn skip_at_value(&mut self) {
        self.skip_newlines();
        match self.peek() {
            Token::String(_, _) | Token::Int(_, _) | Token::Float(_, _) => {
                self.advance();
            }
            Token::LBracket(_) => {
                self.advance();
                let mut depth = 1;
                while depth > 0 && !matches!(self.peek(), Token::EOF(_)) {
                    match self.peek() {
                        Token::LBracket(_) => {
                            depth += 1;
                            self.advance();
                        }
                        Token::RBracket(_) => {
                            depth -= 1;
                            self.advance();
                        }
                        _ => {
                            self.advance();
                        }
                    }
                }
            }
            Token::LBrace(_) => {
                self.advance();
                let mut depth = 1;
                while depth > 0 && !matches!(self.peek(), Token::EOF(_)) {
                    match self.peek() {
                        Token::LBrace(_) => {
                            depth += 1;
                            self.advance();
                        }
                        Token::RBrace(_) => {
                            depth -= 1;
                            self.advance();
                        }
                        _ => {
                            self.advance();
                        }
                    }
                }
            }
            Token::Bool(_, _) | Token::Null(_) => {
                self.advance();
            }
            Token::Minus(_)
                if matches!(self.peek_ahead(1), Token::Int(_, _) | Token::Float(_, _)) =>
            {
                self.advance();
                self.advance();
            }
            Token::Ident(_, _) => {
                self.parse_at_qualified_ident();
            }
            _ => {}
        }
    }

    // ── AI soft-keyword statement parsers ────────────────────────────────────

    /// Parse `semantic_switch <expr> { case "concept": <stmts>… fallback: <stmts> }`.
    fn parse_semantic_switch_statement(&mut self) -> Result<Statement, ()> {
        self.advance(); // consume "semantic_switch" identifier

        let target = self.parse_expression()?;
        self.skip_newlines();

        if !matches!(self.peek(), Token::LBrace(_)) {
            let (line, col) = self.get_location(self.peek());
            self.errors.push(ParseError::Expected {
                line,
                col,
                expected: "{ after semantic_switch target".to_string(),
                found: self.peek().describe(),
            });
            return Err(());
        }
        self.advance(); // consume {

        let mut cases: Vec<(String, Vec<Statement>)> = Vec::new();
        let mut fallback: Option<Vec<Statement>> = None;

        loop {
            self.skip_newlines();
            match self.peek().clone() {
                Token::RBrace(_) => {
                    self.advance();
                    break;
                }
                Token::EOF(_) => break,
                Token::Ident(kw, _) if kw == "case" => {
                    self.advance(); // consume "case"
                    let concept = self.parse_at_string_value();
                    if matches!(self.peek(), Token::Colon(_)) {
                        self.advance();
                    }
                    let body = self.parse_case_body()?;
                    cases.push((concept, body));
                }
                Token::Ident(kw, _) if kw == "fallback" => {
                    self.advance(); // consume "fallback"
                    if matches!(self.peek(), Token::Colon(_)) {
                        self.advance();
                    }
                    let body = self.parse_case_body()?;
                    fallback = Some(body);
                }
                other => {
                    let (line, col) = self.get_location(&other);
                    self.errors.push(ParseError::Expected {
                        line,
                        col,
                        expected: "case or fallback".to_string(),
                        found: other.describe(),
                    });
                    return Err(());
                }
            }
        }

        Ok(Statement::AI(cast_ai::AIStatement::SemanticSwitch {
            target: Box::new(target),
            cases,
            fallback,
        }))
    }

    /// Parse statements until the next `case`, `fallback`, or `}` at the switch level.
    fn parse_case_body(&mut self) -> Result<Vec<Statement>, ()> {
        let mut stmts = Vec::new();
        loop {
            self.skip_newlines();
            if self.at_switch_case_boundary() {
                break;
            }
            if matches!(self.peek(), Token::EOF(_)) {
                break;
            }
            match self.parse_statement() {
                Ok(stmt) => stmts.push(stmt),
                Err(()) => break,
            }
        }
        Ok(stmts)
    }

    /// True when the next non-newline token starts a new switch arm or closes the switch.
    fn at_switch_case_boundary(&self) -> bool {
        let mut i = self.pos;
        while i < self.tokens.len() {
            match &self.tokens[i] {
                Token::Newline(_) => i += 1,
                Token::Ident(name, _) if name == "case" || name == "fallback" => return true,
                Token::RBrace(_) | Token::EOF(_) => return true,
                _ => return false,
            }
        }
        true
    }
}

/// Simple parameter struct for parsing
#[derive(Debug, Clone)]
pub struct Parameter {
    pub name: String,
    pub type_hint: CastType,
}

/// `main()` as a statement on its own: no arguments, result unused.
fn is_bare_main_call(stmt: &Statement) -> bool {
    matches!(
        stmt,
        Statement::ExprStmt {
            expr: Expression::Call { function, args, .. },
            ..
        } if function == "main" && args.is_empty()
    )
}

/// Record `pub` on a `struct` / `trait` declaration (`meta["pub"] = true`,
/// V1, #519). Other statements are returned unchanged.
fn mark_pub(mut stmt: Statement) -> Statement {
    if let Statement::StructDef { meta, .. } | Statement::TraitDef { meta, .. } = &mut stmt {
        meta.insert("pub".to_string(), serde_json::Value::Bool(true));
    }
    stmt
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn test_parse_literal() {
        let source = "42";
        let program = Parser::parse(source).unwrap();
        assert!(program.functions.contains_key("main"));
    }

    #[test]
    fn test_parse_let_statement() {
        let source = "let x = 42";
        let program = Parser::parse(source).unwrap();
        assert!(program.functions.contains_key("main"));
    }

    #[test]
    fn test_parse_function() {
        let source = r#"
fn add(x: Int, y: Int) -> Int {
    return x + y
}
"#;
        let program = Parser::parse(source).unwrap();
        assert!(program.functions.contains_key("add"));
    }

    #[test]
    fn test_parse_if_statement() {
        let source = r#"
if x > 0 {
    print("positive")
} else {
    print("non-positive")
}
"#;
        let program = Parser::parse(source).unwrap();
        assert!(program.functions.contains_key("main"));
    }

    #[test]
    fn test_parse_array_literal() {
        let source = "[1, 2, 3]";
        let program = Parser::parse(source).unwrap();
        assert!(program.functions.contains_key("main"));
    }

    #[test]
    fn test_parse_object_literal() {
        let source = r#"{name: "test", value: 42}"#;
        let program = Parser::parse(source).unwrap();
        assert!(program.functions.contains_key("main"));
    }

    #[test]
    fn test_parse_pipeline() {
        let source = "data |> process |> output";
        let program = Parser::parse(source).unwrap();
        assert!(program.functions.contains_key("main"));
    }

    /// A call on a subscript (and any other postfix expression) parses —
    /// CRUSH-363. Previously "Cannot call non-function": the call rule only
    /// accepted a bare name (or `name.field`).
    #[test]
    fn test_parse_call_on_subscript_and_computed_callees() {
        let source = r#"
fn main() {
    let h = { add: |a| => a + 1 }
    let k = "add"
    print(h[k](41))
}
"#;
        let program = Parser::parse(source).unwrap();
        let main = &program.functions["main"];
        let call = main
            .body
            .iter()
            .find_map(|stmt| match stmt {
                Statement::ExprStmt { expr, .. } => match expr {
                    Expression::Call { function, args, .. } if function == "print" => {
                        Some(args.first().unwrap().clone())
                    }
                    _ => None,
                },
                _ => None,
            })
            .expect("print(h[k](41)) statement");
        // The argument is a call on the subscript value, not a parse error.
        match &call {
            Expression::CallValue { callee, args, .. } => {
                assert!(matches!(**callee, Expression::Index { .. }), "{callee:?}");
                assert_eq!(args.len(), 1);
            }
            other => panic!("expected CallValue, got {other:?}"),
        }
    }

    /// `f(x)(y)`, `(g)(x)` and a computed method receiver (`S { … }.m()`)
    /// parse too — the same relaxed rule.
    #[test]
    fn test_parse_chained_and_receiver_calls() {
        for (snippet, expect) in [
            ("make_adder(3)(4)", "CallValue"),
            ("(make_adder(7))(1)", "CallValue"),
            ("Point { x: 1 }.sum()", "MethodCall"),
        ] {
            let source = format!("struct Point {{ x }}\nfn main() {{\n    let r = {snippet}\n}}\n");
            let program = Parser::parse(&source).unwrap();
            let main = &program.functions["main"];
            let found = main.body.iter().find_map(|stmt| match stmt {
                Statement::VarDecl { value, .. } => Some(match value {
                    Expression::CallValue { .. } => "CallValue",
                    Expression::MethodCall { .. } => "MethodCall",
                    _ => "other",
                }),
                _ => None,
            });
            assert_eq!(found, Some(expect), "{snippet}");
        }
    }

    #[test]
    fn test_multi_error_reporting() {
        let source = r#"
let x = 42
let y =
let = 7
let z = 100
"#;
        let result = Parser::parse(source);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors.len() > 1);
        // Check that errors have line/col information
        for error in &errors {
            if let ParseError::Expected { line, col, .. } = error {
                assert!(*line > 0);
                assert!(*col > 0);
            }
        }
    }

    #[test]
    fn test_error_recovery() {
        let source = r#"
let x = 42
invalid syntax here
let y = 100
"#;
        let result = Parser::parse(source);
        // Should recover and parse the valid statements
        assert!(result.is_ok());
        let program = result.unwrap();
        assert!(program.functions.contains_key("main"));
    }

    #[test]
    fn test_module_annotation() {
        let source = r#"
@module {
    purpose: "unit test module"
    exports: [run, stop]
    related: [vm.types]
}

fn run() {
    return 0
}
"#;
        let program = Parser::parse(source).unwrap();
        let manifest = program.manifest.expect("manifest should be set");
        assert_eq!(manifest.purpose, "unit test module");
        assert_eq!(manifest.exports, vec!["run", "stop"]);
        assert_eq!(manifest.related, vec!["vm.types"]);
        assert!(program.functions.contains_key("run"));
    }

    #[test]
    fn test_invariant_annotation() {
        let source = r#"
@invariant "no-reenter" {
    description: "no re-entrancy allowed"
    applies_to: [dispatch, execute_one]
    consequence: "deadlock"
}

fn dispatch() {
    return 0
}
"#;
        let program = Parser::parse(source).unwrap();
        let manifest = program.manifest.expect("manifest should be set");
        assert_eq!(manifest.invariants.len(), 1);
        let inv = &manifest.invariants[0];
        assert_eq!(inv.name, "no-reenter");
        assert_eq!(inv.description, "no re-entrancy allowed");
        assert_eq!(inv.applies_to, vec!["dispatch", "execute_one"]);
        assert_eq!(inv.consequence.as_deref(), Some("deadlock"));
    }

    #[test]
    fn test_exhaustive_match_sites_annotation() {
        let source = r#"
@exhaustive-match-sites [Value, StepAction]

fn main() {
    return 0
}
"#;
        let program = Parser::parse(source).unwrap();
        let manifest = program.manifest.expect("manifest should be set");
        assert!(manifest.exhaustive_types.contains(&"Value".to_string()));
        assert!(
            manifest
                .exhaustive_types
                .contains(&"StepAction".to_string())
        );
    }

    #[test]
    fn test_function_annotations() {
        let source = r#"
@errors [VmError::StackUnderflow, VmError::StepQuota]
@reads [thread.ip, thread.stack]
@writes [thread.ip, thread.out_parts]
@does-not-write [program]
@covers VmError::StackUnderflow
@relies-on rc-refcell-not-send
fn execute_one() {
    return 0
}
"#;
        let program = Parser::parse(source).unwrap();
        let func = program
            .functions
            .get("execute_one")
            .expect("function should exist");
        let ann = func
            .annotations
            .as_ref()
            .expect("annotations should be set");
        assert_eq!(
            ann.errors,
            vec!["VmError::StackUnderflow", "VmError::StepQuota"]
        );
        assert_eq!(ann.reads, vec!["thread.ip", "thread.stack"]);
        assert_eq!(ann.writes, vec!["thread.ip", "thread.out_parts"]);
        assert_eq!(ann.does_not_write, vec!["program"]);
        assert_eq!(ann.covers, vec!["VmError::StackUnderflow"]);
        assert_eq!(ann.relies_on, vec!["rc-refcell-not-send"]);
    }

    #[test]
    fn test_annotations_do_not_apply_to_next_function() {
        let source = r#"
@errors [VmError::Foo]
fn first() {
    return 0
}
fn second() {
    return 0
}
"#;
        let program = Parser::parse(source).unwrap();
        let first = program.functions.get("first").expect("first should exist");
        let second = program
            .functions
            .get("second")
            .expect("second should exist");
        assert!(first.annotations.is_some());
        assert!(second.annotations.is_none());
    }

    #[test]
    fn test_complexity_annotation() {
        let source = r#"
@complexity 75
fn heavy() {
    return 0
}
"#;
        let program = Parser::parse(source).unwrap();
        let func = program.functions.get("heavy").expect("heavy should exist");
        let ann = func
            .annotations
            .as_ref()
            .expect("annotations should be set");
        assert_eq!(ann.complexity, Some(75));
    }
    #[test]
    fn test_parse_inclusive_range_desugars() {
        // `1..=5` desugars to `1..(5+1)`
        let program = Parser::parse("let r = 1..=5").unwrap();
        let main = program.functions.get("main").unwrap();
        let stmt = &main.body[0];
        match stmt {
            Statement::VarDecl { value, .. } => match value {
                Expression::Range { start, end, .. } => {
                    assert!(matches!(
                        start.as_ref(),
                        Expression::IntLiteral { value: 1, .. }
                    ));
                    match end.as_ref() {
                        Expression::BinaryOp {
                            operator,
                            left,
                            right,
                            ..
                        } => {
                            assert_eq!(operator, "+");
                            assert!(matches!(
                                left.as_ref(),
                                Expression::IntLiteral { value: 5, .. }
                            ));
                            assert!(matches!(
                                right.as_ref(),
                                Expression::IntLiteral { value: 1, .. }
                            ));
                        }
                        other => panic!("expected BinaryOp end, got {other:?}"),
                    }
                }
                other => panic!("expected Range, got {other:?}"),
            },
            other => panic!("expected VarDecl, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_inclusive_range_with_expr_end() {
        // `0..=n` desugars to `0..(n+1)` — the +1 binds to the end expr
        let program = Parser::parse("let r = 0..=n").unwrap();
        let main = program.functions.get("main").unwrap();
        let stmt = &main.body[0];
        match stmt {
            Statement::VarDecl { value, .. } => match value {
                Expression::Range { end, .. } => match end.as_ref() {
                    Expression::BinaryOp {
                        operator, right, ..
                    } => {
                        assert_eq!(operator, "+");
                        assert!(matches!(
                            right.as_ref(),
                            Expression::IntLiteral { value: 1, .. }
                        ));
                    }
                    other => panic!("expected BinaryOp end, got {other:?}"),
                },
                other => panic!("expected Range, got {other:?}"),
            },
            other => panic!("expected VarDecl, got {other:?}"),
        }
    }

    #[test]
    fn test_parse_exclusive_range_unchanged() {
        // `1..5` still parses to a plain Range (no desugar)
        let program = Parser::parse("let r = 1..5").unwrap();
        let main = program.functions.get("main").unwrap();
        let stmt = &main.body[0];
        match stmt {
            Statement::VarDecl { value, .. } => match value {
                Expression::Range { start, end, .. } => {
                    assert!(matches!(
                        start.as_ref(),
                        Expression::IntLiteral { value: 1, .. }
                    ));
                    assert!(matches!(
                        end.as_ref(),
                        Expression::IntLiteral { value: 5, .. }
                    ));
                }
                other => panic!("expected Range, got {other:?}"),
            },
            other => panic!("expected VarDecl, got {other:?}"),
        }
    }

    #[test]
    fn test_keyword_field_access_after_dot() {
        // CRUSH-367: a keyword after `.` is an unambiguous field/capability
        // name — `regex.match(...)` must parse even though `match` is the
        // match-expression keyword.
        let program = Parser::parse("let xs = regex.match(\"^[a-z]+\", \"ab cd\")").unwrap();
        let main = program.functions.get("main").unwrap();
        match &main.body[0] {
            Statement::VarDecl { value, .. } => match value {
                Expression::CapabilityCall { name, .. } => {
                    assert_eq!(name, "regex.match");
                }
                other => panic!("expected CapabilityCall, got {other:?}"),
            },
            other => panic!("expected VarDecl, got {other:?}"),
        }
    }

    #[test]
    fn test_keyword_field_access_other_keywords() {
        // The same door opens for every keyword-shaped field name.
        for word in ["if", "for", "in", "fn", "not", "use"] {
            let src = format!("let v = obj.{word}(1)");
            let program =
                Parser::parse(&src).unwrap_or_else(|e| panic!("{src} should parse, got {e:?}"));
            let main = program.functions.get("main").unwrap();
            match &main.body[0] {
                Statement::VarDecl { value, .. } => match value {
                    Expression::CapabilityCall { name, .. } => {
                        assert_eq!(name, &format!("obj.{word}"), "for source `{src}`");
                    }
                    other => panic!("expected CapabilityCall for `{src}`, got {other:?}"),
                },
                other => panic!("expected VarDecl for `{src}`, got {other:?}"),
            }
        }
    }

    #[test]
    fn test_keyword_still_keyword_outside_field_access() {
        // The fix only opens the door *after* a dot: bare `match` and `if`
        // keep their keyword meanings.
        assert!(Parser::parse("let x = match 1 { 1 => 2, _ => 3 }").is_ok());
        assert!(Parser::parse("if true { let x = 1 }").is_ok());
        // And a dot with no field name at all is still an error.
        assert!(Parser::parse("let v = obj.").is_err());
        // Literal keywords are values, not field names — still rejected.
        assert!(Parser::parse("let v = obj.true").is_err());
        assert!(Parser::parse("let v = obj.null").is_err());
        // Operator punctuation shares the And/Or/Not tokens with the word
        // forms; it must never become a field name.
        assert!(Parser::parse("let v = obj.!(1)").is_err());
        assert!(Parser::parse("let v = obj.&&").is_err());
        assert!(Parser::parse("let v = obj.||").is_err());
    }

    /// S-expression shape of an expression, for precedence assertions.
    fn shape(expr: &Expression) -> String {
        match expr {
            Expression::IntLiteral { value, .. } => value.to_string(),
            Expression::Var { name, .. } => name.clone(),
            Expression::UnaryOp {
                operator, operand, ..
            } => format!("({} {})", operator, shape(operand)),
            Expression::BinaryOp {
                operator,
                left,
                right,
                ..
            } => format!("({} {} {})", operator, shape(left), shape(right)),
            Expression::Call { function, args, .. } => format!(
                "{}({})",
                function,
                args.iter().map(shape).collect::<Vec<_>>().join(", ")
            ),
            Expression::Lambda { .. } => "lambda".to_string(),
            other => format!("{other:?}"),
        }
    }

    /// The first argument of the first `print(...)` statement in `main`.
    fn print_arg(source: &str) -> Expression {
        let program = Parser::parse(source).unwrap();
        let main = &program.functions["main"];
        main.body
            .iter()
            .find_map(|stmt| match stmt {
                Statement::ExprStmt { expr, .. } => match expr {
                    Expression::Call { function, args, .. } if function == "print" => {
                        Some(args.first().unwrap().clone())
                    }
                    _ => None,
                },
                _ => None,
            })
            .expect("a print(...) statement")
    }

    /// CRUSH-378: every bitwise operator parses to the BinaryOp/UnaryOp the
    /// compiler already lowers (#425) — the parser was the only gap.
    #[test]
    fn test_parse_bitwise_operators() {
        for (source, want) in [
            ("print(6 & 3)", "(& 6 3)"),
            ("print(6 | 3)", "(| 6 3)"),
            ("print(6 ^ 3)", "(^ 6 3)"),
            ("print(6 << 2)", "(<< 6 2)"),
            ("print(6 >> 1)", "(>> 6 1)"),
            ("print(~6)", "(~ 6)"),
        ] {
            assert_eq!(shape(&print_arg(source)), want, "{source}");
        }
    }

    /// CRUSH-378: Python precedence, matching the CAST path from #425 —
    /// shifts bind looser than `+ -` but tighter than `&`, `&` tighter
    /// than `^`, `^` tighter than `|`, `|` tighter than comparisons.
    #[test]
    fn test_parse_bitwise_precedence() {
        for (source, want) in [
            ("print(1 + 2 << 1)", "(<< (+ 1 2) 1)"),
            ("print(1 << 2 + 1)", "(<< 1 (+ 2 1))"),
            ("print(12 | 10 == 14)", "(== (| 12 10) 14)"),
            ("print(2 | 1 ^ 3)", "(| 2 (^ 1 3))"),
            ("print(12 & 10 ^ 3)", "(^ (& 12 10) 3)"),
            ("print(12 ^ 10 & 3)", "(^ 12 (& 10 3))"),
            ("print(~5 & 3)", "(& (~ 5) 3)"),
            ("print(-17 >> 2)", "(>> (- 17) 2)"),
            ("print(a & b && c)", "(&& (& a b) c)"),
            ("print(a | b || c)", "(|| (| a b) c)"),
            ("print(~a | ~b)", "(| (~ a) (~ b))"),
            ("print(1 << 2 << 3)", "(<< (<< 1 2) 3)"),
        ] {
            assert_eq!(shape(&print_arg(source)), want, "{source}");
        }
    }

    /// CRUSH-378: `|` in infix position must not swallow lambdas, and
    /// `<<` must not swallow `<`/`<=`.
    #[test]
    fn test_parse_bitwise_operators_do_not_break_lambdas_or_comparisons() {
        // A lambda body may itself contain `|`: `|x| x | 1`.
        let program = Parser::parse("let f = |x| x | 1").unwrap();
        let main = &program.functions["main"];
        let value = main.body.iter().find_map(|stmt| match stmt {
            Statement::VarDecl { value, .. } => Some(value.clone()),
            _ => None,
        });
        match value {
            Some(Expression::Lambda { body, .. }) => {
                let returned = match body.first() {
                    Some(Statement::Return { value, .. }) => value.clone(),
                    other => panic!("lambda body is not a return: {other:?}"),
                };
                assert_eq!(shape(&returned.expect("lambda returns a value")), "(| x 1)");
            }
            other => panic!("expected a lambda, got {other:?}"),
        }
        // `||` is still the no-parameter lambda, `|>` still the pipeline.
        assert!(Parser::parse("let f = || 1").is_ok());
        assert!(Parser::parse("let f = |x| x + 1\nprint(f(41))").is_ok());
        assert!(Parser::parse("print(1 < 2)").is_ok());
        assert!(Parser::parse("print(1 <= 2)").is_ok());
        assert!(Parser::parse("print(1 > 2)").is_ok());
        assert!(Parser::parse("print(1 >= 2)").is_ok());
        assert!(Parser::parse("print(1 << 2)").is_ok());
        assert!(Parser::parse("print(1 >> 2)").is_ok());
    }

    #[test]
    fn test_deeply_nested_expressions_return_parse_error_instead_of_stack_overflow() {
        let handle = std::thread::Builder::new()
            .stack_size(64 * 1024 * 1024)
            .spawn(|| {
                // Near the limit (and well above JIT_STACK_SIZE = 1024): still parses cleanly.
                let near = 1200;
                let ok_source = format!("let x = {}1{}", "(".repeat(near), ")".repeat(near));
                assert!(
                    Parser::parse(&ok_source).is_ok(),
                    "nesting of {near} levels must parse cleanly"
                );

                // Past DEFAULT_MAX_PARSE_DEPTH: returns a clean parse error.
                let over = DEFAULT_MAX_PARSE_DEPTH + 16;
                let err_source = format!("let x = {}1{}", "(".repeat(over), ")".repeat(over));
                let errs =
                    Parser::parse(&err_source).expect_err("deeply nested expression must fail");
                assert!(
                    errs.iter()
                        .any(|e| format!("{e:?}").contains("maximum nesting depth")),
                    "expected depth error, got: {errs:?}"
                );

                // A run of unary operators nests the same way.
                let near_unary = format!("let x = {}true", "!".repeat(near));
                assert!(Parser::parse(&near_unary).is_ok());
                let over_unary = format!("let x = {}true", "!".repeat(over));
                let errs = Parser::parse(&over_unary).expect_err("deep unary nesting must fail");
                assert!(
                    errs.iter()
                        .any(|e| format!("{e:?}").contains("maximum nesting depth")),
                    "expected depth error, got: {errs:?}"
                );
            })
            .expect("spawn parser depth test thread");
        handle.join().expect("parser depth test thread panicked");
    }

    /// A flat chain builds a tree as deep as it is long. The limit is off on
    /// native, so this sets one.
    #[test]
    fn test_long_flat_chains_are_refused_past_the_limit() {
        fn parse(source: &str) -> Result<(), String> {
            let mut parser = Parser::new(Lexer::new(source).tokenize().expect("lexes"));
            parser.max_chain = 20;
            match parser.parse_program() {
                Ok(_) if parser.errors.is_empty() => Ok(()),
                _ => Err(format!("{:?}", parser.errors)),
            }
        }
        // Each source is `(before, link, after)`; the link is repeated.
        let chains = [
            ("let x = 1", " + 1", ""),
            ("let x = a", ".f(1)", ""),
            ("let x = a", "[0]", ""),
            ("let x = 1", " |> f", ""),
            ("if a { b() }", " else if a { b() }", " else { b() }"),
        ];
        for (before, link, after) in chains {
            let chain = |n| format!("{before}{}{after}", link.repeat(n));
            assert_eq!(parse(&chain(16)), Ok(()), "{link}");
            let err = parse(&chain(24)).expect_err(link);
            assert!(err.contains("too long (limit 20)"), "{link}: {err}");
        }
        // Each group is short; the tree is as deep as all of them.
        let groups = |n| format!("let x = {}1{}", "(".repeat(n), " + 1 + 1)".repeat(n));
        assert_eq!(parse(&groups(5)), Ok(()));
        assert!(parse(&groups(8)).is_err());
        // Long but not deep: siblings don't add up.
        let flat =
            format!("let x = [{}]\n", "1 + 1, ".repeat(50)) + &"if a { b(1 + 1) }\n".repeat(50);
        assert_eq!(parse(&flat), Ok(()));
    }
}
