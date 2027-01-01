mod builtin_calls;
pub mod cast_enrich;
pub mod compiler;
mod cosm_kind;
pub mod cosm_lower;
pub mod diagnostics;
pub mod exhaustive_check;
pub mod import_system;
pub mod lang_imports;
pub mod language_walkers;
pub mod mutation_check;
pub mod optimizer;
pub mod parser;
pub mod render;
mod scoping;
pub mod semantics;
mod stdlib_names;
pub mod types;
pub mod visibility_check;
mod walker_intrinsics;
pub mod wip_check;

use anyhow::Result;

/// A semantic (type-check) error, with its source position when the checker
/// knows one. `Display` is the bare message — identical to the plain error it
/// replaces — so text consumers are unaffected; CLIs recover the class and the
/// position with `err.downcast_ref::<SemanticError>()` (CRUSH-315).
#[derive(Debug, Clone)]
pub struct SemanticError {
    /// 1-based source line and column of the offending construct, if known.
    pub pos: Option<(usize, usize)>,
    /// The error text, without any position prefix.
    pub message: String,
    /// The file the error is in, when it is not the file being compiled:
    /// code merged from an imported module (CRUSH-110) records its file, and
    /// errors in it name that file. `None` for the compiled file itself.
    pub file: Option<String>,
}

impl std::fmt::Display for SemanticError {
    /// The bare message; for an error inside an imported file, prefixed with
    /// `file:line:col: ` so text output points at the right file.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (&self.file, self.pos) {
            (Some(file), Some((line, col))) => write!(f, "{file}:{line}:{col}: {}", self.message),
            (Some(file), None) => write!(f, "{file}: {}", self.message),
            (None, _) => f.write_str(&self.message),
        }
    }
}

impl std::error::Error for SemanticError {}

/// Mark `err` as a semantic error (position-less if it has none yet). Errors
/// the checker already located pass through unchanged.
pub fn semantic_error(err: anyhow::Error) -> anyhow::Error {
    if err.downcast_ref::<SemanticError>().is_some() {
        return err;
    }
    anyhow::Error::new(SemanticError {
        pos: None,
        message: err.to_string(),
        file: None,
    })
}

/// Every syntax error of a source that failed to parse, kept structured so a
/// CLI can report each with its own position and code. `Display` is the text
/// `parse_source` has always produced (`Parse errors: a, b`) (CRUSH-315).
#[derive(Debug, Clone)]
pub struct ParseErrors(pub Vec<parser::ParseError>);

impl std::fmt::Display for ParseErrors {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Parse errors: ")?;
        for (i, e) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "{e}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ParseErrors {}

/// Parse Crush source code into an enriched CAST Program.
///
/// Runs the parser then the CAST enrichment pass which populates
/// `Program.exhaustive_sites` from match expressions found in function bodies.
/// Annotations from `@module`, `@invariant`, `@errors` etc. are already in
/// the CAST from the parser; enrichment adds derived fields that require
/// walking the full program tree.
///
/// For warnings (e.g. exhaustiveness), use [`check_source`] instead.
pub fn parse_source(source: &str) -> Result<crush_cast::Program> {
    let mut program = parser::Parser::parse(source).map_err(ParseErrors)?;
    cast_enrich::enrich_cast(&mut program);
    Ok(program)
}

/// Read, parse and enrich the Crush file at `path`, resolving its imports
/// (CRUSH-110): every `import a.b` is loaded from `a/b.crush` in the file's
/// directory or a directory of `opts`, and merged into the returned program
/// (see [`import_system`]). The entry point for compiling a file.
pub fn parse_file(
    path: &std::path::Path,
    opts: &import_system::ImportOptions,
) -> Result<crush_cast::Program> {
    let source = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("cannot read '{}': {e}", path.display()))?;
    parse_source_with_imports(&source, path, opts)
}

/// [`parse_source`] for source that has a location: imports are resolved
/// relative to `origin` (the file's path — only its directory is searched,
/// so it need not exist) and then `opts`. [`parse_source`] itself resolves
/// nothing, and a program that still has a module import when it is compiled
/// is refused with an error saying so.
pub fn parse_source_with_imports(
    source: &str,
    origin: &std::path::Path,
    opts: &import_system::ImportOptions,
) -> Result<crush_cast::Program> {
    Ok(parse_source_with_imports_reporting(source, origin, opts)?.0)
}

/// [`parse_file`], also returning the import graph's visibility findings
/// (`W-VIS01` warnings, `N-VIS01` notes; V1, #519). They never fail the
/// parse; the CLIs print them with the other compile warnings.
pub fn parse_file_reporting(
    path: &std::path::Path,
    opts: &import_system::ImportOptions,
) -> Result<(crush_cast::Program, Vec<diagnostics::CompilerDiagnostic>)> {
    let source = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("cannot read '{}': {e}", path.display()))?;
    parse_source_with_imports_reporting(&source, path, opts)
}

/// [`parse_source_with_imports`], also returning the visibility findings
/// (see [`parse_file_reporting`]).
pub fn parse_source_with_imports_reporting(
    source: &str,
    origin: &std::path::Path,
    opts: &import_system::ImportOptions,
) -> Result<(crush_cast::Program, Vec<diagnostics::CompilerDiagnostic>)> {
    let mut program = parser::Parser::parse(source).map_err(ParseErrors)?;
    let findings = import_system::resolve_imports_reporting(&mut program, origin, opts)?;
    cast_enrich::enrich_cast(&mut program);
    Ok((program, findings))
}

/// Parse Crush source, enrich the CAST, and run all compiler analysis passes.
///
/// Returns the enriched program alongside any diagnostics (warnings/errors).
/// Unlike `parse_source`, this does **not** short-circuit on analysis findings —
/// a `Vec` of `CompilerDiagnostic` is returned even when non-empty.
///
/// Parse failures (syntax errors) are still returned as `Err`.
pub fn check_source(
    source: &str,
) -> Result<(crush_cast::Program, Vec<diagnostics::CompilerDiagnostic>)> {
    let program = parse_source(source)?;
    let diags = check_program(&program);
    Ok((program, diags))
}

/// The annotation analysis passes (exhaustiveness, stale `@wip`, expired
/// `@temporary`, `@must-call-after`) over an already-parsed program. The one
/// list of passes: [`check_source`] (and so `crush-lint`) and the `crushc` /
/// `crush-run` warning output (CRUSH-369) all go through it.
pub fn check_program(program: &crush_cast::Program) -> Vec<diagnostics::CompilerDiagnostic> {
    let mut diags = exhaustive_check::check_exhaustiveness(program);
    diags.extend(wip_check::check_wip(program));
    diags.extend(wip_check::check_temporaries(program));
    diags.extend(mutation_check::check_mutation_ordering(program));
    diags.extend(visibility_check::check_pub_internal(program));
    diags
}

/// Compile an already-parsed CAST Program into CASM bytecode.
///
/// Runs semantic analysis, optimization, and code generation. Clones the
/// program so the caller keeps the original; callers that are done with
/// their `Program` should use [`compile_cast_owned`] to skip the deep clone.
pub fn compile_cast(program: &crush_cast::Program) -> Result<casm::Program> {
    compile_cast_owned(program.clone())
}

/// Compile an already-parsed CAST Program into CASM bytecode, consuming it.
///
/// Identical to [`compile_cast`] but takes the program by value, avoiding a
/// deep clone of the whole AST on the hot compile path.
pub fn compile_cast_owned(program: crush_cast::Program) -> Result<casm::Program> {
    Ok(compile_cast_with_cosm(program)?.0)
}

/// Compile a CAST Program and also return its COSM module (COSM K1.2,
/// CRUSH-zorro-41): the `KindDecl`s / `InterfaceDecl`s its `struct` /
/// `impl` / `trait` / `@kind(…)` declarations lower to, validated — merged
/// with any module the walker supplied in `Program::cosm` (CRUSH-277 S1;
/// a name both sides declare is an error). `None` for a program that
/// declares none of them.
///
/// The CASM program carries the same module as its kind table
/// (`casm::Program::cosm`, COSM K1.3, CRUSH-zorro-42); its functions include
/// the lifted methods (`Point::norm2`, …). The module returned is the CASM
/// program's, so it also carries the owner of each function outside the root
/// package (`fn_packages`, V3b #522), which only compiling can know (lambdas
/// and nested functions are named then); for such a program it is `Some` even
/// without declarations.
pub fn compile_cast_with_cosm(
    program: crush_cast::Program,
) -> Result<(casm::Program, Option<crush_cosm::CosmModule>)> {
    let (mut program, cosm) = lower_and_check(program)?;
    optimizer::Optimizer::optimize(&mut program);
    let mut comp = compiler::Compiler::new();
    let casm = comp.compile_lowered(program, cosm)?;
    let cosm = casm.cosm.clone();
    Ok((casm, cosm))
}

/// The front half every compile path shares: lower the program's `struct` /
/// `impl` / `trait` / `@kind(…)` declarations (merging a walker-supplied COSM
/// module), then semantic-check it with the constructors of constructed Kinds
/// declared, so `Acc(10)` of a `@kind(construct: ctor(…))` Kind checks
/// (#260: `crushc` used to check without them). Returns the lowered program
/// and its module, ready for `Compiler::compile_lowered`.
pub fn lower_and_check(
    mut program: crush_cast::Program,
) -> Result<(crush_cast::Program, Option<crush_cosm::CosmModule>)> {
    let walker_cosm = program.cosm.take();
    let derived_cosm = cosm_lower::lower(&mut program).map_err(semantic_error)?;
    let cosm =
        cosm_lower::merge_walker_module(walker_cosm, derived_cosm).map_err(semantic_error)?;
    let mut sema = semantics::SemanticAnalyzer::new();
    if let Some(module) = &cosm {
        sema.declare_constructors(module, &program);
    }
    sema.check(&program).map_err(semantic_error)?;
    Ok((program, cosm))
}

/// Parse Crush source and compile directly to CASM bytecode.
pub fn compile_crush_source(source: &str) -> Result<casm::Program> {
    let program = parse_source(source)?;
    compile_cast_owned(program)
}

/// Parse Crush source and lower its `struct` / `impl` / `trait` / `@kind(…)`
/// declarations to a validated COSM module, without generating code (COSM
/// K1.2, CRUSH-zorro-41). Unlike compiling, this accepts every strategy in
/// the catalogue — including ones the VMs can't run yet. `None` when the
/// source declares none of them.
pub fn lower_to_cosm(source: &str) -> Result<Option<crush_cosm::CosmModule>> {
    let mut program = parse_source(source)?;
    cosm_lower::lower(&mut program)
}

/// Parse Crush source and compile it, also returning its COSM module (see
/// [`compile_cast_with_cosm`]).
pub fn compile_crush_source_with_cosm(
    source: &str,
) -> Result<(casm::Program, Option<crush_cosm::CosmModule>)> {
    compile_cast_with_cosm(parse_source(source)?)
}

// ── Surgical symbol extraction ───────────────────────────────────────────────
//
// These functions solve the "1000-line file" problem: instead of reading an
// entire Crush source file to understand one function, callers extract just
// the symbol they need — with its annotations rendered inline.

/// Description of a top-level symbol in a Crush source file.
#[derive(Debug, Clone)]
pub struct SymbolInfo {
    /// Symbol name (function or struct name).
    pub name: String,
    /// Symbol kind.
    pub kind: SymbolKind,
    /// One-line purpose from `@module.exports` or from `@errors` annotation if present.
    pub annotation_summary: String,
}

/// Kind of a top-level Crush symbol.
#[derive(Debug, Clone, PartialEq)]
pub enum SymbolKind {
    Function,
    Struct,
}

/// List all top-level symbols in a Crush source file.
///
/// Returns `(name, kind, annotation_summary)` tuples sorted by name so an
/// agent can do a cheap "what's in this file?" scan without reading bodies.
pub fn list_symbols(source: &str) -> Result<Vec<SymbolInfo>> {
    let program = parse_source(source)?;
    let mut symbols: Vec<SymbolInfo> = Vec::new();

    for (name, func) in &program.functions {
        if name == "main" {
            continue;
        }
        let summary = func
            .annotations
            .as_ref()
            .map(|a| {
                if !a.errors.is_empty() {
                    format!("errors: {}", a.errors.join(", "))
                } else if !a.covers.is_empty() {
                    format!("covers: {}", a.covers.join(", "))
                } else {
                    String::new()
                }
            })
            .unwrap_or_default();
        symbols.push(SymbolInfo {
            name: name.clone(),
            kind: SymbolKind::Function,
            annotation_summary: summary,
        });
    }

    symbols.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(symbols)
}

/// Extract a single named symbol from Crush source and render it back as source.
///
/// Includes any `@errors`, `@reads`, `@writes`, `@covers` etc. annotations so
/// the caller gets the full contract alongside the implementation.
///
/// Returns `Err` if the source fails to parse or the symbol is not found.
pub fn extract_symbol(source: &str, name: &str) -> Result<String> {
    let program = parse_source(source)?;
    if let Some(func) = program.functions.get(name) {
        return Ok(render::render_function_standalone(name, func));
    }
    anyhow::bail!("symbol '{}' not found in source", name)
}

/// Extract the module-level manifest (`@module { ... }`) from Crush source.
///
/// Returns `None` if no `@module` annotation was declared.
pub fn extract_manifest(source: &str) -> Result<Option<String>> {
    let program = parse_source(source)?;
    Ok(program
        .manifest
        .as_ref()
        .map(render::render_module_manifest))
}
