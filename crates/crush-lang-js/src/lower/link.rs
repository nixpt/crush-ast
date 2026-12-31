//! ES module linking: a `.js` file and everything it imports, lowered to one
//! CAST program (CRUSH-686).
//!
//! The walker needs a class's kind, constructor and method signatures to lower
//! `new A()`, `class B extends A` or `a.m()`, so a file that imports `A` can't
//! be lowered alone. [`link_file`] parses the whole module graph first, with
//! one interner, and lowers the modules with one [`Lower`], in the order JS
//! evaluates them (a module after the modules it imports). Their top-level
//! code lands in `main` in that order, as JS runs it.
//!
//! **Names.** Every module's top level shares `main`'s locals, and all
//! functions and kinds are global in a CAST program. The entry file's
//! top-level bindings keep their names; every other module's get a fresh name
//! that no source file spells, so two modules may declare the same class,
//! function or variable. An import isn't a copy: the importer's name resolves
//! to the exporter's binding, which is what makes JS's live bindings live.
//!
//! **Resolution** is node's for relative specifiers: `./a.js` and `../b.mjs`
//! name exactly that file, looked up from the importing module's real path
//! (symlinks followed). A bare specifier (`three`) needs a package or a
//! host module and is refused by name, and so is a cycle.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use boa_ast::declaration::{ExportDeclaration, ImportDeclaration, ImportKind, ReExportKind};
use boa_ast::expression::access::{PropertyAccess, PropertyAccessField};
use boa_ast::expression::{Expression, Identifier};
use boa_ast::property::PropertyName;
use boa_ast::scope::Scope;
use boa_ast::visitor::{VisitWith, VisitorMut};
use boa_ast::{Module, ModuleItem, Span, Spanned};
use boa_interner::{Interner, Sym};
use crush_cast::{Program, Statement as CastStmt};
use crush_walker_core::LowerCtx;

use super::scope::Sig;
use super::stmt::TopItem;
use super::{Lower, finish};

/// How deep imports may nest. The loader recurses, so a runaway graph must
/// stop before the stack does.
const MAX_DEPTH: usize = 256;

/// A binding another module can name.
#[derive(Clone, Debug)]
pub(super) enum Export {
    /// A crush local of `main`; `Some` for a `function` that is a closure.
    Value(String, Option<Sig>),
    /// A lifted `function`: a crush function of its own.
    Function(String, Sig),
    /// A class: the name of its kind.
    Class(String),
    /// Another module's namespace (`export * as ns from`), by index.
    Namespace(usize),
}

/// What linking adds to the lowering of one module.
#[derive(Default)]
pub(super) struct ModuleEnv {
    /// The crush names of the module's own top-level bindings and imports.
    pub(super) names: HashMap<Sym, String>,
    /// Imported names, for refusing an assignment to one.
    pub(super) imported: HashSet<String>,
    /// Classes, own and imported. A kind is global, so using one isn't a
    /// capture.
    pub(super) classes: HashSet<Sym>,
    /// `import * as ns` bindings: the module each names.
    namespaces: HashMap<Sym, usize>,
    /// Is this the file that was asked for?
    pub(super) entry: bool,
}

/// `ns.x` in the source, read as one identifier (see [`NamespaceMembers`]).
struct NamespaceMember {
    sym: Sym,
    namespace: Sym,
    member: Sym,
    span: Span,
}

struct Loaded {
    /// The file as shown in errors.
    shown: String,
    source: String,
    module: Module,
    /// Specifier → module index.
    requests: BTreeMap<Sym, usize>,
    members: Vec<NamespaceMember>,
}

/// Parse `entry` and every file it imports, and lower them to one program with
/// the boa lowering.
pub fn link_file(entry: &Path) -> anyhow::Result<Program> {
    let mut loader = Loader::default();
    loader.load(entry, None)?;
    let Loader {
        interner, modules, ..
    } = loader;
    let ctxs: Vec<LowerCtx> = modules
        .iter()
        .map(|m| LowerCtx::new(&m.source, &m.shown, "javascript"))
        .collect();
    let last = modules.len() - 1;
    let mut lower = Lower::new(&interner, &ctxs[last]);
    let mut exports: Vec<BTreeMap<String, Export>> = Vec::new();
    let mut main = Vec::new();
    for (i, module) in modules.iter().enumerate() {
        lower.ctx = &ctxs[i];
        let (body, exported) = lower
            .linked_module(module, &exports, i == last)
            .with_context(|| module.shown.clone())?;
        main.extend(body);
        exports.push(exported);
    }
    finish(lower, main)
}

#[derive(Default)]
struct Loader {
    interner: Interner,
    /// In evaluation order: a module comes after everything it imports.
    modules: Vec<Loaded>,
    /// Canonical path → index in `modules`.
    done: HashMap<PathBuf, usize>,
    /// The modules being loaded, outermost first.
    stack: Vec<(PathBuf, String)>,
}

impl Loader {
    /// Load the module at `path` and its imports; `from` is the specifier and
    /// the file that names it.
    fn load(&mut self, path: &Path, from: Option<(&str, &str)>) -> anyhow::Result<usize> {
        let wanted = || match from {
            Some((spec, file)) => format!("{file}: cannot load `{spec}`"),
            None => format!("cannot load {}", path.display()),
        };
        let canonical = path.canonicalize().with_context(wanted)?;
        if let Some(i) = self.done.get(&canonical) {
            return Ok(*i);
        }
        if let Some(at) = self.stack.iter().position(|(p, _)| *p == canonical) {
            let mut cycle: Vec<&str> = self.stack[at..].iter().map(|(_, s)| s.as_str()).collect();
            cycle.push(cycle[0]);
            bail!(
                "an import cycle ({}) is not supported by the JS walker yet",
                cycle.join(" → ")
            );
        }
        if self.stack.len() >= MAX_DEPTH {
            bail!(
                "{}: imports nest more than {MAX_DEPTH} deep",
                path.display()
            );
        }
        let shown = path.display().to_string();
        let source = std::fs::read_to_string(&canonical).with_context(wanted)?;
        let mut module = boa_parser::Parser::new(boa_parser::Source::from_bytes(&source))
            .parse_module(&Scope::new_global(), &mut self.interner)
            .map_err(|e| anyhow::anyhow!("{shown}: {e}"))?;
        let members =
            namespace_members(&mut module, &mut self.interner).with_context(|| shown.clone())?;
        let base = module_base(path, &canonical);
        self.stack.push((canonical.clone(), shown.clone()));
        let mut requests = BTreeMap::new();
        for spec in requested(&module) {
            if requests.contains_key(&spec) {
                continue;
            }
            let text = self.interner.resolve_expect(spec).to_string();
            let target = resolve_specifier(&text, &shown, base)?;
            let i = self.load(&target, Some((&text, &shown)))?;
            requests.insert(spec, i);
        }
        self.stack.pop();
        let i = self.modules.len();
        self.modules.push(Loaded {
            shown,
            source,
            module,
            requests,
            members,
        });
        self.done.insert(canonical, i);
        Ok(i)
    }
}

/// The path a module's own imports are relative to. As in node that is the real
/// file, not a symlink to it. `path` is kept when both are in one directory,
/// so errors show files the way the user named them.
fn module_base<'p>(path: &'p Path, canonical: &'p Path) -> &'p Path {
    let dir = match path.parent() {
        Some(dir) if dir != Path::new("") => dir,
        _ => Path::new("."),
    };
    match dir.canonicalize() {
        Ok(real) if canonical.parent() == Some(real.as_path()) => path,
        _ => canonical,
    }
}

/// The file `spec` names, seen from the file at `from`.
fn resolve_specifier(spec: &str, shown: &str, from: &Path) -> anyhow::Result<PathBuf> {
    if !(spec.starts_with("./") || spec.starts_with("../")) {
        bail!(
            "{shown}: importing `{spec}` is not supported by the JS walker yet: only a relative \
             path (`./{spec}.js`) names a file, and there is no host module of that name"
        );
    }
    match Path::new(spec).extension().and_then(|e| e.to_str()) {
        Some("js" | "mjs") => {}
        _ => bail!(
            "{shown}: importing `{spec}` is not supported by the JS walker yet: only `.js` and \
             `.mjs` files are modules, and the extension is part of the name, as in node"
        ),
    }
    let dir = from.parent().unwrap_or(Path::new(""));
    // `./a.js` beside `src/b.js` shows as `src/a.js`. A specifier is a URL, so
    // `./x/../a.js` is `./a.js` whatever `x` is, a symlink included.
    let mut parts: Vec<&str> = Vec::new();
    for part in spec.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|p| *p != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    Ok(dir.join(parts.join("/")))
}

/// The specifiers a module imports or re-exports from, in source order.
fn requested(module: &Module) -> Vec<Sym> {
    module
        .items()
        .items()
        .iter()
        .filter_map(|item| match item {
            ModuleItem::ImportDeclaration(i) => Some(i.specifier().sym()),
            ModuleItem::ExportDeclaration(e) => match &**e {
                ExportDeclaration::ReExport { specifier, .. } => Some(specifier.sym()),
                _ => None,
            },
            ModuleItem::StatementListItem(_) => None,
        })
        .collect()
}

// ── `ns.x` ──────────────────────────────────────────────────────────────

/// Turn every `ns.x`, with `ns` an `import * as ns` binding, into one
/// identifier of its own, bound like `import { x }`. `new ns.A()`,
/// `extends ns.A`, `ns.f()` and `ns.v` then need no cases in the lowering.
///
/// A namespace object used any other way (passed on, indexed, assigned
/// through) is refused, and so is a file that declares the name again: the
/// rewrite doesn't look at scopes.
fn namespace_members(
    module: &mut Module,
    interner: &mut Interner,
) -> anyhow::Result<Vec<NamespaceMember>> {
    let namespaces: HashSet<Sym> = module
        .items()
        .items()
        .iter()
        .filter_map(|item| match item {
            ModuleItem::ImportDeclaration(i) => match i.kind() {
                ImportKind::Namespaced { binding } => Some(binding.sym()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    if namespaces.is_empty() {
        return Ok(Vec::new());
    }
    let mut v = NamespaceMembers {
        namespaces: &namespaces,
        interner,
        members: BTreeMap::new(),
    };
    if let ControlFlow::Break((sym, span, what)) = module.visit_with_mut(&mut v) {
        let name = v.interner.resolve_expect(sym).to_string();
        return Err(super::Unsupported {
            construct: format!("{what} `{name}`"),
            at: Some((span.start().line_number(), span.start().column_number())),
        }
        .into());
    }
    Ok(v.members.into_values().collect())
}

struct NamespaceMembers<'i> {
    namespaces: &'i HashSet<Sym>,
    interner: &'i mut Interner,
    members: BTreeMap<(Sym, Sym), NamespaceMember>,
}

impl<'ast> VisitorMut<'ast> for NamespaceMembers<'_> {
    type BreakTy = (Sym, Span, &'static str);

    // The declaration that binds the namespace is not a use of it.
    fn visit_import_declaration_mut(
        &mut self,
        _: &'ast mut ImportDeclaration,
    ) -> ControlFlow<Self::BreakTy> {
        ControlFlow::Continue(())
    }

    fn visit_expression_mut(&mut self, node: &'ast mut Expression) -> ControlFlow<Self::BreakTy> {
        if let Expression::PropertyAccess(PropertyAccess::Simple(s)) = &*node
            && let Expression::Identifier(ns) = super::stmt::unparen(s.target())
            && self.namespaces.contains(&ns.sym())
            && let PropertyAccessField::Const(member) = s.field()
        {
            let (namespace, member, span) = (ns.sym(), member.sym(), node.span());
            // A dot can't be in an identifier, so the name is free.
            let name = format!(
                "{}.{}",
                self.interner.resolve_expect(namespace),
                self.interner.resolve_expect(member)
            );
            let sym = self.interner.get_or_intern(name.as_str());
            self.members
                .entry((namespace, member))
                .or_insert(NamespaceMember {
                    sym,
                    namespace,
                    member,
                    span,
                });
            *node = Expression::Identifier(Identifier::new(sym, span));
            return ControlFlow::Continue(());
        }
        if let Expression::Identifier(id) = &*node
            && self.namespaces.contains(&id.sym())
        {
            return ControlFlow::Break((
                id.sym(),
                id.span(),
                "anything but `ns.name` on the module namespace",
            ));
        }
        node.visit_with_mut(self)
    }

    // What is left of the identifiers are bindings.
    fn visit_identifier_mut(&mut self, node: &'ast mut Identifier) -> ControlFlow<Self::BreakTy> {
        if self.namespaces.contains(&node.sym()) {
            return ControlFlow::Break((
                node.sym(),
                node.span(),
                "declaring a name again that is also the module namespace",
            ));
        }
        ControlFlow::Continue(())
    }

    // `o.ns` and `{ ns: 1 }` name a property, not the binding.
    fn visit_property_access_field_mut(
        &mut self,
        node: &'ast mut PropertyAccessField,
    ) -> ControlFlow<Self::BreakTy> {
        match node {
            PropertyAccessField::Const(_) => ControlFlow::Continue(()),
            PropertyAccessField::Expr(e) => self.visit_expression_mut(e),
        }
    }

    fn visit_property_name_mut(
        &mut self,
        node: &'ast mut PropertyName,
    ) -> ControlFlow<Self::BreakTy> {
        match node {
            PropertyName::Literal(_) => ControlFlow::Continue(()),
            PropertyName::Computed(e) => self.visit_expression_mut(e),
        }
    }
}

// ── One module ──────────────────────────────────────────────────────────

impl<'a> Lower<'a> {
    /// Lower one module of a linked program: its part of `main`, and what it
    /// exports. `exports` holds the modules before it.
    fn linked_module(
        &mut self,
        module: &'a Loaded,
        exports: &[BTreeMap<String, Export>],
        entry: bool,
    ) -> anyhow::Result<(Vec<CastStmt>, BTreeMap<String, Export>)> {
        self.toplevel_fns.clear();
        self.toplevel_sigs.clear();
        self.module = Some(ModuleEnv {
            entry,
            ..Default::default()
        });
        let items: Vec<TopItem> = module
            .module
            .items()
            .items()
            .iter()
            .map(TopItem::Module)
            .collect();
        self.scopes.enter_fn();
        let r = (|| {
            self.declare_imports(module, exports)?;
            let body = self.top_level_in_scope(&items)?;
            Ok((body, self.exports(module, exports)?))
        })();
        self.scopes.leave_fn();
        r
    }

    fn env(&mut self) -> &mut ModuleEnv {
        self.module.as_mut().expect("lowering a linked module")
    }

    fn declare_imports(
        &mut self,
        module: &'a Loaded,
        exports: &[BTreeMap<String, Export>],
    ) -> anyhow::Result<()> {
        for item in module.module.items().items() {
            let ModuleItem::ImportDeclaration(import) = item else {
                continue;
            };
            let from = module.requests[&import.specifier().sym()];
            if let Some(d) = import.default() {
                let e =
                    self.exported(exports, from, "default", import.specifier().sym(), d.span())?;
                self.bind_import(d.sym(), e);
            }
            match import.kind() {
                ImportKind::DefaultOrUnnamed => {}
                ImportKind::Namespaced { binding } => {
                    self.bind_import(binding.sym(), Export::Namespace(from));
                }
                ImportKind::Named { names } => {
                    for n in names {
                        let name = self.name(n.export_name());
                        let e = self.exported(
                            exports,
                            from,
                            &name,
                            import.specifier().sym(),
                            n.binding().span(),
                        )?;
                        self.bind_import(n.binding().sym(), e);
                    }
                }
            }
        }
        for m in &module.members {
            let from = self.env().namespaces[&m.namespace];
            let name = self.name(m.member);
            let e = self.exported(exports, from, &name, m.namespace, m.span)?;
            self.bind_import(m.sym, e);
        }
        Ok(())
    }

    /// The export `name` of module `from`; a missing one is a SyntaxError in
    /// JS (`undefined` through a namespace) and refused here.
    fn exported(
        &self,
        exports: &[BTreeMap<String, Export>],
        from: usize,
        name: &str,
        shown: Sym,
        span: Span,
    ) -> anyhow::Result<Export> {
        exports[from].get(name).cloned().ok_or_else(|| {
            let known: Vec<&str> = exports[from].keys().map(String::as_str).collect();
            self.unsupported(
                format!(
                    "`{name}`, which `{}` does not export (it exports: {}),",
                    self.name(shown),
                    if known.is_empty() {
                        "nothing".to_string()
                    } else {
                        known.join(", ")
                    }
                ),
                Some(span),
            )
        })
    }

    /// Make `sym` name another module's binding.
    fn bind_import(&mut self, sym: Sym, e: Export) {
        let name = match e {
            Export::Namespace(i) => {
                self.env().namespaces.insert(sym, i);
                return;
            }
            Export::Value(name, sig) => {
                self.scopes.declare_root(sym, name.clone());
                if let Some(sig) = sig {
                    self.scopes.set_sig(sym, sig);
                }
                name
            }
            Export::Function(name, sig) => {
                self.scopes.declare_root(sym, name.clone());
                self.scopes.set_sig(sym, sig.clone());
                self.toplevel_fns.insert(sym);
                self.toplevel_sigs.insert(sym, sig);
                name
            }
            Export::Class(name) => {
                self.scopes.declare_root(sym, name.clone());
                self.scopes.mark_class(sym);
                self.env().classes.insert(sym);
                name
            }
        };
        self.env().imported.insert(name.clone());
        self.env().names.insert(sym, name);
    }

    /// What this module exports, once its items are lowered.
    fn exports(
        &mut self,
        module: &'a Loaded,
        exports: &[BTreeMap<String, Export>],
    ) -> anyhow::Result<BTreeMap<String, Export>> {
        let mut out = BTreeMap::new();
        // `export * from`: name → the first binding, or `None` once two
        // modules export different ones (JS leaves such a name out).
        let mut stars: BTreeMap<String, Option<Export>> = BTreeMap::new();
        for item in module.module.items().items() {
            let ModuleItem::ExportDeclaration(e) = item else {
                continue;
            };
            match &**e {
                ExportDeclaration::ReExport {
                    kind, specifier, ..
                } => {
                    let from = module.requests[&specifier.sym()];
                    match kind {
                        ReExportKind::Namespaced { name: Some(name) } => {
                            out.insert(self.name(*name), Export::Namespace(from));
                        }
                        ReExportKind::Namespaced { name: None } => {
                            for (name, e) in &exports[from] {
                                if name == "default" {
                                    continue;
                                }
                                stars
                                    .entry(name.clone())
                                    .and_modify(|seen| {
                                        if !seen.as_ref().is_some_and(|s| s.same(e)) {
                                            *seen = None;
                                        }
                                    })
                                    .or_insert_with(|| Some(e.clone()));
                            }
                        }
                        ReExportKind::Named { names } => {
                            for n in names {
                                // `export { local as shown } from`.
                                let name = self.name(n.private_name());
                                let e = self.exported(
                                    exports,
                                    from,
                                    &name,
                                    specifier.sym(),
                                    Span::new((1, 1), (1, 1)),
                                )?;
                                out.insert(self.name(n.alias()), e);
                            }
                        }
                    }
                }
                ExportDeclaration::List(specs) => {
                    for s in specs {
                        let e = self.local_export(s.private_name())?;
                        out.insert(self.name(s.alias()), e);
                    }
                }
                ExportDeclaration::DefaultAssignmentExpression(value) => {
                    let e = match self.default_alias(value) {
                        Some(sym) => self.local_export(sym)?,
                        None => Export::Value(self.default_name(), None),
                    };
                    out.insert("default".to_string(), e);
                }
                ExportDeclaration::DefaultFunctionDeclaration(f) => {
                    let e = self.local_export(f.name().sym())?;
                    out.insert("default".to_string(), e);
                }
                ExportDeclaration::DefaultClassDeclaration(c) => {
                    let e = self.local_export(c.name().sym())?;
                    out.insert("default".to_string(), e);
                }
                other => {
                    let mut syms = Vec::new();
                    super::stmt::export_syms(other, &mut syms);
                    for sym in syms {
                        let e = self.local_export(sym)?;
                        out.insert(self.name(sym), e);
                    }
                }
            }
        }
        for (name, e) in stars {
            if let Some(e) = e {
                out.entry(name).or_insert(e);
            }
        }
        Ok(out)
    }

    /// `export default A;` after `class A {…}` or `function A() {…}` exports the
    /// declaration itself, so an importer can construct or extend it. Any
    /// other expression is a value, evaluated where the `export` stands.
    pub(super) fn default_alias(&self, value: &Expression) -> Option<Sym> {
        let Expression::Identifier(id) = super::stmt::unparen(value) else {
            return None;
        };
        let sym = id.sym();
        (self.toplevel_fns.contains(&sym) || self.class_bindings.contains(&self.resolve(sym)))
            .then_some(sym)
    }

    /// The crush local an `export default <expression>` is kept in.
    pub(super) fn default_name(&mut self) -> String {
        if let Some(name) = self.env().names.get(&Sym::DEFAULT) {
            return name.clone();
        }
        let name = self.hidden("__default_");
        self.env().names.insert(Sym::DEFAULT, name.clone());
        name
    }

    fn local_export(&mut self, sym: Sym) -> anyhow::Result<Export> {
        if let Some(i) = self.env().namespaces.get(&sym) {
            return Ok(Export::Namespace(*i));
        }
        let name = self.resolve(sym);
        if self.toplevel_fns.contains(&sym) {
            let sig = self.toplevel_sigs.get(&sym).cloned().unwrap_or_default();
            return Ok(Export::Function(name, sig));
        }
        if self.scopes.resolve(sym).is_none() {
            return Err(self.unsupported(
                format!("exporting `{}`, which is not defined", self.name(sym)),
                None,
            ));
        }
        if self.class_bindings.contains(&name) {
            return Ok(Export::Class(name));
        }
        Ok(Export::Value(name, self.scopes.resolve_sig(sym)))
    }
}

impl Export {
    /// Do both name one binding?
    fn same(&self, other: &Export) -> bool {
        match (self, other) {
            (Export::Namespace(a), Export::Namespace(b)) => a == b,
            (Export::Value(a, _), Export::Value(b, _))
            | (Export::Function(a, _), Export::Function(b, _))
            | (Export::Class(a), Export::Class(b)) => a == b,
            _ => false,
        }
    }
}
