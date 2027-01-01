//! Source-level imports for Crush (CRUSH-110).
//!
//! ```crush
//! import facet                              // facet.facet_parse(spec)
//! import facet { facet_parse, facet_help }  // facet_parse(spec)
//! import util.strings as s                  // util/strings.crush → s.title(x)
//! ```
//!
//! Imports are resolved **at compile time**: loading a module parses another
//! `.crush` file and merges its definitions into the importing [`Program`]
//! before semantic analysis, so imported names type-check and no runtime
//! capability is involved. [`resolve_imports`] is the only entry point; the
//! CLIs reach it through [`crate::parse_file`] /
//! [`crate::parse_source_with_imports`].
//!
//! # Rules
//!
//! - **Packages.** When the first segment of `import a.b` names one of
//!   [`ImportOptions::packages`] (crush-pkg's dependencies, and the package
//!   itself), the import resolves inside that package and nowhere else:
//!   `import facet` loads the package's entry file, `import facet.env` loads
//!   `env.crush` in the package's root directory. A package name wins over a
//!   same-named file on the search path: a declared dependency is the more
//!   explicit statement. A missing file inside a package is a compile error
//!   naming the package.
//! - **Search path.** Otherwise `import a.b` looks for `a/b.crush` in, in
//!   order: the importing file's directory, each
//!   [`ImportOptions::search_paths`] entry (`-L DIR`, then `CRUSH_PATH`). The
//!   first hit wins. There is no `a/b/mod.crush` form. Not found is a compile
//!   error that lists every directory searched.
//! - **Names.** A module's functions are merged under a module-qualified name,
//!   `<module path with :: for .>::<name>` (`facet::facet_parse`,
//!   `util::strings::title`) — the separator the lifted methods already use
//!   (`Point::norm2`), so every backend and the debugger take it. `::` cannot
//!   appear in a Crush identifier, so a mangled name never equals a
//!   user-written one; a clash with a lifted method of the same spelling (a
//!   `struct facet` with a method `facet_parse`) is a compile error, not an
//!   overwrite. (`.` is not an option: the compiler reads a dotted call name as
//!   a capability call on a receiver.) A second file imported under an
//!   already-used module path gets a numbered segment on its prefix
//!   (`util::2::title`, then `util::3::…`). A path segment is an identifier and
//!   can't be a number, so no import path spells that prefix. It must stay a
//!   name the CVM1 assembler reads whole: `#` and `;` start a comment there
//!   (CRUSH-801).
//! - **Binding.** `import a.b` binds the qualifier `b` (the last segment);
//!   `import a.b as x` binds `x`. `q.f(…)` then calls the module's `f`; a name
//!   the module doesn't define is a compile error. A selective list
//!   `import a.b { f, g }` binds the bare names `f` and `g` (and the qualifier
//!   only when `as x` is also given). A selective name that collides with a
//!   function of the importing file or with another selective import is a
//!   compile error naming both.
//! - **Inside a module**, a call names the module's own functions first
//!   (`__facet_list(…)` inside facet resolves to `facet::__facet_list`), then
//!   the module's own imports, then everything global (builtins,
//!   capabilities). A local variable or parameter of the same name shadows all
//!   of them.
//! - **Module contents** are definitions only: `fn`, `struct` / `impl` /
//!   `trait` (with `@kind`), and `import`s of other Crush modules. A module's
//!   `main` is ignored. Any other top-level statement — a `let`, a call, a
//!   `use @…` — is a compile error naming file and line: a module has no init
//!   code, so there is no hidden init order. `struct` / `impl` / `trait` names
//!   are **not** mangled: Kinds stay one global namespace, and the same Kind
//!   name declared twice is the usual duplicate-declaration error.
//! - **Graph.** Each file is loaded once per compile (keyed by its canonical
//!   path, so a diamond shares one copy, and so do two routes to one file
//!   through a symlink); a cycle is a compile error that shows the cycle; nesting deeper
//!   than [`ImportOptions::max_depth`] is a compile error.
//! - **Visibility** (stage 1, V1 #519; `docs/design/visibility-and-packages.md`
//!   §1). Every file belongs to one **package**: its canonical path is
//!   matched against the known roots and the longest root containing it
//!   wins (on a tie, the first listed): the entry file's directory and
//!   [`ImportOptions::home_package`]'s root (both the root package), each
//!   other [`ImportOptions::packages`] root, each search directory (`-L`,
//!   then `CRUSH_PATH`). The file decides, not the route, so a diamond, a
//!   file reached both relatively and through `-L`, or a file reached
//!   through a symlink from another package has one package: the one it
//!   really lives in. A file whose canonical path is under **no** root is
//!   matched by its **found path** instead (#552): the directory that
//!   resolved the import, made canonical (the search directory, the package
//!   root, or the importing file's own found directory), then the module's
//!   segments as written, so a symlink below that directory is not
//!   followed. A module reached through a link inside `-L lib` that points
//!   outside every root is therefore in the `lib` package (it used to fall
//!   into the root package, and its findings vanished). Only here can the
//!   route matter: if two packages each hold a link to a file under no
//!   root, the file is loaded once and takes the package of the **first**
//!   import that loads it (imports resolve in source order, depth first),
//!   and a use from the other package, its own link included, is
//!   cross-package. Under no root either way, or an entry with no real file
//!   (the REPL): the root package. Merged functions record it in `meta["package"]` (`root`,
//!   `pkg:<name>` or `dir:<directory>`). The parser records `pub` as
//!   `meta["pub"]` on `fn`, `struct` and `trait`. A **cross-package** use of
//!   a module function that is not `pub` (the call `q.f(…)`, the value
//!   `q.f`, or `import a { f }`, reported at the import) is the warning
//!   `W-VIS01`; the first such use per module also lists every name the
//!   module's `pub` keeps private. A module with no `pub` anywhere (no `pub
//!   fn`, `pub struct` or `pub trait`) is all-public, the legacy rule, and
//!   gets one `N-VIS01` note, at the first cross-package use of it. A
//!   same-package use never reports. Kinds are not checked yet (per-module
//!   kinds are #523). The findings never stop a compile; they come back from
//!   [`resolve_imports_reporting`].
//! - **Positions.** Errors raised while loading carry the file they are in
//!   ([`ImportError`]); every merged function records its file in
//!   `meta["source_file"]`, which the semantic checker attaches to its errors
//!   ([`crate::SemanticError::file`]).
//!
//! The non-Crush import forms are not handled here: `use @lang` and `use @cap`
//! keep their existing lowering, and `import @http/@git/@file` / `use @mcp` are
//! refused at compile time ([`unsupported_import`]).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Result;
use crush_cast::manifest::SourceLoc;
use crush_cast::{Function, ImportStatement, Program, Statement};

use crate::diagnostics::{CompilerDiagnostic, DiagnosticSeverity};
use serde_json::Value;

/// Statement-meta key the parser sets on a Crush import written inside `fn main` (as
/// opposed to the file's own top-level imports, which are merged into `main`'s body).
pub const IN_FN_MAIN: &str = "in_fn_main";

/// Default for [`ImportOptions::max_depth`].
pub const DEFAULT_MAX_IMPORT_DEPTH: usize = 64;

/// Where imports are looked up, and how deep they may nest.
#[derive(Debug, Clone)]
pub struct ImportOptions {
    /// Directories searched after the importing file's own directory, in
    /// order: `-L DIR` flags first, then `CRUSH_PATH` (see
    /// [`ImportOptions::with_crush_path`]).
    pub search_paths: Vec<PathBuf>,
    /// Named package roots, consulted before the search path (see the module
    /// docs). crush-pkg fills this with the package's dependencies.
    pub packages: Vec<ImportPackage>,
    /// The deepest import chain allowed (the root file imports at depth 1).
    pub max_depth: usize,
    /// The [`ImportOptions::packages`] entry that is the package being
    /// compiled, if any (crush-pkg sets its own name). Its root counts as part
    /// of the root package, so a package's `tests/*.crush` and its `src/`
    /// share one package for visibility (V1, #519).
    pub home_package: Option<String>,
    /// The stage-2 gate (V1.5, #539; `crushc --deny-legacy-visibility`):
    /// the visibility findings that block stage 3 become errors. A
    /// `W-VIS01` comes back with [`DiagnosticSeverity::Error`], and a
    /// legacy module another package uses gets one `E-VIS01` error, naming
    /// every name used, in place of its `N-VIS01` note. Off by default:
    /// the findings are then exactly V1's.
    pub deny_legacy_visibility: bool,
}

/// A package importable by name: `import <name>` loads `entry`,
/// `import <name>.a.b` loads `<root>/a/b.crush`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportPackage {
    /// The name `import` uses (one identifier: no `.`).
    pub name: String,
    /// The directory `import <name>.a.b` resolves in. crush-pkg uses the
    /// directory of the package's entry file (`src/` in the standard layout).
    pub root: PathBuf,
    /// The package's entry file (its `capsule.toml` `entry`).
    pub entry: PathBuf,
}

impl Default for ImportOptions {
    fn default() -> Self {
        Self {
            search_paths: Vec::new(),
            packages: Vec::new(),
            max_depth: DEFAULT_MAX_IMPORT_DEPTH,
            home_package: None,
            deny_legacy_visibility: false,
        }
    }
}

impl ImportOptions {
    /// Search `lib_paths` (the `-L` directories) and nothing else.
    pub fn new(lib_paths: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            search_paths: lib_paths.into_iter().collect(),
            ..Self::default()
        }
    }

    /// Search `lib_paths`, then every directory of the `CRUSH_PATH`
    /// environment variable (colon-separated; empty entries are skipped). What
    /// the CLIs use.
    pub fn with_crush_path(lib_paths: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut opts = Self::new(lib_paths);
        if let Some(var) = std::env::var_os("CRUSH_PATH") {
            opts.search_paths
                .extend(std::env::split_paths(&var).filter(|p| !p.as_os_str().is_empty()));
        }
        opts
    }
}

/// An import that could not be resolved — not found, a cycle, a parse error
/// or a forbidden statement in an imported module, an unknown name. Carries
/// the file the problem is in (the importing file for a bad `import`, the
/// imported file for an error inside it) and the 1-based position.
#[derive(Debug, Clone)]
pub struct ImportError {
    /// Path of the file the error is in, as found on the search path.
    pub file: String,
    /// 1-based line and column, when known.
    pub pos: Option<(usize, usize)>,
    /// The error text, without file or position.
    pub message: String,
}

impl std::fmt::Display for ImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.pos {
            Some((line, col)) => write!(f, "{}:{line}:{col}: {}", self.file, self.message),
            None => write!(f, "{}: {}", self.file, self.message),
        }
    }
}

impl std::error::Error for ImportError {}

/// Why an import form can't be compiled, if it can't: a Crush module import
/// that reached code generation unresolved, or an external / MCP import (no
/// host implements either). `None` for the forms that compile (`use @lang`,
/// `use @cap`, secure-env). Shared by the semantic checker and the compiler so
/// every compile path refuses with the same text.
pub fn unsupported_import(import: &ImportStatement) -> Option<String> {
    match import {
        ImportStatement::CrushModule { module_path, .. } => Some(format!(
            "`import {module_path}` was not resolved: Crush loads imported modules from \
             .crush files at compile time, and this compile has no file path to search from \
             (compile a file with `crushc FILE` / `crush-run run FILE`, or call \
             `crush_frontend::parse_file` / `parse_source_with_imports`; an `import` inside \
             a block or a function is not supported — imports go at the top level of a file)"
        )),
        ImportStatement::External {
            uri, resource_type, ..
        } => {
            let form = match resource_type {
                crush_cast::ExternalResourceType::Http => "@http",
                crush_cast::ExternalResourceType::Git => "@git",
                crush_cast::ExternalResourceType::File => "@file",
                _ => "@…",
            };
            Some(format!(
                "`import {form} \"{uri}\"` is not supported yet: no Crush host can load an \
                 external resource (it used to compile to an `external.load` call that failed \
                 at run time)"
            ))
        }
        ImportStatement::MCPImport { server_url, .. } => Some(format!(
            "`use @mcp \"{server_url}\"` is not supported yet: no Crush host implements MCP \
             client connections (it used to compile to an `mcp.connect` call that failed at \
             run time)"
        )),
        _ => None,
    }
}

/// Refuse a program that still holds an import no compile path can lower
/// ([`unsupported_import`]), at the import's position. Checks the top level of
/// every function body.
pub fn refuse_unsupported_imports(program: &Program) -> Result<()> {
    let mut names: Vec<&String> = program.functions.keys().collect();
    names.sort();
    for name in names {
        let func = &program.functions[name];
        for stmt in &func.body {
            if let Statement::Import { import, meta } = stmt
                && let Some(message) = unsupported_import(import)
            {
                return Err(anyhow::Error::new(crate::SemanticError {
                    pos: span(meta),
                    message,
                    file: source_file(func),
                }));
            }
        }
    }
    Ok(())
}

/// The file an imported function came from (`meta["source_file"]`).
pub(crate) fn source_file(func: &Function) -> Option<String> {
    func.meta
        .get("source_file")
        .and_then(Value::as_str)
        .map(str::to_string)
}

/// Resolve every `import a.b [as x] [{ f, … }]` at the top level of `program`
/// (the parse of the file at `origin`): load each module from disk, merge its
/// definitions under module-qualified names, and rewrite the program's calls
/// to them. The import statements are removed. See the module docs for the
/// rules. `origin` need not exist (the REPL passes a name in its working
/// directory); only its parent directory is searched.
pub fn resolve_imports(program: &mut Program, origin: &Path, opts: &ImportOptions) -> Result<()> {
    resolve_imports_reporting(program, origin, opts).map(drop)
}

/// [`resolve_imports`], also returning the visibility findings of the
/// compile (V1, #519; see the module docs, "Visibility"): a `W-VIS01`
/// warning per cross-package use of a name that is not `pub`, and an
/// `N-VIS01` note per legacy module (no `pub` anywhere) that another package
/// uses. Neither stops the compile. What the CLIs call, to print them.
pub fn resolve_imports_reporting(
    program: &mut Program,
    origin: &Path,
    opts: &ImportOptions,
) -> Result<Vec<CompilerDiagnostic>> {
    let origin_display = origin.display().to_string();
    // Imports anywhere but the top level of the file are not resolved. The file's own
    // top-level statements live in `main`'s body; the parser marks an import the user
    // wrote inside `fn main` ([`IN_FN_MAIN`]), so `main` is checked like any function.
    let mut names: Vec<&String> = program.functions.keys().collect();
    names.sort();
    for name in names {
        let func = &program.functions[name];
        if let Some(meta) = func.body.iter().find_map(|s| match s {
            Statement::Import {
                import: ImportStatement::CrushModule { .. },
                meta,
            } if name != "main" || meta.contains_key(IN_FN_MAIN) => Some(meta),
            _ => None,
        }) {
            return Err(import_error(
                &origin_display,
                span(meta),
                format!("`import` inside `fn {name}`: imports go at the top level of a file"),
            ));
        }
    }
    let root_builtins: BTreeSet<String> = program
        .functions
        .keys()
        .filter(|name| crate::walker_intrinsics::builtin(name).is_some())
        .cloned()
        .collect();
    let Some(main) = program.functions.get_mut("main") else {
        return Ok(Vec::new());
    };
    let mut imports = Vec::new();
    main.body.retain(|stmt| match stmt {
        Statement::Import {
            import: ImportStatement::CrushModule { .. },
            ..
        } => {
            imports.push(stmt.clone());
            false
        }
        _ => true,
    });
    if imports.is_empty() {
        return Ok(Vec::new());
    }

    let (roots, packages) = package_roots(origin, opts);
    let mut resolver = Resolver {
        opts,
        modules: Vec::new(),
        by_file: HashMap::new(),
        prefixes: HashSet::new(),
        stack: Vec::new(),
        functions: Vec::new(),
        defs: Vec::new(),
        kinds: HashMap::new(),
        roots,
        packages,
        uses: Vec::new(),
        root_builtins,
    };
    for stmt in &main.body {
        resolver.note_kind(stmt, &origin_display)?;
    }
    let root_dir = parent_dir(origin);
    // The entry's found directory, for the found paths of what it imports.
    let root_found_dir = canonical_dir(&root_dir);
    let root_package = resolver.package_of(
        &canonical_file(origin),
        &match origin.file_name() {
            Some(name) => root_found_dir.join(name),
            None => root_found_dir.clone(),
        },
    );
    let root_names: BTreeSet<String> = program.functions.keys().cloned().collect();
    let root_fn_lines: HashMap<String, Option<(usize, usize)>> = program
        .functions
        .iter()
        .map(|(n, f)| (n.clone(), span(&f.meta)))
        .collect();
    let scope = resolver.bind_imports(
        &root_dir,
        &root_found_dir,
        &origin_display,
        &imports,
        None,
        root_package,
        &|name| {
            root_names.contains(name).then(|| {
                let at = root_fn_lines.get(name).copied().flatten();
                format!(
                    "`fn {name}`{}",
                    at.map(|(l, _)| format!(" (line {l})")).unwrap_or_default()
                )
            })
        },
    )?;

    let mut names: Vec<String> = program.functions.keys().cloned().collect();
    names.sort();
    for name in names {
        let func = program.functions.get_mut(&name).expect("listed above");
        rewrite_function(
            func,
            &scope,
            &resolver.modules,
            &origin_display,
            &mut resolver.uses,
        )?;
    }
    let findings = resolver.visibility_findings();
    for (name, func) in resolver.functions {
        program.functions.insert(name, func);
    }
    if !resolver.defs.is_empty() {
        let main = program
            .functions
            .get_mut("main")
            .expect("main held the imports");
        let mut body = resolver.defs;
        body.append(&mut main.body);
        main.body = body;
    }
    Ok(findings)
}

/// One loaded module.
struct Module {
    /// Its import path as first written (`util.strings`).
    path: String,
    /// The prefix its functions are merged under (`util::strings`, or
    /// `util::strings::2` for a second file imported under the same path).
    prefix: String,
    /// The file it was loaded from.
    file: String,
    /// Its function names, unqualified (`main` excluded).
    functions: BTreeSet<String>,
    /// The package its file belongs to (index into `Resolver::packages`).
    package: usize,
    /// Its functions marked `pub`.
    pub_functions: BTreeSet<String>,
    /// Whether it marks anything `pub` (a `fn`, `struct` or `trait`). A
    /// module with no `pub` anywhere is all-public (the legacy rule).
    has_pub: bool,
}

impl Module {
    fn mangled(&self, name: &str) -> String {
        format!("{}::{name}", self.prefix)
    }
}

/// The names visible in one file.
#[derive(Default)]
struct Scope {
    /// The module this file is (`None` for the root file, whose own
    /// functions keep their names).
    own: Option<usize>,
    /// Selectively imported bare names → their mangled names.
    selective: HashMap<String, String>,
    /// Qualifiers (`facet`, `s`) → module index.
    qualifiers: HashMap<String, usize>,
    /// The package this file belongs to.
    package: usize,
    /// The builtins the entry file has a function named after.
    root_builtins: BTreeSet<String>,
}

impl Scope {
    /// Whether `name`, in a module's file and naming none of its functions, is
    /// a builtin that must be marked as one ([`BUILTIN_PROBE_META`]): the
    /// entry file's functions keep their names in the merged program.
    fn is_foreign_builtin(&self, name: &str) -> bool {
        self.own.is_some()
            && (matches!(name, "has_key" | "map_get") || self.root_builtins.contains(name))
    }

    /// What a bare call `name(…)` refers to, if it is a module function.
    fn bare(&self, name: &str, modules: &[Module]) -> Option<String> {
        if let Some(own) = self.own
            && modules[own].functions.contains(name)
        {
            return Some(modules[own].mangled(name));
        }
        self.selective.get(name).cloned()
    }
}

struct Resolver<'a> {
    opts: &'a ImportOptions,
    modules: Vec<Module>,
    /// Canonical file → module index, for files fully loaded.
    by_file: HashMap<PathBuf, usize>,
    prefixes: HashSet<String>,
    /// The chain being loaded: canonical file and display path.
    stack: Vec<(PathBuf, String)>,
    /// Merged module functions, mangled.
    functions: Vec<(String, Function)>,
    /// Merged module `struct` / `impl` / `trait` declarations.
    defs: Vec<Statement>,
    /// Every Kind name (`struct` / `trait`) declared so far, with the file and
    /// position of its first declaration: Kinds are one global namespace, so
    /// the same name from two different files is an error (#515).
    kinds: HashMap<String, (String, Option<(usize, usize)>)>,
    /// Package roots, canonical, each with its package index; the longest
    /// root containing a file decides its package ([`package_roots`]).
    roots: Vec<(PathBuf, usize)>,
    /// The packages: index 0 is the root package.
    packages: Vec<Package>,
    /// Every use of a module function from a *different* package, in the
    /// order met, for [`Resolver::visibility_findings`].
    uses: Vec<CrossUse>,
    /// See [`Scope::root_builtins`].
    root_builtins: BTreeSet<String>,
}

impl Resolver<'_> {
    /// The package of the file at `canonical`, which an import found at
    /// `found` (V1, #519; #552).
    ///
    /// Where the file really is decides, when that is inside a known root
    /// ([`Resolver::root_containing`] of `canonical`): the file decides, not
    /// the route, so every route to it gives the same package.
    ///
    /// A file that is really under **no** root takes the package of the path
    /// it was found through instead. The found path is the canonical
    /// directory that resolved the import (a search directory, a package
    /// root, or the importing file's own found directory), then the module's
    /// segments as written, with no symlink below that directory followed
    /// ([`Resolver::find`]). So a module reached through a symlink inside
    /// `-L lib` that points outside every root is in the `lib` package. It
    /// used to fall into the root package, which hid every finding about it.
    ///
    /// Under no root either way, it is in the root package.
    fn package_of(&self, canonical: &Path, found: &Path) -> usize {
        self.root_containing(canonical)
            .or_else(|| self.root_containing(found))
            .unwrap_or(ROOT_PACKAGE)
    }

    /// The package of the longest root that contains `path`; on a tie, the
    /// root listed first (the root package, then named packages, then search
    /// directories). `None` when no root contains it.
    fn root_containing(&self, path: &Path) -> Option<usize> {
        let mut best: Option<(usize, usize)> = None;
        for (dir, pkg) in &self.roots {
            if path.starts_with(dir) {
                let len = dir.components().count();
                if best.is_none_or(|(l, _)| len > l) {
                    best = Some((len, *pkg));
                }
            }
        }
        best.map(|(_, p)| p)
    }

    /// The visibility findings for the uses recorded during resolution. See
    /// the module docs, "Visibility".
    fn visibility_findings(&self) -> Vec<CompilerDiagnostic> {
        let mut out = Vec::new();
        let mut noted: HashSet<usize> = HashSet::new();
        let mut listed: HashSet<usize> = HashSet::new();
        for u in &self.uses {
            let m = &self.modules[u.module];
            let theirs = self.packages[m.package].describe();
            let ours = self.packages[u.from_package].describe();
            let location = SourceLoc {
                file: u.file.clone(),
                line: u.pos.map_or(0, |(l, _)| l as u32),
                col: u.pos.map_or(0, |(_, c)| c as u32),
            };
            if !m.has_pub {
                if self.opts.deny_legacy_visibility {
                    if noted.insert(u.module) {
                        out.push(self.legacy_gate_error(u, location));
                    }
                    continue;
                }
                if noted.insert(u.module) {
                    out.push(CompilerDiagnostic {
                        code: N_VIS01,
                        severity: DiagnosticSeverity::Note,
                        message: format!(
                            "{} has no `pub`, so all its functions are public (the legacy rule); \
                             {ours} uses it here ({})",
                            m.file,
                            u.via.describe(&u.name)
                        ),
                        location,
                        hint: Some(format!(
                            "mark the functions other packages may use with `pub`: once a module \
                             has a `pub`, its other names are private to {theirs}"
                        )),
                    });
                }
                continue;
            }
            if m.pub_functions.contains(&u.name) {
                continue;
            }
            let mut hint = format!(
                "add `pub` to `fn {}` in {} if other packages may use it (this warning becomes \
                 an error before 1.0, #524)",
                u.name, m.file
            );
            if listed.insert(u.module) {
                let hidden: Vec<&str> = m
                    .functions
                    .iter()
                    .filter(|n| !m.pub_functions.contains(*n))
                    .map(String::as_str)
                    .collect();
                let exported: Vec<&str> = m.pub_functions.iter().map(String::as_str).collect();
                hint.push_str(&format!(
                    "\n  {} has a `pub`, so the names it does not mark are private to {theirs}: \
                     {} (`pub`: {})",
                    m.file,
                    hidden.join(", "),
                    if exported.is_empty() {
                        "no functions".to_string()
                    } else {
                        exported.join(", ")
                    }
                ));
            }
            out.push(CompilerDiagnostic {
                code: W_VIS01,
                severity: if self.opts.deny_legacy_visibility {
                    DiagnosticSeverity::Error
                } else {
                    DiagnosticSeverity::Warning
                },
                message: format!(
                    "`{}` is not `pub` in {}, so it is private to {theirs}; this use ({}) is in \
                     {ours}",
                    u.name,
                    m.file,
                    u.via.describe(&u.name)
                ),
                location,
                hint: Some(hint),
            });
        }
        out
    }

    /// The stage-2 gate's `E-VIS01` for the legacy module `first` uses (V1.5,
    /// #539): one per module, at its first cross-package use, naming every
    /// name other packages use from it.
    fn legacy_gate_error(&self, first: &CrossUse, location: SourceLoc) -> CompilerDiagnostic {
        let m = &self.modules[first.module];
        let used: BTreeSet<&str> = self
            .uses
            .iter()
            .filter(|u| u.module == first.module)
            .map(|u| u.name.as_str())
            .collect();
        let users: BTreeSet<String> = self
            .uses
            .iter()
            .filter(|u| u.module == first.module)
            .map(|u| self.packages[u.from_package].describe())
            .collect();
        CompilerDiagnostic {
            code: E_VIS01,
            severity: DiagnosticSeverity::Error,
            message: format!(
                "{} has no `pub`, so it relies on the legacy rule (no `pub` anywhere: all \
                 public), and {} uses it: {} (first: {})",
                m.file,
                users.into_iter().collect::<Vec<_>>().join(", "),
                used.into_iter().collect::<Vec<_>>().join(", "),
                first.via.describe(&first.name)
            ),
            location,
            hint: Some(format!(
                "mark the names other packages use with `pub` in {}; before 1.0 a module with \
                 no `pub` stops being all-public (#524)",
                m.file
            )),
        }
    }

    /// Record the Kind a `struct` / `trait` declaration in `file` names. The
    /// same name declared in a *different* file is a compile error naming both:
    /// Kind names are one global namespace, and a silent replacement made the
    /// first file's code fail at run time (#515). A redeclaration inside one
    /// file is left to `cosm_lower`, as before.
    fn note_kind(&mut self, stmt: &Statement, file: &str) -> Result<()> {
        let (what, name) = match stmt {
            Statement::StructDef { name, .. } => ("struct", name),
            Statement::TraitDef { name, .. } => ("trait", name),
            _ => return Ok(()),
        };
        let at = statement_span(stmt);
        match self.kinds.get(name) {
            Some((first_file, _)) if first_file == file => Ok(()),
            Some((first_file, first_at)) => Err(import_error(
                file,
                at,
                format!(
                    "{what} `{name}` is also declared in {first_file}{}: struct and trait names \
                     are one global namespace across imports, so two files cannot both declare \
                     `{name}` (rename one; per-module Kinds are planned, #523)",
                    first_at
                        .map(|(l, c)| format!(":{l}:{c}"))
                        .unwrap_or_default()
                ),
            )),
            None => {
                self.kinds.insert(name.clone(), (file.to_string(), at));
                Ok(())
            }
        }
    }

    /// The file `import module_path` (written in `file`, in `dir`) names: in
    /// a package when the first segment is a package name, else on the
    /// search path. Returns the file to read and its found path, which
    /// decides its package ([`Resolver::package_of`]); `found_dir` is the
    /// found directory of the importing file.
    fn find(
        &self,
        dir: &Path,
        found_dir: &Path,
        file: &str,
        module_path: &str,
        at: Option<(usize, usize)>,
    ) -> Result<(PathBuf, PathBuf)> {
        let mut segs = module_path.split('.');
        let first = segs.next().unwrap_or_default();
        if let Some(pkg) = self.opts.packages.iter().find(|p| p.name == first) {
            let rest: Vec<&str> = segs.collect();
            let (found, route) = if rest.is_empty() {
                let entry_dir = canonical_dir(&parent_dir(&pkg.entry));
                let route = match pkg.entry.file_name() {
                    Some(name) => entry_dir.join(name),
                    None => entry_dir,
                };
                (pkg.entry.clone(), route)
            } else {
                let mut rel = PathBuf::new();
                rel.extend(&rest);
                rel.set_extension("crush");
                (pkg.root.join(&rel), canonical_dir(&pkg.root).join(&rel))
            };
            if found.is_file() {
                return Ok((found, route));
            }
            return Err(import_error(
                file,
                at,
                format!(
                    "`import {module_path}`: package `{first}` (at {}) has no {}",
                    display_dir(&pkg.root),
                    found.display()
                ),
            ));
        }
        let mut rel = PathBuf::new();
        for seg in module_path.split('.') {
            rel.push(seg);
        }
        rel.set_extension("crush");
        let mut searched = vec![dir.to_path_buf()];
        searched.extend(self.opts.search_paths.iter().cloned());
        if let Some((i, found)) = searched
            .iter()
            .map(|d| d.join(&rel))
            .enumerate()
            .find(|(_, p)| p.is_file())
        {
            // Beside the importer the route continues the importer's own;
            // on the search path it starts at that directory.
            let route = if i == 0 {
                found_dir.join(&rel)
            } else {
                canonical_dir(&searched[i]).join(&rel)
            };
            return Ok((found, route));
        }
        let dirs: Vec<String> = searched
            .iter()
            .map(|d| format!("  {}", display_dir(d)))
            .collect();
        let pkgs = if self.opts.packages.is_empty() {
            String::new()
        } else {
            let names: Vec<&str> = self.opts.packages.iter().map(|p| p.name.as_str()).collect();
            format!("\n(packages importable by name: {})", names.join(", "))
        };
        Err(import_error(
            file,
            at,
            format!(
                "`import {module_path}`: module not found — no {} in any of:\n{}{pkgs}",
                rel.display(),
                dirs.join("\n")
            ),
        ))
    }

    /// Resolve the `imports` of one file (in `dir`, shown as `file`) and build
    /// its scope. `found_dir` is the file's found directory
    /// ([`Resolver::package_of`]). `own` is the module the file is; `local`
    /// names a definition of the importing file that a selective name would
    /// collide with.
    #[allow(clippy::too_many_arguments)]
    fn bind_imports(
        &mut self,
        dir: &Path,
        found_dir: &Path,
        file: &str,
        imports: &[Statement],
        own: Option<usize>,
        package: usize,
        local: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Scope> {
        let mut scope = Scope {
            own,
            package,
            root_builtins: self.root_builtins.clone(),
            ..Scope::default()
        };
        // Where each binding came from, for collision messages.
        let mut selective_from: HashMap<String, (String, usize)> = HashMap::new();
        let mut qualifier_from: HashMap<String, (String, usize)> = HashMap::new();
        for stmt in imports {
            let Statement::Import {
                import:
                    ImportStatement::CrushModule {
                        module_path,
                        alias,
                        selective,
                    },
                meta,
            } = stmt
            else {
                continue;
            };
            let at = span(meta);
            let line = at.map_or(0, |(l, _)| l);
            let idx = self.load(dir, found_dir, file, module_path, at)?;
            let qualifier = match (alias, selective.is_empty()) {
                (Some(a), _) => Some(a.clone()),
                (None, true) => module_path.rsplit('.').next().map(str::to_string),
                (None, false) => None,
            };
            if let Some(q) = qualifier {
                if let Some((prev, prev_line)) = qualifier_from.get(&q)
                    && self.modules[scope.qualifiers[&q]].file != self.modules[idx].file
                {
                    return Err(import_error(
                        file,
                        at,
                        format!(
                            "`import {module_path}` binds `{q}`, which `import {prev}` (line \
                             {prev_line}) already binds; give one of them a different name with \
                             `as`"
                        ),
                    ));
                }
                qualifier_from.insert(q.clone(), (module_path.clone(), line));
                scope.qualifiers.insert(q, idx);
            }
            for name in selective {
                let module = &self.modules[idx];
                if !module.functions.contains(name) {
                    return Err(import_error(
                        file,
                        at,
                        format!(
                            "`import {module_path} {{ {name} }}`: {} defines no function \
                             `{name}`{}",
                            module.file,
                            available(&module.functions)
                        ),
                    ));
                }
                let mangled = module.mangled(name);
                if let Some(what) = local(name) {
                    return Err(import_error(
                        file,
                        at,
                        format!(
                            "`import {module_path} {{ {name} }}` collides with {what} of the \
                             same name in this file"
                        ),
                    ));
                }
                if let Some((prev, prev_line)) = selective_from.get(name)
                    && scope.selective.get(name) != Some(&mangled)
                {
                    return Err(import_error(
                        file,
                        at,
                        format!(
                            "`import {module_path} {{ {name} }}` collides with \
                             `import {prev} {{ {name} }}` (line {prev_line}): both bind `{name}`"
                        ),
                    ));
                }
                if module.package != package {
                    self.uses.push(CrossUse {
                        module: idx,
                        name: name.clone(),
                        file: file.to_string(),
                        pos: at,
                        via: Via::Selective(module_path.clone()),
                        from_package: package,
                    });
                }
                selective_from.insert(name.clone(), (module_path.clone(), line));
                scope.selective.insert(name.clone(), mangled);
            }
        }
        Ok(scope)
    }

    /// Find, load and merge the module `module_path` imported from `dir`
    /// (file `file`, at `at`); its index. A file already loaded is reused,
    /// keyed by its canonical path. Its package is decided when it is first
    /// loaded ([`Resolver::package_of`]). That depends on the route only for
    /// a file under no root: if two packages each hold a symlink to such a
    /// file, it takes the package of the first import that loads it (imports
    /// resolve in source order, depth first), and a later import by the
    /// other route gets the module as loaded, package included.
    fn load(
        &mut self,
        dir: &Path,
        found_dir: &Path,
        file: &str,
        module_path: &str,
        at: Option<(usize, usize)>,
    ) -> Result<usize> {
        let (found, route) = self.find(dir, found_dir, file, module_path, at)?;
        let canonical = std::fs::canonicalize(&found).unwrap_or_else(|_| found.clone());
        if let Some(&idx) = self.by_file.get(&canonical) {
            return Ok(idx);
        }
        let display = found.display().to_string();
        if let Some(pos) = self.stack.iter().position(|(c, _)| *c == canonical) {
            let mut chain: Vec<&str> = self.stack[pos..].iter().map(|(_, d)| d.as_str()).collect();
            chain.push(&display);
            return Err(import_error(
                file,
                at,
                format!(
                    "`import {module_path}`: import cycle: {}",
                    chain.join(" → ")
                ),
            ));
        }
        if self.stack.len() >= self.opts.max_depth {
            return Err(import_error(
                file,
                at,
                format!(
                    "`import {module_path}`: imports nest deeper than {} levels",
                    self.opts.max_depth
                ),
            ));
        }

        let source = std::fs::read_to_string(&found).map_err(|e| {
            import_error(
                file,
                at,
                format!("`import {module_path}`: cannot read {display}: {e}"),
            )
        })?;
        let (mut parsed, toplevel) =
            crate::parser::Parser::parse_module(&source).map_err(|errs| {
                let pos = errs.first().and_then(parse_error_pos);
                import_error(&display, pos, crate::ParseErrors(errs).to_string())
            })?;
        // A module's `main` is ignored, but an import in it is still refused like one in
        // any other function: dropping it unseen would hide the mistake.
        let mut fn_names: Vec<&String> = parsed.functions.keys().collect();
        fn_names.sort();
        for name in fn_names {
            if let Some(meta) = parsed.functions[name]
                .body
                .iter()
                .find_map(crush_module_import_meta)
            {
                return Err(import_error(
                    &display,
                    span(meta),
                    format!("`import` inside `fn {name}`: imports go at the top level of a file"),
                ));
            }
        }
        parsed.functions.remove("main");

        // `.` is not allowed in a function name: the compiler reads
        // `a.b(…)` as a call of capability `b` on `a`.
        let base = module_path.replace('.', "::");
        let mut prefix = base.clone();
        let mut n = 2;
        while self.prefixes.contains(&prefix) {
            prefix = format!("{base}::{n}");
            n += 1;
        }
        self.prefixes.insert(prefix.clone());
        let idx = self.modules.len();
        let package = self.package_of(&canonical, &route);
        let pub_functions: BTreeSet<String> = parsed
            .functions
            .iter()
            .filter(|(_, f)| is_pub(&f.meta))
            .map(|(n, _)| n.clone())
            .collect();
        let has_pub = !pub_functions.is_empty()
            || toplevel.iter().any(|stmt| match stmt {
                Statement::StructDef { meta, .. } | Statement::TraitDef { meta, .. } => {
                    is_pub(meta)
                }
                _ => false,
            });
        self.modules.push(Module {
            path: module_path.to_string(),
            prefix,
            file: display.clone(),
            functions: parsed.functions.keys().cloned().collect(),
            package,
            pub_functions,
            has_pub,
        });

        let mut imports = Vec::new();
        let mut defs = Vec::new();
        for stmt in toplevel {
            match &stmt {
                Statement::Import {
                    import: ImportStatement::CrushModule { .. },
                    ..
                } => imports.push(stmt),
                Statement::StructDef { .. }
                | Statement::ImplBlock { .. }
                | Statement::TraitDef { .. } => defs.push(stmt),
                other => {
                    let what = match other {
                        Statement::Import { .. } => "a `use @…` / `import @…` declaration",
                        Statement::VarDecl { .. } => "a top-level `let`",
                        _ => "a top-level statement",
                    };
                    return Err(import_error(
                        &display,
                        statement_span(other),
                        format!(
                            "{what} in imported module `{module_path}`: a module may only define \
                             functions, structs, impls and traits, and import other Crush \
                             modules — it has no init code (move the statement into a function)"
                        ),
                    ));
                }
            }
        }

        self.stack.push((canonical.clone(), display.clone()));
        let module_dir = parent_dir(&found);
        let own_names = self.modules[idx].functions.clone();
        let scope = self.bind_imports(
            &module_dir,
            &parent_dir(&route),
            &display,
            &imports,
            Some(idx),
            package,
            &|name| own_names.contains(name).then(|| format!("`fn {name}`")),
        )?;
        self.stack.pop();

        let mut names: Vec<String> = parsed.functions.keys().cloned().collect();
        names.sort();
        for name in names {
            let mut func = parsed.functions.remove(&name).expect("listed above");
            rewrite_function(&mut func, &scope, &self.modules, &display, &mut self.uses)?;
            func.meta
                .insert("source_file".to_string(), Value::String(display.clone()));
            func.meta
                .insert("module".to_string(), Value::String(module_path.to_string()));
            func.meta.insert(
                "package".to_string(),
                Value::String(self.packages[package].id.clone()),
            );
            self.functions
                .push((self.modules[idx].mangled(&name), func));
        }
        for mut def in defs {
            self.note_kind(&def, &display)?;
            rewrite_statement(&mut def, &scope, &self.modules, &display, &mut self.uses)?;
            // Where this declaration comes from (V3b, #522): its module's
            // import path, its merge prefix and its package (stamped like the
            // module's functions above, so a module with types and no
            // function is owned too). `cosm_lower` also checks it against the
            // package of the module's functions (`inherit_declaration_owners`),
            // so a type's Kind and methods can't end up in another package
            // than the module's functions; a `root` stamp is removed there. Neither key reaches compiled output: a struct
            // compiles to nothing, an impl / trait is lifted, and a Kind
            // records its module only with a non-root package.
            if let Statement::StructDef { meta, .. }
            | Statement::ImplBlock { meta, .. }
            | Statement::TraitDef { meta, .. } = &mut def
            {
                meta.insert("module".to_string(), Value::String(module_path.to_string()));
                meta.insert(
                    crate::cosm_lower::MODULE_PREFIX_META.to_string(),
                    Value::String(self.modules[idx].prefix.clone()),
                );
                meta.insert(
                    "package".to_string(),
                    Value::String(self.packages[package].id.clone()),
                );
            }
            self.defs.push(def);
        }
        self.by_file.insert(canonical, idx);
        Ok(idx)
    }
}

/// Meta key on a `has_key` / `map_get` call, spawn or value use in an imported
/// module whose file defines and binds neither, and on one of any other builtin
/// the entry file has a function named after (`fn len`, CRUSH-191): it is the
/// builtin, whatever the merged program holds. A file's own function of that name shadows the builtin in that file only
/// (CRUSH-802), and the compiler sees one program, so it is decided here.
pub(crate) const BUILTIN_PROBE_META: &str = "builtin_probe";

/// Set [`BUILTIN_PROBE_META`] on `node`, a probe use in a module's file that
/// names none of the file's functions or selective imports.
fn mark_builtin_probe(node: &mut serde_json::Map<String, Value>) {
    let meta = node
        .entry("meta")
        .or_insert_with(|| Value::Object(Default::default()));
    if let Some(meta) = meta.as_object_mut() {
        meta.insert(BUILTIN_PROBE_META.to_string(), Value::Bool(true));
    }
}

/// Rewrite the calls in `func` that name module functions (see
/// [`rewrite_value`]).
fn rewrite_function(
    func: &mut Function,
    scope: &Scope,
    modules: &[Module],
    file: &str,
    uses: &mut Vec<CrossUse>,
) -> Result<()> {
    if scope.qualifiers.is_empty() && scope.selective.is_empty() && scope.own.is_none() {
        return Ok(());
    }
    let mut body = serde_json::to_value(&func.body)?;
    let mut locals = Locals(vec![func.params.iter().map(|(p, _)| p.clone()).collect()]);
    rewrite_value(&mut body, scope, modules, &mut locals, file, uses)?;
    func.body = serde_json::from_value(body)?;
    Ok(())
}

/// [`rewrite_function`] for one top-level declaration (an `impl` / `trait`'s
/// method bodies).
fn rewrite_statement(
    stmt: &mut Statement,
    scope: &Scope,
    modules: &[Module],
    file: &str,
    uses: &mut Vec<CrossUse>,
) -> Result<()> {
    let mut v = serde_json::to_value(&*stmt)?;
    let mut locals = Locals(vec![HashSet::new()]);
    rewrite_value(&mut v, scope, modules, &mut locals, file, uses)?;
    *stmt = serde_json::from_value(v)?;
    Ok(())
}

/// The local names in scope at one point of a function, innermost block last:
/// parameters, `let`s, loop, `catch` and pattern variables, polyglot outputs. A
/// local shadows a module function of the same name until its block or closure
/// ends (#634).
struct Locals(Vec<HashSet<String>>);

impl Locals {
    fn contains(&self, name: &str) -> bool {
        self.0.iter().any(|block| block.contains(name))
    }

    fn insert(&mut self, name: Option<&Value>) {
        if let (Some(block), Some(name)) = (self.0.last_mut(), name.and_then(Value::as_str)) {
            block.insert(name.to_string());
        }
    }

    /// The names a `match` pattern binds.
    fn insert_pattern(&mut self, pattern: &Value) {
        if pattern.get("type").and_then(Value::as_str) == Some("Identifier") {
            self.insert(pattern.get("name"));
        }
        for field in pattern
            .get("fields")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(field) = field.get(1) {
                self.insert_pattern(field);
            }
        }
    }
}

/// The fields that hold a block of statements.
const BLOCKS: [&str; 4] = ["body", "then_body", "else_body", "handler"];

/// Point every reference to a module function at its mangled name:
/// `f(…)` / `spawn f(…)` / `f` as a value, when `f` is the file's own module
/// function or a selective import; `q.f(…)` / `q.f` when `q` is an import
/// qualifier (a `q.f` naming no function of `q` is an error).
fn rewrite_value(
    v: &mut Value,
    scope: &Scope,
    modules: &[Module],
    locals: &mut Locals,
    file: &str,
    uses: &mut Vec<CrossUse>,
) -> Result<()> {
    match v {
        Value::Object(obj) => {
            let ty = obj.get("type").and_then(Value::as_str).map(str::to_string);
            match ty.as_deref() {
                Some("Call") | Some("Spawn") => {
                    if let Some(name) = obj.get("function").and_then(Value::as_str) {
                        match scope.bare(name, modules) {
                            Some(m) if !locals.contains(name) => {
                                obj.insert("function".to_string(), Value::String(m));
                            }
                            // The root file's calls need no mark: every other
                            // file's functions are merged under mangled names.
                            None if scope.is_foreign_builtin(name) => {
                                mark_builtin_probe(obj);
                            }
                            _ => {}
                        }
                    }
                }
                Some("Var") => {
                    if let Some(name) = obj.get("name").and_then(Value::as_str)
                        && !locals.contains(name)
                    {
                        if let Some(m) = scope.bare(name, modules) {
                            obj.insert("name".to_string(), Value::String(m));
                        } else if scope.is_foreign_builtin(name) {
                            mark_builtin_probe(obj);
                        }
                    }
                }
                Some("CapabilityCall") => {
                    let resolved = obj
                        .get("meta")
                        .and_then(|m| m.get("resolved_capability"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let name = obj
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    if !resolved
                        && let Some((q, f)) = name.split_once('.')
                        && !f.contains('.')
                        && !locals.contains(q)
                        && let Some(&idx) = scope.qualifiers.get(q)
                    {
                        let target = qualified(&modules[idx], q, f, obj.get("meta"), file)?;
                        note_use(
                            uses,
                            scope,
                            modules,
                            idx,
                            f,
                            file,
                            obj.get("meta"),
                            Via::Call(q.to_string()),
                        );
                        obj.insert("type".to_string(), Value::String("Call".to_string()));
                        obj.remove("name");
                        obj.insert("function".to_string(), Value::String(target));
                    }
                }
                Some("GetField") => {
                    let target_var = obj
                        .get("target")
                        .filter(|t| t.get("type").and_then(Value::as_str) == Some("Var"))
                        .and_then(|t| t.get("name"))
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    if let Some(q) = target_var
                        && !locals.contains(&q)
                        && let Some(&idx) = scope.qualifiers.get(&q)
                    {
                        let f = obj
                            .get("field")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string();
                        let target = qualified(&modules[idx], &q, &f, obj.get("meta"), file)?;
                        note_use(
                            uses,
                            scope,
                            modules,
                            idx,
                            &f,
                            file,
                            obj.get("meta"),
                            Via::Value(q.clone()),
                        );
                        let meta = obj
                            .get("meta")
                            .cloned()
                            .unwrap_or_else(|| Value::Object(Default::default()));
                        *v = serde_json::json!({"type": "Var", "name": target, "meta": meta});
                        return Ok(());
                    }
                }
                _ => {}
            }
            // A closure may call itself by the name it is being bound to; any
            // other initializer still sees the previous meaning of the name.
            let closure = obj
                .get("value")
                .and_then(|value| value.get("type"))
                .and_then(Value::as_str)
                == Some("Lambda");
            if ty.as_deref() == Some("VarDecl") && closure {
                locals.insert(obj.get("name"));
            }
            // What the node evaluates outside its own blocks comes first, then
            // each block in a scope of its own, with the names the node binds
            // for it.
            for (k, child) in obj.iter_mut() {
                if k != "meta" && !BLOCKS.contains(&k.as_str()) {
                    rewrite_value(child, scope, modules, locals, file, uses)?;
                }
            }
            for k in BLOCKS {
                let Some(mut block) = obj.get_mut(k).map(Value::take) else {
                    continue;
                };
                locals.0.push(HashSet::new());
                match (ty.as_deref(), k) {
                    (Some("For"), "body") => locals.insert(obj.get("variable")),
                    (Some("TryCatch"), "handler") => locals.insert(obj.get("error_var")),
                    _ => {}
                }
                // A closure or method's parameters, and a match arm's pattern.
                let params = obj.get("params").and_then(Value::as_array);
                for param in params.into_iter().flatten() {
                    locals.insert(param.get(0));
                }
                if let Some(pattern) = obj.get("pattern") {
                    locals.insert_pattern(pattern);
                }
                let rewritten = rewrite_value(&mut block, scope, modules, locals, file, uses);
                locals.0.pop();
                obj.insert(k.to_string(), block);
                rewritten?;
            }
            match ty.as_deref() {
                Some("VarDecl") => locals.insert(obj.get("name")),
                // Assigning a name nothing declared makes a local of it.
                Some("Assign") => locals.insert(obj.get("target")),
                Some("LangBlock") => {
                    let outputs = obj.get("outputs").and_then(Value::as_array);
                    outputs
                        .into_iter()
                        .flatten()
                        .for_each(|o| locals.insert(Some(o)));
                }
                _ => {}
            }
        }
        Value::Array(items) => {
            for item in items {
                rewrite_value(item, scope, modules, locals, file, uses)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// The mangled name of `q.f`, or the error for a name `q`'s module lacks.
fn qualified(
    module: &Module,
    q: &str,
    f: &str,
    meta: Option<&Value>,
    file: &str,
) -> Result<String> {
    if module.functions.contains(f) {
        return Ok(module.mangled(f));
    }
    let pos = meta.and_then(|m| {
        let line = m.get("line")?.as_u64()? as usize;
        let col = m.get("col").and_then(Value::as_u64).unwrap_or(0) as usize;
        (line > 0).then_some((line, col))
    });
    Err(import_error(
        file,
        pos,
        format!(
            "`{q}.{f}`: module `{}` ({}) defines no function `{f}`{}",
            module.path,
            module.file,
            available(&module.functions)
        ),
    ))
}

/// Record `q.f` (module `idx`, met in `file`) when it crosses a package
/// boundary.
#[allow(clippy::too_many_arguments)]
fn note_use(
    uses: &mut Vec<CrossUse>,
    scope: &Scope,
    modules: &[Module],
    idx: usize,
    f: &str,
    file: &str,
    meta: Option<&Value>,
    via: Via,
) {
    if modules[idx].package == scope.package {
        return;
    }
    uses.push(CrossUse {
        module: idx,
        name: f.to_string(),
        file: file.to_string(),
        pos: meta_pos(meta),
        via,
        from_package: scope.package,
    });
}

fn meta_pos(meta: Option<&Value>) -> Option<(usize, usize)> {
    meta.and_then(|m| {
        let line = m.get("line")?.as_u64()? as usize;
        let col = m.get("col").and_then(Value::as_u64).unwrap_or(0) as usize;
        (line > 0).then_some((line, col))
    })
}

/// Whether a declaration's meta carries the `pub` marker the parser records.
fn is_pub(meta: &HashMap<String, Value>) -> bool {
    meta.get("pub").and_then(Value::as_bool).unwrap_or(false)
}

/// `W-VIS01`: a cross-package use of a name that is not `pub`.
pub const W_VIS01: &str = "W-VIS01";
/// `N-VIS01`: a legacy module (no `pub` anywhere) used from another package.
pub const N_VIS01: &str = "N-VIS01";
/// `E-VIS01`: under the stage-2 gate ([`ImportOptions::deny_legacy_visibility`]),
/// a legacy module (no `pub` anywhere) used from another package (V1.5, #539).
/// `crushc --list-exports` uses the same code, under the gate, for a legacy
/// module of the listed file or directory.
pub const E_VIS01: &str = "E-VIS01";

/// Index of the root package in `Resolver::packages`.
const ROOT_PACKAGE: usize = 0;

/// One package of a compile (V1, #519).
struct Package {
    /// What `meta["package"]` records: `root`, `pkg:<name>` (a crush-pkg
    /// package), or `dir:<directory as given>` (an `-L` / `CRUSH_PATH`
    /// directory).
    id: String,
}

impl Package {
    fn describe(&self) -> String {
        if let Some(name) = self.id.strip_prefix("pkg:") {
            format!("package `{name}`")
        } else if let Some(dir) = self.id.strip_prefix("dir:") {
            format!("the library directory {dir}")
        } else {
            "the root package".to_string()
        }
    }
}

/// How a module function was reached.
enum Via {
    /// `q.f(…)`.
    Call(String),
    /// `q.f` as a value.
    Value(String),
    /// `import a.b { f }` (the module path).
    Selective(String),
}

impl Via {
    fn describe(&self, f: &str) -> String {
        match self {
            Via::Call(q) => format!("the call `{q}.{f}(…)`"),
            Via::Value(q) => format!("the function value `{q}.{f}`"),
            Via::Selective(path) => format!("`import {path} {{ {f} }}`"),
        }
    }
}

/// A use of module function `name` of `module` from another package.
struct CrossUse {
    module: usize,
    name: String,
    /// The file the use is in, as displayed.
    file: String,
    pos: Option<(usize, usize)>,
    via: Via,
    from_package: usize,
}

/// The package roots of a compile whose entry is `origin`, in tie-break
/// order, and the packages they name (index 0 is the root package):
/// the entry's directory and the home package's root (the root package),
/// each other named package's root, then each search directory (`-L`, then
/// `CRUSH_PATH`). A directory already listed is not listed again, and a
/// directory that does not exist is skipped.
fn package_roots(origin: &Path, opts: &ImportOptions) -> (Vec<(PathBuf, usize)>, Vec<Package>) {
    let mut packages = vec![Package {
        id: "root".to_string(),
    }];
    let mut roots: Vec<(PathBuf, usize)> = Vec::new();
    let mut add = |dir: &Path, id: Option<String>, roots: &mut Vec<(PathBuf, usize)>| {
        let Ok(canon) = std::fs::canonicalize(if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        }) else {
            return;
        };
        if roots.iter().any(|(d, _)| *d == canon) {
            return;
        }
        let pkg = match id {
            None => ROOT_PACKAGE,
            Some(id) => {
                packages.push(Package { id });
                packages.len() - 1
            }
        };
        roots.push((canon, pkg));
    };
    add(&parent_dir(origin), None, &mut roots);
    let home = opts.home_package.as_deref();
    for p in opts
        .packages
        .iter()
        .filter(|p| Some(p.name.as_str()) == home)
    {
        add(&p.root, None, &mut roots);
    }
    for p in opts
        .packages
        .iter()
        .filter(|p| Some(p.name.as_str()) != home)
    {
        add(&p.root, Some(format!("pkg:{}", p.name)), &mut roots);
    }
    for d in &opts.search_paths {
        add(d, Some(format!("dir:{}", d.display())), &mut roots);
    }
    (roots, packages)
}

/// `path` made canonical; for a file that does not exist (the REPL's
/// `<repl>`), its canonical directory joined with its name.
fn canonical_file(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return c;
    }
    let dir = canonical_dir(&parent_dir(path));
    match path.file_name() {
        Some(name) => dir.join(name),
        None => dir,
    }
}

/// `dir` made canonical (`.` for the empty path); as given when it cannot
/// be (the REPL's directory may not exist).
fn canonical_dir(dir: &Path) -> PathBuf {
    std::fs::canonicalize(if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    })
    .unwrap_or_else(|_| dir.to_path_buf())
}

/// `" (it defines: a, b, c)"`, for not-found messages.
fn available(functions: &BTreeSet<String>) -> String {
    let public: Vec<&str> = functions
        .iter()
        .map(String::as_str)
        .filter(|n| !n.starts_with("__"))
        .collect();
    if public.is_empty() {
        String::new()
    } else {
        format!(" (it defines: {})", public.join(", "))
    }
}

fn import_error(file: &str, pos: Option<(usize, usize)>, message: String) -> anyhow::Error {
    anyhow::Error::new(ImportError {
        file: file.to_string(),
        pos,
        message,
    })
}

fn span(meta: &HashMap<String, Value>) -> Option<(usize, usize)> {
    crate::cosm_lower::span_of(meta)
}

/// The meta of a Crush module import statement, else `None`.
fn crush_module_import_meta(stmt: &Statement) -> Option<&HashMap<String, Value>> {
    match stmt {
        Statement::Import {
            import: ImportStatement::CrushModule { .. },
            meta,
        } => Some(meta),
        _ => None,
    }
}

fn statement_span(stmt: &Statement) -> Option<(usize, usize)> {
    let v = serde_json::to_value(stmt).ok()?;
    let meta = v.get("meta")?;
    let line = meta.get("line")?.as_u64()? as usize;
    let col = meta.get("col").and_then(Value::as_u64).unwrap_or(0) as usize;
    (line > 0).then_some((line, col))
}

fn parse_error_pos(e: &crate::parser::ParseError) -> Option<(usize, usize)> {
    use crate::parser::ParseError as E;
    let (line, col) = match e {
        E::UnexpectedToken { line, col, .. }
        | E::Expected { line, col, .. }
        | E::UnexpectedEOF { line, col }
        | E::InvalidNumber { line, col, .. }
        | E::UnterminatedString { line, col }
        | E::UnknownAnnotation { line, col, .. } => (*line, *col),
    };
    (line > 0).then_some((line, col))
}

/// The directory of `path` — empty for a bare file name, so files found
/// there display as `m.crush`, not `./m.crush`.
fn parent_dir(path: &Path) -> PathBuf {
    path.parent().map(Path::to_path_buf).unwrap_or_default()
}

fn display_dir(dir: &Path) -> String {
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    let shown = dir.display().to_string();
    match std::fs::canonicalize(dir) {
        Ok(abs) if abs != dir => format!("{shown} ({})", abs.display()),
        Ok(_) => shown,
        Err(_) => format!("{shown} (does not exist)"),
    }
}
