use std::collections::HashMap;
use std::io::{self, BufRead, IsTerminal, Write};

use crush_cast::{Expression, Function, Program, Statement};
use crush_frontend::compiler::Compiler;
use crush_frontend::optimizer::Optimizer;
use crush_frontend::parser::{ParseError, Parser};
use crush_frontend::semantics::SemanticAnalyzer;
use crush_vm::Quotas;

use crate::cli::MessageFormat;
use crate::compile;
use crate::theme::{JsonDiagnostic, JsonDiagnosticExt};

/// Opt-in host capability grants for a REPL session. Every grant defaults to
/// `false` (never ambient) — matching `crush-run`.
#[derive(Debug, Clone)]
pub struct ReplGrants {
    pub fs: bool,
    pub fs_root: std::path::PathBuf,
    pub env: bool,
    pub time: bool,
    pub net: bool,
    pub net_max_response_bytes: usize,
    pub tcp: bool,
    pub tcp_listen: bool,
    pub crypto: bool,
    pub process: bool,
    pub term: bool,
    pub polyglot: bool,
}

impl Default for ReplGrants {
    fn default() -> Self {
        Self {
            fs: false,
            fs_root: std::path::PathBuf::from("."),
            env: false,
            time: false,
            net: false,
            net_max_response_bytes: 1_048_576,
            tcp: false,
            tcp_listen: false,
            crypto: false,
            process: false,
            term: false,
            polyglot: false,
        }
    }
}

pub struct ReplConfig {
    pub quotas: Quotas,
    /// Register the standard library capabilities. Defaults to on when the
    /// `stdlib` feature is compiled in; [`run`] refuses `true` in a build
    /// without it rather than silently ignoring it.
    pub stdlib: bool,
    /// Diagnostic output mode for per-line errors inside the REPL loop.
    /// `Text` (default) prints themed output to stderr via `theme::render_*`.
    /// `Json` emits one NDJSON record per error via `JsonDiagnostic::*`
    /// so editors / LSP bridges can ingest the stream uniformly with the
    /// other Crush binaries.
    pub message_format: MessageFormat,
    /// Import search path after the working directory (`-L`, then
    /// `CRUSH_PATH`): an `import a.b` line loads `a/b.crush` from the first of
    /// them that has it (CRUSH-110).
    pub import_paths: Vec<std::path::PathBuf>,
    /// Named capsule packages (from `capsule.toml` + `capsule.lock` or
    /// `--capsule` / `.capsule`), consulted before `import_paths`.
    pub packages: Vec<crush_frontend::import_system::ImportPackage>,
    /// The `packages` entry for the active capsule itself (if any), used for
    /// same-package visibility checks.
    pub home_package: Option<String>,
    /// Opt-in host capability grants (`--fs`, `--net`, `--time`, `--tcp`, etc.).
    pub grants: ReplGrants,
    /// An index to serve the read-only `codebase.*` capabilities from
    /// (`crush-repl --codebase`). `None` = not granted.
    pub codebase: Option<std::sync::Arc<crush_index::CrushIndex>>,
}

/// The host capabilities a REPL line runs with: stdlib when enabled, plus any
/// explicitly opted-in grants (`--fs`, `--time`, `--net`, `--tcp`, etc.) and
/// `--codebase`. `None` = bare VM.
fn repl_host_caps(config: &ReplConfig) -> Option<crush_vm::HostCaps> {
    let mut builder = crate::HostCapsBuilder::new();
    let mut any = false;
    #[cfg(feature = "stdlib")]
    if config.stdlib {
        builder = builder.stdlib(true);
        any = true;
    }
    let g = &config.grants;
    if g.fs {
        builder = builder
            .fs(true)
            .fs_root(g.fs_root.to_string_lossy().into_owned());
        any = true;
    }
    if g.env {
        builder = builder.env(true);
        any = true;
    }
    if g.time {
        builder = builder.time(true);
        any = true;
    }
    if g.crypto {
        builder = builder.crypto(true);
        any = true;
    }
    if g.process {
        builder = builder.process(true);
        any = true;
    }
    if g.polyglot {
        builder = builder.polyglot(&["python", "javascript", "bash"]);
        any = true;
    }
    #[cfg(feature = "net")]
    if g.net {
        builder = builder
            .net(true)
            .net_max_response_bytes(g.net_max_response_bytes);
        any = true;
    }
    #[cfg(feature = "tcp")]
    if g.tcp {
        builder = builder.tcp(true);
        any = true;
    }
    #[cfg(feature = "tcp")]
    if g.tcp_listen {
        builder = builder.tcp_listen(true);
        any = true;
    }
    #[cfg(feature = "term")]
    if g.term {
        builder = builder.term(true);
        any = true;
    }
    if let Some(index) = &config.codebase {
        builder = builder.codebase((**index).clone());
        any = true;
    }
    any.then(|| builder.build())
}

impl Default for ReplConfig {
    fn default() -> Self {
        Self {
            quotas: Quotas {
                max_steps: 100000,
                max_stack: 1024,
                max_output: 65536,
                max_call_depth: 64,
                ..Default::default()
            },
            // On whenever the build has it (CRUSH-113).
            stdlib: cfg!(feature = "stdlib"),
            message_format: MessageFormat::Text,
            import_paths: Vec::new(),
            packages: Vec::new(),
            home_package: None,
            grants: ReplGrants::default(),
            codebase: None,
        }
    }
}

#[derive(Clone)]
pub struct ReplState {
    pub functions: HashMap<String, Function>,
    pub main_statements: Vec<Statement>,
    /// The `import` lines entered so far: each later line is resolved with
    /// them in scope, so `import facet` then `facet.facet_help(s)` works.
    pub imports: Vec<Statement>,
    /// Declared structs (name -> field names) from prior REPL lines and
    /// imported modules, passed to `Parser::parse_with_structs` so struct
    /// literals like `Point { x: 1, y: 2 }` parse on subsequent lines.
    pub structs: HashMap<String, Vec<String>>,
}

impl Default for ReplState {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplState {
    pub fn new() -> Self {
        Self {
            functions: HashMap::new(),
            main_statements: Vec::new(),
            imports: Vec::new(),
            structs: HashMap::new(),
        }
    }

    fn merge_snippet(&mut self, snippet: Program) -> bool {
        let mut had_main_statements = false;
        for (name, func) in snippet.functions {
            if name == "main" {
                if !func.body.is_empty() {
                    had_main_statements = true;
                    merge_main_statements(self, func.body);
                }
            } else {
                self.functions.insert(name, func);
            }
        }
        had_main_statements
    }

    fn to_program(&self) -> Program {
        let mut functions = self.functions.clone();
        functions.insert(
            "main".to_string(),
            Function {
                params: Vec::new(),
                body: self.main_statements.clone(),
                meta: HashMap::new(),
                ..Default::default()
            },
        );
        Program {
            cast_version: crush_cast::CAST_VERSION.to_string(),
            entry: "main".to_string(),
            lang: Some("crush".to_string()),
            functions,
            ai_meta: None,
            ..Default::default()
        }
    }

    /// Returns (Program, bool) where bool is true if the last expression was
    /// converted to a Return (meaning the result value is meaningful).
    pub fn to_exec_program(&self) -> (Program, bool) {
        let mut program = self.to_program();
        let mut converted = false;
        if let Some(main) = program.functions.get_mut("main")
            && let Some(Statement::ExprStmt { expr, meta }) = main.body.last().cloned()
        {
            let returns_value = match &expr {
                Expression::CapabilityCall { name, .. } => crush_vm::capabilities()
                    .get(name.as_str())
                    .map(|spec| spec.returns)
                    .unwrap_or(true),
                _ => true,
            };
            if returns_value {
                main.body.pop();
                main.body.push(Statement::Return {
                    value: Some(expr),
                    meta,
                });
                converted = true;
            }
        }
        (program, converted)
    }
}

fn merge_main_statements(state: &mut ReplState, mut statements: Vec<Statement>) {
    for stmt in statements.drain(..) {
        match &stmt {
            Statement::VarDecl { name, .. } => {
                state.main_statements.retain(
                    |existing| !matches!(existing, Statement::VarDecl { name: old, .. } if old == name),
                );
            }
            Statement::StructDef { name, fields, .. } => {
                state.structs.insert(
                    name.clone(),
                    fields.iter().map(|(f, _)| f.clone()).collect(),
                );
                state.main_statements.retain(
                    |existing| !matches!(existing, Statement::StructDef { name: old, .. } if old == name),
                );
            }
            Statement::TraitDef { name, .. } => {
                state.main_statements.retain(
                    |existing| !matches!(existing, Statement::TraitDef { name: old, .. } if old == name),
                );
            }
            Statement::ImplBlock {
                type_name,
                trait_name,
                ..
            } => {
                state.main_statements.retain(|existing| {
                    !matches!(
                        existing,
                        Statement::ImplBlock {
                            type_name: old_ty,
                            trait_name: old_tr,
                            ..
                        } if old_ty == type_name && old_tr == trait_name
                    )
                });
            }
            _ => {}
        }
        state.main_statements.push(stmt);
    }
}

fn is_input_complete(source: &str) -> bool {
    let mut paren_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;

    for ch in source.chars() {
        if in_string {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '"' {
                in_string = false;
            }
            continue;
        }

        match ch {
            '"' => in_string = true,
            '(' => paren_depth += 1,
            ')' => paren_depth = paren_depth.saturating_sub(1),
            '{' => brace_depth += 1,
            '}' => brace_depth = brace_depth.saturating_sub(1),
            '[' => bracket_depth += 1,
            ']' => bracket_depth = bracket_depth.saturating_sub(1),
            _ => {}
        }
    }

    if in_string || paren_depth > 0 || brace_depth > 0 || bracket_depth > 0 {
        return false;
    }

    let trimmed = source.trim_end();
    let trailing_ops = [
        "+", "-", "*", "/", "=", "&&", "||", "|>", "==", "!=", "<", ">", "<=", ">=",
    ];

    !trailing_ops.iter().any(|op| trimmed.ends_with(op))
}

/// Errors produced for `handle_meta_command`'s callers, exposed for
/// external hosts that embed the REPL (TUI panels, IDE LSP bridges,
/// custom dispatch layers).
///
/// Two variants, two distinct host responsibilities:
///
/// - [`MetaCommandError::Parse`] — emitted when the inner expression
///   inside a `.type` / `.ast` / `.casm` subcommand fails to parse.
///   Carries the inner `source` so the host can render multi-line
///   themed diagnostics with snippets ([`crate::theme::render_parse_errors`]
///   in text mode; one NDJSON record per `ParseError` via
///   [`crate::theme::JsonDiagnostic::parse_error`] in JSON mode).
///
/// - [`MetaCommandError::Other`] — absorbed everything else: semantic
///   inference failures from [`crate::repl`]'s `.type` / `.casm`
///   subcommands, structural `expected an expression` checks, unknown
///   `.foo`-style meta commands, and `std::io::Error`s from the
///   `.clear` flush. The wrapped [`anyhow::Error`] keeps the typed
///   source chain so hosts that want to walk `Error::source()` can
///   still do so; consumers that prefer a single code path flatten it
///   to a generic `E-IO` JSON envelope or themed [`anyhow!`] text.
///
/// # Example host-side dispatch
///
/// ```ignore
/// use crush_lang_sdk::repl::MetaCommandError;
///
/// match err {
///     MetaCommandError::Parse { source, errors } => {
///         for e in errors {
///             emit_ndjson_record(JsonDiagnostic::parse_error(e, None));
///             // emit themed diag in text mode via render_parse_errors(&[e], None, &source)
///         }
///     }
///     MetaCommandError::Other(e) => {
///         eprintln!("{}", e); // themed generic path
///     }
/// }
/// ```
#[derive(Debug)]
pub enum MetaCommandError {
    Parse {
        /// The inner expression source the parser failed on (e.g.
        /// the substring after `.type `). Carried so hosts can
        /// render source snippets with `theme::render_source_snippet`
        /// without re-deriving the input.
        source: String,
        /// Typed parser errors. One NDJSON record per error in JSON
        /// mode; an aggregate themed diagnostic in text mode.
        errors: Vec<ParseError>,
    },
    Other(anyhow::Error),
}

impl From<std::io::Error> for MetaCommandError {
    fn from(e: std::io::Error) -> Self {
        MetaCommandError::Other(anyhow::Error::from(e))
    }
}

/// Parse a REPL input line. Returns the typed `Vec<ParseError>` on
/// failure so the caller (the `run` loop) can route both `Text` and
/// `Json` modes against the same data: themed output via
/// `theme::render_parse_errors`, NDJSON records via `JsonDiagnostic::parse_error`
/// + `render_diagnostics_ndjson`.
#[cfg(test)]
fn parse_repl_source(source: &str) -> Result<Program, Vec<ParseError>> {
    Parser::parse(source)
}

fn parse_repl_source_with_structs(
    source: &str,
    known_structs: &HashMap<String, Vec<String>>,
) -> Result<Program, Vec<ParseError>> {
    Parser::parse_with_structs(source, known_structs)
}

#[cfg(test)]
fn parse_single_expr(source: &str) -> Result<Expression, MetaCommandError> {
    parse_single_expr_with_structs(source, &HashMap::new())
}

fn parse_single_expr_with_structs(
    source: &str,
    known_structs: &HashMap<String, Vec<String>>,
) -> Result<Expression, MetaCommandError> {
    // Parse errors propagate with the inner source attached so the
    // REPL loop's meta-arm can render them with correct snippet context.
    // Non-parse failures (`expected an expression` / `expected a single
    // expression` structural checks) become `MetaCommandError::Other`
    // — they don't carry parser coordinates, so they don't belong in
    // the `Parse` variant and JSON mode routes them to blanket `E-IO`.
    let program =
        parse_repl_source_with_structs(source, known_structs).map_err(|errors| {
            MetaCommandError::Parse {
                source: source.to_string(),
                errors,
            }
        })?;
    let main = program
        .functions
        .get("main")
        .ok_or_else(|| MetaCommandError::Other(anyhow::anyhow!("expected an expression")))?;
    if main.body.len() != 1 {
        return Err(MetaCommandError::Other(anyhow::anyhow!(
            "expected a single expression"
        )));
    }
    match &main.body[0] {
        Statement::ExprStmt { expr, .. } => Ok(expr.clone()),
        _ => Err(MetaCommandError::Other(anyhow::anyhow!(
            "expected an expression"
        ))),
    }
}

/// Resolve a snippet's imports, with every earlier `import` line in scope
/// (CRUSH-110), from the working directory and `config.import_paths`. The
/// snippet's own imports are remembered once they resolve.
fn resolve_snippet_imports(
    mut snippet: Program,
    state: &mut ReplState,
    config: &ReplConfig,
) -> anyhow::Result<Program> {
    let is_module_import = |s: &Statement| {
        matches!(
            s,
            Statement::Import {
                import: crush_cast::ImportStatement::CrushModule { .. },
                ..
            }
        )
    };
    let same_import = |a: &Statement, b: &Statement| match (a, b) {
        (
            Statement::Import {
                import:
                    crush_cast::ImportStatement::CrushModule {
                        module_path: pa,
                        alias: aa,
                        selective: sa,
                    },
                ..
            },
            Statement::Import {
                import:
                    crush_cast::ImportStatement::CrushModule {
                        module_path: pb,
                        alias: ab,
                        selective: sb,
                    },
                ..
            },
        ) => pa == pb && aa == ab && sa == sb,
        _ => false,
    };
    let mut new: Vec<Statement> = Vec::new();
    if let Some(m) = snippet.functions.get_mut("main") {
        // Deduplicate new module imports against already-remembered imports
        // (and within the same snippet) so re-entering `import m { f }` does
        // not trigger a duplicate-selective-import compile error.
        let mut filtered_body = Vec::with_capacity(m.body.len());
        for stmt in m.body.drain(..) {
            if is_module_import(&stmt) {
                let already_known = state.imports.iter().any(|s| same_import(s, &stmt))
                    || new.iter().any(|s| same_import(s, &stmt));
                if !already_known {
                    new.push(stmt.clone());
                    filtered_body.push(stmt);
                }
            } else {
                filtered_body.push(stmt);
            }
        }
        m.body = filtered_body;
    }
    if new.is_empty() && state.imports.is_empty() {
        return Ok(snippet);
    }
    let main = snippet.functions.entry("main".to_string()).or_default();
    let mut body = state.imports.clone();
    body.append(&mut main.body);
    main.body = body;
    let origin = std::env::current_dir()
        .unwrap_or_else(|_| ".".into())
        .join("<repl>");
    let opts = crush_frontend::import_system::ImportOptions {
        search_paths: config.import_paths.clone(),
        packages: config.packages.clone(),
        home_package: config.home_package.clone(),
        ..Default::default()
    };
    crush_frontend::import_system::resolve_imports(&mut snippet, &origin, &opts)?;
    state.imports.extend(new);
    Ok(snippet)
}

fn compile_pipeline(program: Program) -> anyhow::Result<casm::Program> {
    let mut analyzer = SemanticAnalyzer::new();
    analyzer.check(&program)?;
    let mut program = program;
    Optimizer::optimize(&mut program);
    let mut compiler = Compiler::new();
    compiler.compile(program)
}

fn print_help() {
    println!(".help               Show this help");
    println!(".quit               Exit the REPL");
    println!(".reset              Clear session variables, functions, structs & imports");
    println!(".imports            Show active imports, capsule packages & search paths");
    println!(".lib <dir>          Add a directory to the import search path");
    println!(".capsule <dir>      Load a capsule.toml (and its dependencies) into scope");
    println!(".load <file>        Load and evaluate a .crush file into the session");
    println!(".type <expr>        Show inferred expression type");
    println!(".ast <expr>         Print parsed expression AST");
    println!(".casm <expr>        Print CASM instructions for expression");
    println!(".caps               Show active capabilities");
    println!(".clear              Clear the screen");
}

fn is_meta_command(input: &str) -> bool {
    input.starts_with('.')
}

fn handle_meta_command(
    input: &str,
    state: &mut ReplState,
    config: &mut ReplConfig,
) -> Result<bool, MetaCommandError> {
    let trimmed = input.trim();
    match trimmed {
        ".help" => {
            print_help();
            return Ok(false);
        }
        ".quit" | ".exit" => return Ok(true),
        ".reset" => {
            *state = ReplState::new();
            println!("reset: cleared session state");
            return Ok(false);
        }
        ".imports" => {
            if config.packages.is_empty() {
                println!("Capsules: (none)");
            } else {
                println!("Capsules:");
                for pkg in &config.packages {
                    println!("  {} -> {}", pkg.name, pkg.entry.display());
                }
            }
            if config.import_paths.is_empty() {
                println!("Search paths: (cwd only)");
            } else {
                println!("Search paths:");
                for p in &config.import_paths {
                    println!("  {}", p.display());
                }
            }
            if state.imports.is_empty() {
                println!("Active imports: (none)");
            } else {
                println!("Active imports:");
                for stmt in &state.imports {
                    if let Statement::Import {
                        import:
                            crush_cast::ImportStatement::CrushModule {
                                module_path,
                                alias,
                                selective,
                            },
                        ..
                    } = stmt
                    {
                        let mut line = format!("  import {module_path}");
                        if let Some(a) = alias {
                            line.push_str(&format!(" as {a}"));
                        }
                        if !selective.is_empty() {
                            line.push_str(&format!(" {{ {} }}", selective.join(", ")));
                        }
                        println!("{line}");
                    }
                }
            }
            return Ok(false);
        }
        ".caps" => {
            println!("Built-in: io.print, str.concat, str.len");
            #[cfg(feature = "stdlib")]
            if config.stdlib {
                println!(
                    "Stdlib (on unless --no-stdlib): str.*, math.*, conv.*, collections.*, json.*, path.*, regex.*, bytes.*, buffer.*, binary.*, result.*"
                );
            }
            let g = &config.grants;
            let mut active = Vec::new();
            if g.fs {
                active.push(format!("fs (root: {})", g.fs_root.display()));
            }
            if g.env {
                active.push("env".into());
            }
            if g.time {
                active.push("time (incl. async.sleep)".into());
            }
            if g.net {
                active.push("net (http)".into());
            }
            if g.tcp {
                active.push("tcp (client + net.resolve)".into());
            }
            if g.tcp_listen {
                active.push("tcp-listen (server)".into());
            }
            if g.crypto {
                active.push("crypto".into());
            }
            if g.process {
                active.push("process".into());
            }
            if g.term {
                active.push("term".into());
            }
            if g.polyglot {
                active.push("polyglot (@python/@javascript/@bash)".into());
            }
            if config.codebase.is_some() {
                active.push("codebase".into());
            }
            if active.is_empty() {
                println!("Granted host caps: (none — pass --fs/--time/--net/--tcp/--env/--crypto/--process/--term/--polyglot)");
            } else {
                println!("Granted host caps: {}", active.join(", "));
            }
            return Ok(false);
        }
        ".clear" => {
            print!("\x1B[2J\x1B[1;1H");
            io::stdout().flush()?;
            return Ok(false);
        }
        _ => {}
    }

    if let Some(dir_arg) = trimmed.strip_prefix(".lib ") {
        let dir = std::path::PathBuf::from(dir_arg.trim());
        if !dir.is_dir() {
            return Err(MetaCommandError::Other(anyhow::anyhow!(
                ".lib: not a directory: {}",
                dir.display()
            )));
        }
        if !config.import_paths.contains(&dir) {
            config.import_paths.push(dir.clone());
        }
        println!("added lib path: {}", dir.display());
        return Ok(false);
    }

    if let Some(dir_arg) = trimmed.strip_prefix(".capsule ") {
        let dir = std::path::PathBuf::from(dir_arg.trim());
        let Some(ctx) = crate::repl_capsule::discover_capsule(&dir) else {
            return Err(MetaCommandError::Other(anyhow::anyhow!(
                ".capsule: no capsule.toml found in {}",
                dir.display()
            )));
        };
        let mut added = Vec::new();
        if config.home_package.is_none() {
            config.home_package = ctx.home_package;
        }
        for p in ctx.search_paths {
            if !config.import_paths.contains(&p) {
                config.import_paths.push(p);
            }
        }
        for pkg in ctx.packages {
            if !config.packages.iter().any(|existing| existing.name == pkg.name) {
                added.push(pkg.name.clone());
                config.packages.push(pkg);
            }
        }
        for w in ctx.warnings {
            eprintln!("warning: {w}");
        }
        println!("loaded capsule packages: {}", added.join(", "));
        return Ok(false);
    }

    if let Some(file_arg) = trimmed.strip_prefix(".load ") {
        let path = std::path::PathBuf::from(file_arg.trim());
        let src = std::fs::read_to_string(&path).map_err(|e| {
            MetaCommandError::Other(anyhow::anyhow!(".load {}: {e}", path.display()))
        })?;
        evaluate_input(&src, state, config).map_err(MetaCommandError::Other)?;
        return Ok(false);
    }

    if let Some(expr_src) = trimmed.strip_prefix(".type ") {
        let source = expr_src.trim().to_string();
        let expr = parse_single_expr_with_structs(&source, &state.structs)?;
        let program = state.to_program();
        let mut analyzer = SemanticAnalyzer::new();
        let ty = analyzer
            .infer_expression_type(&program, &expr)
            .map_err(MetaCommandError::Other)?;
        println!("{}", ty);
        return Ok(false);
    }

    if let Some(expr_src) = trimmed.strip_prefix(".ast ") {
        let source = expr_src.trim().to_string();
        let expr = parse_single_expr_with_structs(&source, &state.structs)?;
        println!("{:#?}", expr);
        return Ok(false);
    }

    if let Some(expr_src) = trimmed.strip_prefix(".casm ") {
        let source = expr_src.trim().to_string();
        let expr = parse_single_expr_with_structs(&source, &state.structs)?;
        let mut preview = state.to_program();
        preview
            .functions
            .entry("main".to_string())
            .or_insert(Function {
                params: Vec::new(),
                body: Vec::new(),
                meta: HashMap::new(),
                ..Default::default()
            })
            .body
            .push(Statement::ExprStmt {
                expr,
                meta: HashMap::new(),
            });

        let casm = compile_pipeline(preview).map_err(MetaCommandError::Other)?;
        if let Some(main) = casm.functions.get("main") {
            for (i, instr) in main.body.iter().enumerate() {
                println!("{:04} {:<16} {}", i, instr.op, instr.args);
            }
        }
        return Ok(false);
    }

    Err(MetaCommandError::Other(anyhow::anyhow!(
        "unknown command: {}",
        input
    )))
}

pub struct ReplEvalResult {
    pub output: Option<String>,
    pub error: Option<String>,
    pub defined: Vec<String>,
}

/// Refuse `stdlib: true` in a build that cannot honour it (CRUSH-113): the
/// REPL used to ignore it, and every stdlib call then failed as an unknown
/// capability.
fn check_stdlib_available(config: &ReplConfig) -> anyhow::Result<()> {
    if config.stdlib && !cfg!(feature = "stdlib") {
        anyhow::bail!(
            "the REPL was asked for the standard library, but this build lacks the 'stdlib' feature"
        );
    }
    Ok(())
}

pub fn evaluate_silent(source: &str, state: &mut ReplState, config: &ReplConfig) -> ReplEvalResult {
    let mut eval_result = ReplEvalResult {
        output: None,
        error: None,
        defined: vec![],
    };
    if let Err(e) = check_stdlib_available(config) {
        eval_result.error = Some(e.to_string());
        return eval_result;
    }

    let snippet = match parse_repl_source_with_structs(source, &state.structs) {
        Ok(s) => s,
        Err(errors) => {
            let rendered = crate::theme::render_parse_errors(&errors, None, source);
            eval_result.error = Some(rendered);
            return eval_result;
        }
    };

    // Stage all mutations on a cloned state and commit only once compile and
    // execution succeed, so a failing line never poisons the REPL session.
    let mut next_state = state.clone();

    let snippet = match resolve_snippet_imports(snippet, &mut next_state, config) {
        Ok(s) => s,
        Err(e) => {
            eval_result.error = Some(e.to_string());
            return eval_result;
        }
    };

    // Functions merged from imported modules are not the line's own.
    let defined: Vec<String> = snippet
        .functions
        .iter()
        .filter(|(k, f)| *k != "main" && !f.meta.contains_key("source_file"))
        .map(|(k, _)| k.clone())
        .collect();
    eval_result.defined = defined;

    let had_main_statements = next_state.merge_snippet(snippet);
    let (compiled_program, show_result) = next_state.to_exec_program();

    let casm = match compile_pipeline(compiled_program) {
        Ok(c) => c,
        Err(e) => {
            eval_result.error = Some(e.to_string());
            return eval_result;
        }
    };

    let vm_program = match compile::casm_to_vm(&casm) {
        Ok(p) => p,
        Err(e) => {
            eval_result.error = Some(e.to_string());
            return eval_result;
        }
    };

    if had_main_statements {
        let caps = repl_host_caps(config);
        match crush_vm::run_with_caps(&vm_program, &config.quotas, caps.as_ref()) {
            Ok(result) => {
                *state = next_state;
                let mut out_str = String::new();
                if !result.output.is_empty() {
                    out_str.push_str(&result.output);
                }
                if show_result
                    && let Some(val) = result.return_value.as_ref().or_else(|| result.stack.last())
                {
                    let top = crush_vm::value_to_text(val);
                    out_str.push_str(&crate::theme::format_repl_result(&top));
                    out_str.push('\n');
                }
                if !result.halted {
                    out_str.push_str("[fell off end]\n");
                }
                if !out_str.is_empty() {
                    eval_result.output = Some(out_str);
                }
            }
            Err(e) => match config.message_format {
                MessageFormat::Text => {
                    eval_result.error = Some(crate::theme::render_runtime_error(&e));
                }
                MessageFormat::Json => {
                    let diag = JsonDiagnostic::runtime_error(&crate::RuntimeError::Vm(e));
                    eval_result.error = Some(diag.to_line());
                }
            },
        }
    } else {
        *state = next_state;
    }

    eval_result
}

fn evaluate_input(source: &str, state: &mut ReplState, config: &ReplConfig) -> anyhow::Result<()> {
    let snippet = parse_repl_source_with_structs(source, &state.structs).map_err(|errors| {
        // Re-flatten the typed parse-error vector into a `#[error]`-shaped
        // display so `evaluate_input`'s `anyhow::Result<()>` keeps its
        // shape. The REPL loop intercepts this case BEFORE calling
        // `evaluate_input` in JSON mode (see `run`) and renders NDJSON
        // records per `ParseError`. This path is only hit in `Text` mode
        // — theme-rendering is the historical behavior.
        let rendered = crate::theme::render_parse_errors(&errors, None, source);
        anyhow::anyhow!("{rendered}")
    })?;
    let mut next_state = state.clone();
    let snippet = resolve_snippet_imports(snippet, &mut next_state, config)?;
    // Functions merged from imported modules are not the line's own.
    let mut defined: Vec<String> = snippet
        .functions
        .iter()
        .filter(|(k, f)| *k != "main" && !f.meta.contains_key("source_file"))
        .map(|(k, _)| k.clone())
        .collect();
    let had_main_statements = next_state.merge_snippet(snippet);
    let (compiled_program, show_result) = next_state.to_exec_program();
    let casm = compile_pipeline(compiled_program)?;
    let vm_program = compile::casm_to_vm(&casm)?;

    if had_main_statements {
        let caps = repl_host_caps(config);
        match crush_vm::run_with_caps(&vm_program, &config.quotas, caps.as_ref()) {
            Ok(result) => {
                *state = next_state;
                if !result.output.is_empty() {
                    print!("{}", result.output);
                }
                if show_result
                    && let Some(val) = result.return_value.as_ref().or_else(|| result.stack.last())
                {
                    let top = crush_vm::value_to_text(val);
                    eprintln!("{}", crate::theme::format_repl_result(&top));
                }
                if !result.halted {
                    // Bracketed — kept verbatim so users who learned the
                    // original `[fell off end]` notice aren't surprised.
                    eprintln!("[fell off end]");
                }
            }
            Err(e) => {
                match config.message_format {
                    MessageFormat::Text => {
                        eprint!("{}", crate::theme::render_runtime_error(&e));
                    }
                    MessageFormat::Json => {
                        // Wrap into a synthetic `RuntimeError::Vm` so editors
                        // branch on the same `"E-RT05"` code family they see
                        // from `crush-run`.
                        let diag = JsonDiagnostic::runtime_error(&crate::RuntimeError::Vm(e));
                        eprintln!("{}", diag.to_line());
                    }
                }
                return Ok(());
            }
        }
    } else {
        *state = next_state;
    }

    if !defined.is_empty() {
        defined.sort_unstable();
        println!("defined: {}", defined.join(", "));
    }

    Ok(())
}

#[cfg(feature = "repl-helper")]
fn collect_completion_symbols(state: &ReplState, config: &ReplConfig) -> Vec<String> {
    let mut syms = Vec::new();
    for name in state.functions.keys() {
        if name == "main" || name.starts_with("__") {
            continue;
        }
        if let Some((prefix, rest)) = name.rsplit_once("::") {
            // The number that tells a second file under one module path apart
            // (`util::2::f`, CRUSH-801) is not something a user can type.
            let qual = prefix
                .rsplit("::")
                .find(|s| !s.starts_with(|c: char| c.is_ascii_digit()))
                .unwrap_or(prefix);
            syms.push(qual.to_string());
            syms.push(format!("{qual}.{rest}"));
        } else {
            syms.push(name.clone());
        }
    }
    for stmt in &state.main_statements {
        if let Statement::VarDecl { name, .. } = stmt
            && !name.starts_with("__")
        {
            syms.push(name.clone());
        }
    }
    for name in state.structs.keys() {
        syms.push(name.clone());
    }
    for pkg in &config.packages {
        syms.push(pkg.name.clone());
    }
    syms
}

#[cfg(feature = "repl-helper")]
fn repl_history_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| std::path::PathBuf::from(h).join(".cache"))
        })?;
    Some(base.join("crush").join("repl_history"))
}

enum ReadOutcome {
    Line(String),
    #[cfg(feature = "repl-helper")]
    Interrupted,
    Eof,
}

enum LineReader<'a> {
    Piped(io::StdinLock<'a>),
    #[cfg(feature = "repl-helper")]
    Interactive {
        editor: Box<rustyline::Editor<crate::repl_helper::CrushHelper>>,
        history_path: Option<std::path::PathBuf>,
    },
}

impl<'a> LineReader<'a> {
    fn next_line(
        &mut self,
        prompt: &str,
        #[cfg_attr(not(feature = "repl-helper"), allow(unused_variables))] state: &ReplState,
        #[cfg_attr(not(feature = "repl-helper"), allow(unused_variables))] config: &ReplConfig,
    ) -> anyhow::Result<ReadOutcome> {
        match self {
            LineReader::Piped(input) => {
                print!("{}", crate::theme::format_repl_prompt(prompt));
                io::stdout().flush()?;
                let mut line = String::new();
                let read = input.read_line(&mut line)?;
                if read == 0 {
                    Ok(ReadOutcome::Eof)
                } else {
                    Ok(ReadOutcome::Line(
                        line.trim_end_matches(['\r', '\n']).to_string(),
                    ))
                }
            }
            #[cfg(feature = "repl-helper")]
            LineReader::Interactive { editor, .. } => {
                if let Some(helper) = editor.helper_mut() {
                    helper.set_prompt(crate::theme::format_repl_prompt(prompt));
                    helper.set_symbols(collect_completion_symbols(state, config));
                }
                match editor.readline(prompt) {
                    Ok(line) => {
                        if !line.trim().is_empty() {
                            editor.add_history_entry(&line);
                        }
                        Ok(ReadOutcome::Line(line))
                    }
                    Err(rustyline::error::ReadlineError::Interrupted) => {
                        Ok(ReadOutcome::Interrupted)
                    }
                    Err(rustyline::error::ReadlineError::Eof) => Ok(ReadOutcome::Eof),
                    Err(e) => Err(e.into()),
                }
            }
        }
    }

    fn save_history(&mut self) {
        #[cfg(feature = "repl-helper")]
        if let LineReader::Interactive {
            editor,
            history_path: Some(path),
        } = self
        {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = editor.save_history(path);
        }
    }
}

pub fn run(mut config: ReplConfig) -> anyhow::Result<()> {
    check_stdlib_available(&config)?;
    // With --term a snippet can put the terminal in raw mode; restore it when
    // the session ends, errors, panics or is signalled, as `crush-run` does (#731).
    #[cfg(feature = "term")]
    let _term_guard = config
        .grants
        .term
        .then(crate::term::TermGuard::install);
    crate::theme::init_styling();
    let stdin = io::stdin();
    let mut state = ReplState::new();
    let mut pending = String::new();

    let banner = r#"
  ____  ____  _   _ ____  _   _ 
 / ___||  _ \| | | / ___|| | | |
| |    | |_) | | | \___ \| |_| |
| |___ |  _ <| |_| |___) |  _  |
 \____||_| \_\\___/|____/|_| |_|
"#;
    let interactive = io::stdin().is_terminal() && io::stdout().is_terminal();
    for line in banner.lines() {
        if !line.is_empty() {
            println!("\x1b[1;35m{}\x1b[0m", line);
            if interactive {
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
        }
    }

    let subtext = "crush-repl — incremental Crush polyglot language REPL";
    if interactive {
        for ch in subtext.chars() {
            print!("{}", ch);
            let _ = io::stdout().flush();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        println!();
    } else {
        println!("{}", subtext);
    }
    println!("Type \x1b[1;36m.help\x1b[0m for commands, \x1b[1;31m.quit\x1b[0m to exit.\n");

    let mut reader = {
        #[cfg(feature = "repl-helper")]
        {
            if interactive {
                match rustyline::Editor::new() {
                    Ok(mut editor) => {
                        editor.set_helper(Some(crate::repl_helper::CrushHelper::new()));
                        let history_path = repl_history_path();
                        if let Some(ref p) = history_path {
                            let _ = editor.load_history(p);
                        }
                        LineReader::Interactive {
                            editor: Box::new(editor),
                            history_path,
                        }
                    }
                    Err(_) => LineReader::Piped(stdin.lock()),
                }
            } else {
                LineReader::Piped(stdin.lock())
            }
        }
        #[cfg(not(feature = "repl-helper"))]
        {
            LineReader::Piped(stdin.lock())
        }
    };

    loop {
        let prompt = if pending.is_empty() {
            "crush> "
        } else {
            "...> "
        };
        let line = match reader.next_line(prompt, &state, &config)? {
            ReadOutcome::Line(l) => l,
            #[cfg(feature = "repl-helper")]
            ReadOutcome::Interrupted => {
                pending.clear();
                continue;
            }
            ReadOutcome::Eof => break,
        };
        let trimmed = line.trim();

        if pending.is_empty() && is_meta_command(trimmed) {
            match handle_meta_command(trimmed, &mut state, &mut config) {
                Ok(true) => break,
                Ok(false) => {}
                Err(err) => {
                    // Parse errors propagate as a typed `Vec<ParseError>`
                    // (with the inner source attached) so JSON mode can
                    // emit per-error NDJSON records — same shape as the
                    // eval path. Non-parse failures (semantic inference,
                    // structural checks, unknown commands) bucket into
                    // `Other` and stay on blanket `E-IO`.
                    match (&err, config.message_format) {
                        (MetaCommandError::Parse { source, errors }, MessageFormat::Text) => {
                            eprint!(
                                "{}",
                                crate::theme::render_parse_errors(errors, None, source)
                            );
                        }
                        (MetaCommandError::Parse { source: _, errors }, MessageFormat::Json) => {
                            let diags: Vec<JsonDiagnostic> = errors
                                .iter()
                                .map(|e| JsonDiagnostic::parse_error(e, None))
                                .collect();
                            eprint!("{}", crate::theme::render_diagnostics_ndjson(&diags));
                        }
                        (MetaCommandError::Other(e), MessageFormat::Text) => {
                            eprintln!("{}", e);
                        }
                        (MetaCommandError::Other(e), MessageFormat::Json) => {
                            let diag = JsonDiagnostic::generic_error(
                                &e.to_string(),
                                JsonDiagnostic::CODE_IO,
                            );
                            eprintln!("{}", diag.to_line());
                        }
                    }
                }
            }
            continue;
        }

        if !pending.is_empty() && trimmed.is_empty() {
            pending.clear();
            continue;
        }

        if !pending.is_empty() {
            pending.push('\n');
        }
        pending.push_str(&line);

        if !is_input_complete(&pending) {
            continue;
        }

        if pending.trim().is_empty() {
            pending.clear();
            continue;
        }

        let source = std::mem::take(&mut pending);

        // Pre-evaluate parse dispatch — `parse_repl_source` returns a
        // typed `Vec<ParseError>` so we can emit N NDJSON records (one
        // per error) in JSON mode, mirroring `crushc`'s parse-error
        // aggregation. Text mode continues to call `evaluate_input`
        // (which re-flattens the vec for themed rendering).
        if let Err(errors) = parse_repl_source_with_structs(&source, &state.structs) {
            match config.message_format {
                MessageFormat::Text => {
                    eprint!(
                        "{}",
                        crate::theme::render_parse_errors(&errors, None, &source)
                    );
                }
                MessageFormat::Json => {
                    let diags: Vec<JsonDiagnostic> = errors
                        .iter()
                        .map(|e| JsonDiagnostic::parse_error(e, None))
                        .collect();
                    eprint!("{}", crate::theme::render_diagnostics_ndjson(&diags));
                }
            }
            continue;
        }

        if let Err(err) = evaluate_input(&source, &mut state, &config) {
            // Only non-parse errors reach this arm — semantic / compile /
            // assembly / IO / VM-eval failures. The VM error case is routed
            // inside `evaluate_input` (above) so this arm sees a
            // `theme::render_*`'d string for the legacy themed path or a
            // synthetic-`RuntimeError` rewrap for JSON.
            match config.message_format {
                MessageFormat::Text => eprintln!("{}", err),
                MessageFormat::Json => {
                    // Parse, semantic and runtime errors keep their own codes
                    // and positions (the same records `crushc` / `crush-run`
                    // emit); anything else is the generic I/O code.
                    for diag in
                        crate::theme::diagnostics_for_error(&err, None, JsonDiagnostic::CODE_IO)
                    {
                        eprintln!("{}", diag.to_line());
                    }
                }
            }
        }
    }

    reader.save_history();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_input_complete_basic() {
        assert!(is_input_complete("1 + 2"));
        assert!(!is_input_complete("1 +"));
        assert!(!is_input_complete("fn main() {"));
    }

    #[test]
    fn test_is_input_complete_balanced() {
        assert!(!is_input_complete("if true {"));
        assert!(is_input_complete("if true { io.print(1) }"));
        assert!(!is_input_complete("let x = [1, 2"));
    }

    #[test]
    fn test_parse_repl_source_simple() {
        let source = "io.print(42)";
        let prog = parse_repl_source(source).expect("parse");
        assert!(prog.functions.contains_key("main"));
    }

    #[test]
    fn test_parse_repl_source_returns_typed_vec_on_error() {
        // The signature change (anyhow → Vec<ParseError>) preserves type
        // information so the REPL `run` loop can dispatch per-error in
        // JSON mode. Sanity-check the shape: an unterminated string
        // yields at least one `UnterminatedString` variant.
        let bad = "\"unterminated\n";
        let errs = parse_repl_source(bad).expect_err("expected parse error");
        assert!(
            errs.iter()
                .any(|e| matches!(e, ParseError::UnterminatedString { .. })),
            "expected at least one UnterminatedString error, got {errs:?}"
        );
    }

    #[test]
    fn test_merge_snippet_non_main_function() {
        let mut state = ReplState::new();
        let source = "fn helper() { io.print(1) }";
        let snippet = parse_repl_source(source).expect("parse");
        state.merge_snippet(snippet);
        assert!(state.functions.contains_key("helper"));
        assert!(!state.functions.contains_key("main"));
    }

    #[test]
    fn test_merge_snippet_main_body() {
        let mut state = ReplState::new();
        let source = "io.print(1)";
        let snippet = parse_repl_source(source).expect("parse");
        state.merge_snippet(snippet);
        assert_eq!(state.main_statements.len(), 1);
    }

    #[test]
    fn test_to_program_builds_complete_program() {
        let mut state = ReplState::new();
        let s1 = parse_repl_source("fn helper() { io.print(1) }").expect("parse");
        state.merge_snippet(s1);
        let s2 = parse_repl_source("io.print(2)").expect("parse");
        state.merge_snippet(s2);
        let program = state.to_program();
        assert!(program.functions.contains_key("main"));
        assert!(program.functions.contains_key("helper"));
    }

    #[test]
    fn test_to_exec_program_converts_last_expr() {
        let mut state = ReplState::new();
        let snippet = parse_repl_source("40 + 2").expect("parse");
        state.merge_snippet(snippet);
        let (program, converted) = state.to_exec_program();
        assert!(converted);
        let main = program.functions.get("main").expect("main");
        match main.body.last().expect("last stmt") {
            Statement::Return {
                value: Some(Expression::BinaryOp { .. }),
                ..
            } => {}
            _ => panic!("expected Return with BinaryOp"),
        }
    }

    #[test]
    fn test_to_exec_program_skips_non_returning_cap() {
        let mut state = ReplState::new();
        let snippet = parse_repl_source("io.print(42)").expect("parse");
        state.merge_snippet(snippet);
        let (_, converted) = state.to_exec_program();
        assert!(!converted, "io.print should not be converted to Return");
    }

    #[test]
    fn test_merge_redefinition_replaces_previous_vardecl() {
        let mut state = ReplState::new();
        let s1 = parse_repl_source("let x = 1").expect("parse");
        state.merge_snippet(s1);
        assert_eq!(state.main_statements.len(), 1);
        let s2 = parse_repl_source("let x = 2").expect("parse");
        state.merge_snippet(s2);
        assert_eq!(state.main_statements.len(), 1);
        match &state.main_statements[0] {
            Statement::VarDecl {
                value: Expression::IntLiteral { value: 2, .. },
                ..
            } => {}
            _ => panic!("expected x = 2"),
        }
    }

    #[test]
    fn test_evaluate_expression_incremental() {
        let mut state = ReplState::new();
        let config = ReplConfig::default();
        evaluate_input("let x = 40", &mut state, &config).expect("eval");
        assert_eq!(state.main_statements.len(), 1);
        evaluate_input("let y = 2", &mut state, &config).expect("eval");
        assert_eq!(state.main_statements.len(), 2);
        evaluate_input("io.print(x + y)", &mut state, &config).expect("eval");
        assert_eq!(state.main_statements.len(), 3);
    }

    #[test]
    fn test_parse_single_expr_basic() {
        let expr = parse_single_expr("42").expect("parse");
        assert!(matches!(expr, Expression::IntLiteral { value: 42, .. }));
    }

    #[test]
    fn test_parse_single_expr_propagates_typed_parse_errors() {
        // `parse_single_expr` now returns `Result<Expression,
        // MetaCommandError>` so the REPL loop can dispatch parse
        // failures to per-error NDJSON records in JSON mode. Unclosed
        // paren triggers a parse error — variant depends on the parser's
        // recovery policy (today: `Expected { expected: "RParen", ... }`)
        // — but the contract being locked here is the WRAPPING shape:
        // the inner source round-trips intact and the errors vector is
        // non-empty. The wire-format lockdown (specific `E-PP*` code,
        // line/col, message text) lives in
        // `crush_repl_test::crush_repl_emits_json_diagnostic_for_meta_command_parse_error`
        // so the parser-variant brittleness stays there.
        let bad = "(1 + 2";
        let err = parse_single_expr(bad).expect_err("expected error");
        match err {
            MetaCommandError::Parse { source, errors } => {
                assert_eq!(source, bad, "inner source must round-trip");
                assert!(
                    !errors.is_empty(),
                    "expected at least one parse error, got empty vec"
                );
                // Spot-check that every error is a `ParseError` (the
                // variant is opaque — the dispatch site reads it through
                // `JsonDiagnostic::parse_error(..)`, which is the wire-
                // level contract we test externally).
                assert!(
                    errors.iter().all(|e| matches!(
                        e,
                        ParseError::UnexpectedToken { .. }
                            | ParseError::Expected { .. }
                            | ParseError::UnexpectedEOF { .. }
                            | ParseError::InvalidNumber { .. }
                            | ParseError::UnterminatedString { .. }
                    )),
                    "all entries must be ParseError variants, got {errors:?}"
                );
            }
            MetaCommandError::Other(_) => {
                panic!("unclosed paren should be a typed parse error, not Other");
            }
        }
    }

    #[test]
    fn test_parse_single_expr_structural_failure_is_other_variant() {
        // Multi-statement input like `1\n2` parses cleanly but isn't a
        // single expression — the structural check should be
        // `MetaCommandError::Other` so JSON mode routes it to blanket
        // `E-IO` rather than emitting fake `E-PP*` records.
        let structural = "io.print(1)\nio.print(2)";
        let err = parse_single_expr(structural).expect_err("expected error");
        assert!(
            matches!(err, MetaCommandError::Other(_)),
            "multi-statement input should be MetaCommandError::Other, got {err:?}"
        );
    }

    #[test]
    fn test_repl_help_and_quit() {
        let mut state = ReplState::new();
        let mut config = ReplConfig::default();
        assert!(handle_meta_command(".quit", &mut state, &mut config).unwrap());
        assert!(!handle_meta_command(".help", &mut state, &mut config).unwrap());
    }

    #[test]
    fn test_failed_line_does_not_poison_repl_state() {
        let mut state = ReplState::new();
        let config = ReplConfig::default();

        let r1 = evaluate_silent("let x = 10", &mut state, &config);
        assert!(r1.error.is_none(), "setup failed: {:?}", r1.error);

        // Compile/semantic error must roll back cleanly.
        let r2 = evaluate_silent("undefined_var", &mut state, &config);
        assert!(r2.error.is_some(), "expected compile error");

        // Runtime error (division by zero) must also roll back cleanly.
        let r3 = evaluate_silent("1 / 0", &mut state, &config);
        assert!(r3.error.is_some(), "expected runtime error");

        // Subsequent valid line sees `x = 10` without being poisoned.
        let r4 = evaluate_silent("x + 5", &mut state, &config);
        assert!(r4.error.is_none(), "unexpected error: {:?}", r4.error);
        assert!(
            r4.output.as_deref().unwrap_or("").contains("15"),
            "expected 15, got {:?}",
            r4.output
        );
    }

    #[test]
    fn test_struct_and_impl_persist_across_repl_lines() {
        let mut state = ReplState::new();
        let config = ReplConfig::default();

        let r1 = evaluate_silent("struct Point { x, y }", &mut state, &config);
        assert!(r1.error.is_none(), "struct decl failed: {:?}", r1.error);

        let r2 = evaluate_silent(
            "impl Point { fn sum(self) { return self.x + self.y } }",
            &mut state,
            &config,
        );
        assert!(r2.error.is_none(), "impl failed: {:?}", r2.error);

        let r3 = evaluate_silent("let p = Point { x: 12, y: 30 }", &mut state, &config);
        assert!(r3.error.is_none(), "struct literal failed: {:?}", r3.error);

        let r4 = evaluate_silent("p.sum()", &mut state, &config);
        assert!(r4.error.is_none(), "method call failed: {:?}", r4.error);
        assert!(
            r4.output.as_deref().unwrap_or("").contains("42"),
            "expected 42, got {:?}",
            r4.output
        );
    }

    #[test]
    fn test_imported_module_struct_and_duplicate_selective_import() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("geom.crush"),
            "pub struct Boxed { v }\npub fn double(n) { return n * 2 }\n",
        )
        .expect("write geom.crush");

        let mut state = ReplState::new();
        let config = ReplConfig {
            import_paths: vec![dir.path().to_path_buf()],
            ..ReplConfig::default()
        };

        let r1 = evaluate_silent("import geom { double }", &mut state, &config);
        assert!(r1.error.is_none(), "first import failed: {:?}", r1.error);

        // Re-entering the same selective import must be idempotent.
        let r2 = evaluate_silent("import geom { double }", &mut state, &config);
        assert!(
            r2.error.is_none(),
            "duplicate import should not error: {:?}",
            r2.error
        );

        let r3 = evaluate_silent("let b = Boxed { v: double(21) }", &mut state, &config);
        assert!(
            r3.error.is_none(),
            "imported struct literal failed: {:?}",
            r3.error
        );

        let r4 = evaluate_silent("b.v", &mut state, &config);
        assert!(r4.error.is_none(), "field read failed: {:?}", r4.error);
        assert!(
            r4.output.as_deref().unwrap_or("").contains("42"),
            "expected 42, got {:?}",
            r4.output
        );
    }

    #[test]
    fn test_repl_runs_scope_with_spawn_via_scheduler() {
        let mut state = ReplState::new();
        let config = ReplConfig::default();

        let r1 = evaluate_silent("fn work(x) { yield\n return x * 2 }", &mut state, &config);
        assert!(r1.error.is_none(), "fn def failed: {:?}", r1.error);

        let r2 = evaluate_silent(
            "scope { spawn work(3)\n spawn work(4) }",
            &mut state,
            &config,
        );
        assert!(r2.error.is_none(), "scope failed: {:?}", r2.error);
        assert!(
            r2.output.as_deref().unwrap_or("").contains("[6, 8]"),
            "expected [6, 8], got {:?}",
            r2.output
        );
    }
}
