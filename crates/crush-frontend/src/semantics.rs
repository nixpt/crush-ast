use crate::types::Type;
use anyhow::{Result, bail};
use crush_cast::*;
use std::collections::{HashMap, HashSet};

/// The marshaled output names a `@lang` block records in
/// `meta["polyglot_outputs"]` (CRUSH-270) — an array of strings, empty when
/// the block has no outputs.
pub(crate) fn polyglot_outputs(meta: &HashMap<String, serde_json::Value>) -> Vec<String> {
    meta.get("polyglot_outputs")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// Attach `meta`'s `line`/`col` to a semantic error as a
/// [`crate::SemanticError`], unless the error already has a position. The
/// checker recurses, so the first (innermost) node that can name a position
/// wins: `print(undefined_name)` reports the `undefined_name` token, not the
/// enclosing call or statement. The error's `Display` text is unchanged.
fn locate(err: anyhow::Error, meta: Option<&HashMap<String, serde_json::Value>>) -> anyhow::Error {
    if err.downcast_ref::<crate::SemanticError>().is_some() {
        return err;
    }
    let pos = meta.and_then(|m| {
        let line = m.get("line")?.as_u64()? as usize;
        let col = m.get("col")?.as_u64()? as usize;
        (line > 0).then_some((line, col))
    });
    match pos {
        Some(pos) => anyhow::Error::new(crate::SemanticError {
            pos: Some(pos),
            message: err.to_string(),
            file: None,
        }),
        None => err,
    }
}

/// Attribute an error raised while checking `func` to the file `func` was
/// imported from (`meta["source_file"]`, CRUSH-110), keeping its position.
/// Errors in the compiled file itself pass through unchanged.
fn in_source_file(err: anyhow::Error, func: &Function) -> anyhow::Error {
    let Some(file) = crate::import_system::source_file(func) else {
        return err;
    };
    let (pos, message) = match err.downcast_ref::<crate::SemanticError>() {
        Some(e) if e.file.is_some() => return err,
        Some(e) => (e.pos, e.message.clone()),
        None => (None, err.to_string()),
    };
    anyhow::Error::new(crate::SemanticError {
        pos,
        message,
        file: Some(file),
    })
}

/// The `meta` of the expression kinds the parser stamps with a position of
/// the construct itself (CRUSH-74, CRUSH-315). Other kinds return `None`, so
/// the error is located by the nearest enclosing node that has one.
fn expression_meta(expr: &Expression) -> Option<&HashMap<String, serde_json::Value>> {
    match expr {
        Expression::Var { meta, .. }
        | Expression::BinaryOp { meta, .. }
        | Expression::Call { meta, .. }
        | Expression::CapabilityCall { meta, .. } => Some(meta),
        _ => None,
    }
}

/// See [`expression_meta`].
fn statement_meta(stmt: &Statement) -> Option<&HashMap<String, serde_json::Value>> {
    match stmt {
        Statement::VarDecl { meta, .. }
        | Statement::Assign { meta, .. }
        | Statement::ExprStmt { meta, .. }
        | Statement::If { meta, .. }
        | Statement::While { meta, .. }
        | Statement::For { meta, .. }
        | Statement::Return { meta, .. } => Some(meta),
        _ => None,
    }
}

/// The variant name of a `Statement`, for the semantic checker's unhandled-arm
/// error (ruling 28: the wildcard stays for `#[non_exhaustive]`, but it names
/// what it refused). `Debug` renders struct variants as `Name { field: .. }`
/// and tuple variants as `Name(..)`; unit variants as `Name`.
fn statement_kind_name(stmt: &Statement) -> String {
    let debug = format!("{:?}", stmt);
    debug
        .split(" {")
        .next()
        .unwrap_or(debug.as_str())
        .split('(')
        .next()
        .unwrap_or(debug.as_str())
        .to_string()
}

/// The program's functions in name order. The checker stops at the first
/// error, so a walk in `HashMap` order would report a different one from run
/// to run when several functions have one.
fn functions_by_name(program: &Program) -> Vec<(&String, &Function)> {
    let mut functions: Vec<_> = program.functions.iter().collect();
    functions.sort_unstable_by_key(|&(name, _)| name);
    functions
}

pub struct SemanticAnalyzer {
    structs: HashMap<String, HashMap<String, Type>>,
    /// Every struct / trait / kind name the program declares, known before any
    /// type is resolved: a bare `Array` / `List` / `Set` / `Map` annotation
    /// means the container only when none of these has that name (#504).
    declared_kinds: HashSet<String>,
    functions: HashMap<String, (Vec<Type>, Type)>,
    scopes: Vec<HashMap<String, Type>>,
    /// Capabilities the program declares in its manifest (`@capabilities
    /// [fs.cat, …]`). A name declared there is the author's own extension of
    /// the stdlib or a plugin's export, so the stdlib table says nothing about
    /// it (crush-ast#630).
    declared_capabilities: HashSet<String>,
}

impl Default for SemanticAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl SemanticAnalyzer {
    pub fn new() -> Self {
        let mut global = HashMap::new();
        // CLI args injected by VmRunner — accessible via `load args`
        global.insert("args".to_string(), Type::Array(Box::new(Type::String)));
        Self {
            structs: HashMap::new(),
            declared_kinds: HashSet::new(),
            functions: HashMap::new(),
            scopes: vec![global],
            declared_capabilities: HashSet::new(),
        }
    }

    /// COSM K1.4: a Kind built by a constructor function is called like one
    /// (`Acc(5)` → `CONSTRUCT`), taking the constructor's parameters (after
    /// `self`, for an initialiser).
    pub fn declare_constructors(&mut self, module: &crush_cosm::CosmModule, program: &Program) {
        self.declared_kinds
            .extend(module.kinds.iter().map(|k| k.name.clone()));
        self.declared_kinds
            .extend(module.interfaces.iter().map(|i| i.name.clone()));
        for k in &module.kinds {
            let Some((ctor, usage)) = casm::kind_constructor_in(module, &k.name) else {
                continue;
            };
            let Some(f) = program.functions.get(ctor.as_str()) else {
                continue;
            };
            let leading = usize::from(usage == casm::ConstructorUse::Initialiser);
            let params = f.params.len().saturating_sub(leading);
            self.functions
                .insert(k.name.clone(), (vec![Type::Any; params], Type::Any));
        }
    }

    /// The capabilities the program's own manifest declares: the author's
    /// extension of the stdlib or a plugin's export, so the stdlib table has
    /// nothing to say about them (crush-ast#630).
    fn load_declared_capabilities(&mut self, program: &Program) {
        self.declared_capabilities = program
            .manifest
            .as_ref()
            .and_then(|manifest| manifest.capabilities.as_ref())
            .map(|names| names.iter().cloned().collect())
            .unwrap_or_default();
    }

    pub fn check(&mut self, program: &Program) -> Result<()> {
        self.load_declared_capabilities(program);
        // Before lowering, which removes the `trait` nodes.
        self.collect_declared_kinds(program);
        // A program that still has `impl` / `trait` nodes is checked as it
        // will be compiled: lowered, with the methods as functions (COSM
        // K1.2). `compile_cast_owned` lowers before checking, so this is only
        // for callers that check a freshly parsed program directly.
        if crate::cosm_lower::has_impl_or_trait(program) {
            let mut lowered = program.clone();
            crate::cosm_lower::lower(&mut lowered)?;
            return self.check(&lowered);
        }
        // Built-in function names are not registered here any more: the checker
        // consults `walker_intrinsics::BUILTINS`, the same table `compile_call`
        // lowers from, so the two lists cannot drift apart (CRUSH-111).

        // An import no compile path can lower — a Crush module import that
        // was never resolved (no file path), `import @http`, `use @mcp` — is
        // refused here, before an imported name reads as undefined (CRUSH-110).
        crate::import_system::refuse_unsupported_imports(program)?;

        // Pass 1: Collect definitions
        self.collect_definitions(program)?;

        // Pass 2: Check function bodies
        for (_, func) in functions_by_name(program) {
            self.check_function(func)
                .map_err(|e| in_source_file(e, func))?;
        }

        Ok(())
    }

    /// Infer the type of an expression within the context of an existing program.
    pub fn infer_expression_type(&mut self, program: &Program, expr: &Expression) -> Result<Type> {
        self.structs.clear();
        self.declared_kinds.clear();
        self.functions.clear();
        self.scopes.clear();
        self.load_declared_capabilities(program);
        self.scopes.push(HashMap::new());

        self.collect_definitions(program)?;

        if let Some(main) = program.functions.get("main") {
            for stmt in &main.body {
                if let Statement::VarDecl { name, value, .. } = stmt {
                    let ty = self.check_expr(value)?;
                    self.define_var(name, ty);
                }
            }
        }

        self.check_expr(expr)
    }

    /// Every struct, trait and kind name the program body declares, so a bare
    /// `Array` / `List` / `Set` / `Map` annotation never overrides one (#504).
    fn collect_declared_kinds(&mut self, program: &Program) {
        for func in program.functions.values() {
            for stmt in &func.body {
                match stmt {
                    Statement::StructDef { name, .. } | Statement::TraitDef { name, .. } => {
                        self.declared_kinds.insert(name.clone());
                    }
                    _ => {}
                }
            }
        }
    }

    fn collect_definitions(&mut self, program: &Program) -> Result<()> {
        self.collect_declared_kinds(program);
        let functions = functions_by_name(program);
        for (_, func) in &functions {
            for stmt in &func.body {
                if let Statement::StructDef { name, fields, .. } = stmt {
                    let mut field_map = HashMap::new();
                    for (f_name, f_cast_type) in fields {
                        field_map.insert(f_name.clone(), self.parse_cast_type(f_cast_type)?);
                    }
                    self.structs.insert(name.clone(), field_map);
                }
                // Pre-collect top-level function signatures if we had them outside program.functions
                // For now, program.functions is the source.
            }
        }

        for &(name, func) in &functions {
            let mut arg_types = Vec::new();
            for (_name, cast_type) in &func.params {
                arg_types.push(self.parse_cast_type(cast_type)?);
            }
            // Start with placeholder return types, infer in a second pass.
            self.functions.insert(name.clone(), (arg_types, Type::Null));
        }

        // Return-type inference order matters: a caller inferred before its
        // callee sees the callee's placeholder Null type. Build the call
        // graph, condense it into strongly-connected components (Tarjan),
        // and infer in reverse topological order so every callee's return
        // type is final before its callers run. A non-recursive function
        // needs exactly one inference walk; only genuinely recursive SCCs
        // iterate to a fixed point, scoped to their own members. (The
        // previous whole-program fixed point was capped at 10 iterations,
        // so a call chain deeper than ~12 functions could nondeterministically
        // fail to converge depending on HashMap order.)
        let names: Vec<&String> = functions.iter().map(|&(name, _)| name).collect();
        let index_of: HashMap<&str, usize> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), i))
            .collect();
        let mut edges: Vec<Vec<usize>> = vec![Vec::new(); names.len()];
        for (i, name) in names.iter().enumerate() {
            let mut callees = Vec::new();
            collect_called_functions(&program.functions[*name].body, &mut callees);
            for callee in callees {
                if let Some(&j) = index_of.get(callee)
                    && !edges[i].contains(&j)
                {
                    edges[i].push(j);
                }
            }
        }

        for scc in tarjan_sccs(&edges) {
            if scc.len() == 1 && !edges[scc[0]].contains(&scc[0]) {
                // Non-recursive: every callee is already final, so a single
                // walk is authoritative — errors surface here.
                let name = names[scc[0]].as_str();
                let inferred = self
                    .infer_function_return_type(&program.functions[name])
                    .map_err(|e| in_source_file(e, &program.functions[name]))?;
                if let Some((_, ret)) = self.functions.get_mut(name) {
                    *ret = inferred;
                }
            } else {
                // Recursive SCC: error-tolerant seed (restoring scope depth
                // on bail), authoritative pass where errors surface, then a
                // fixed point over just these members.
                //
                // Pre-seed members to Any, not the Null placeholder: merge_types
                // absorbs Any into the concrete side (merge(Bool, Any) = Bool),
                // so base-case branches anchor the fixed point. With Null the
                // seed yields Optional(base) and the fixed point can only widen,
                // never narrow — mutual recursion then types as optional<T>
                // forever.
                for &i in &scc {
                    if let Some((_, ret)) = self.functions.get_mut(names[i].as_str()) {
                        *ret = Type::Any;
                    }
                }
                for &i in &scc {
                    let depth = self.scopes.len();
                    match self.infer_function_return_type(&program.functions[names[i].as_str()]) {
                        Ok(inferred) => {
                            if let Some((_, ret)) = self.functions.get_mut(names[i].as_str()) {
                                *ret = inferred;
                            }
                        }
                        Err(_) => self.scopes.truncate(depth),
                    }
                }
                for &i in &scc {
                    let func = &program.functions[names[i].as_str()];
                    let inferred = self
                        .infer_function_return_type(func)
                        .map_err(|e| in_source_file(e, func))?;
                    if let Some((_, ret)) = self.functions.get_mut(names[i].as_str()) {
                        *ret = inferred;
                    }
                }
                for _ in 0..10 {
                    let mut changed = false;
                    for &i in &scc {
                        let depth = self.scopes.len();
                        match self.infer_function_return_type(&program.functions[names[i].as_str()])
                        {
                            Ok(inferred) => {
                                if let Some((_, ret)) = self.functions.get_mut(names[i].as_str())
                                    && *ret != inferred
                                {
                                    *ret = inferred;
                                    changed = true;
                                }
                            }
                            Err(_) => self.scopes.truncate(depth),
                        }
                    }
                    if !changed {
                        break;
                    }
                }
            }
        }

        Ok(())
    }

    fn parse_cast_type(&self, cast_type: &CastType) -> Result<Type> {
        match cast_type {
            CastType::Int => Ok(Type::Int),
            CastType::Float => Ok(Type::Float),
            CastType::Bool => Ok(Type::Bool),
            CastType::String => Ok(Type::String),
            CastType::Null => Ok(Type::Null),
            CastType::Array(inner) => Ok(Type::Array(Box::new(self.parse_cast_type(inner)?))),
            CastType::Tuple(types) => {
                let parsed: Result<Vec<_>> =
                    types.iter().map(|t| self.parse_cast_type(t)).collect();
                Ok(Type::Tuple(parsed?))
            }
            CastType::List(inner) => Ok(Type::List(Box::new(self.parse_cast_type(inner)?))),
            CastType::Vector(inner) => Ok(Type::Vector(Box::new(self.parse_cast_type(inner)?))),
            CastType::Set(inner) => Ok(Type::Set(Box::new(self.parse_cast_type(inner)?))),
            CastType::Map(value) => Ok(Type::Map(
                Box::new(Type::String),
                Box::new(self.parse_cast_type(value)?),
            )),
            CastType::Lambda { params, returns } => {
                let param_types = params
                    .iter()
                    .map(|p| self.parse_cast_type(p))
                    .collect::<Result<Vec<_>>>()?;
                let ret = self.parse_cast_type(returns)?;
                Ok(Type::Function(param_types, Box::new(ret)))
            }
            CastType::F32 => Ok(Type::Float),
            CastType::BigInt => Ok(Type::Int),
            CastType::Complex => Ok(Type::Float),
            CastType::Tensor(inner) => Ok(Type::Array(Box::new(self.parse_cast_type(inner)?))),
            CastType::Any => Ok(Type::Any),
            CastType::TypeRef(name) | CastType::Struct(name) => {
                if self.structs.contains_key(name) {
                    Ok(Type::Struct(name.to_string()))
                } else if let Some(container) = (!self.declared_kinds.contains(name))
                    .then(|| crate::types::bare_container(name))
                    .flatten()
                {
                    // `cells: Array` (#504): a bare container name, element
                    // type `Any`. Only when no declared kind has the name.
                    self.parse_cast_type(&container)
                } else {
                    bail!("Unknown type: {}", name)
                }
            }
        }
    }

    /// Python scopes a name to its function (or module), not to the block that
    /// assigns it. In a body the Python walker marked `scope: "python"`, every
    /// name assigned at any depth is known in the whole body, at unknown type;
    /// a read before the assignment has run fails at run time (#719). `meta` is
    /// the function's or lambda's own; its `nonlocal` names are not its locals.
    fn declare_python_locals(
        &mut self,
        meta: &HashMap<String, serde_json::Value>,
        body: &[Statement],
    ) {
        if meta.get("scope").and_then(|s| s.as_str()) != Some("python") {
            return;
        }
        let mut names = Vec::new();
        assigned_names(body, &mut names);
        let nonlocals = meta.get("nonlocal").and_then(|n| n.as_array());
        for name in names {
            if !nonlocals.is_some_and(|ns| ns.iter().any(|n| n.as_str() == Some(name))) {
                self.define_var(name, Type::Any);
            }
        }
    }

    fn check_function(&mut self, func: &Function) -> Result<()> {
        self.enter_scope();
        self.declare_python_locals(&func.meta, &func.body);
        // Add params to scope
        for (param_name, cast_type) in &func.params {
            let ty = self.parse_cast_type(cast_type)?;
            self.define_var(param_name, ty);
        }

        for stmt in &func.body {
            self.check_stmt(stmt)?;
        }

        self.exit_scope();
        Ok(())
    }

    fn check_stmt(&mut self, stmt: &Statement) -> Result<()> {
        self.check_stmt_inner(stmt)
            .map_err(|e| locate(e, statement_meta(stmt)))
    }

    fn check_stmt_inner(&mut self, stmt: &Statement) -> Result<()> {
        match stmt {
            Statement::VarDecl {
                name,
                value,
                type_hint,
                ..
            } => {
                if matches!(value, Expression::Lambda { .. }) {
                    self.define_var(name, Type::Any);
                }
                let expr_type = self.check_expr(value)?;
                if *type_hint != CastType::Any {
                    let hinted_type = self.parse_cast_type(type_hint)?;
                    if !self.is_assignable(&hinted_type, &expr_type) {
                        bail!(
                            "Type mismatch for variable '{}': expected {}, found {}",
                            name,
                            hinted_type,
                            expr_type
                        );
                    }
                }
                self.define_var(name, expr_type);
            }
            Statement::If {
                condition,
                then_body,
                else_body,
                ..
            } => {
                let cond_type = self.check_expr(condition)?;
                check_condition("If", &cond_type)?;
                // Null-narrowing (CRUSH-346): inside `if x != null { … }` a
                // variable of an inferred-optional type is the unwrapped value;
                // `x == null` mirrors the narrowing into the else branch. Each
                // branch gets its OWN scratch scope, so the then-branch's
                // narrowing can never be visible while the else body is
                // checked (and vice versa), and neither outlives the branch.
                let then_narrow = self.null_narrowing(condition, true);
                let else_narrow = self.null_narrowing(condition, false);
                self.enter_scope();
                if let Some((name, ty)) = &then_narrow {
                    self.define_var(name, ty.clone());
                }
                let then_result = self.check_block(then_body);
                self.exit_scope();

                let else_result = match else_body {
                    Some(eb) => {
                        self.enter_scope();
                        if let Some((name, ty)) = &else_narrow {
                            self.define_var(name, ty.clone());
                        }
                        let result = self.check_block(eb);
                        self.exit_scope();
                        result
                    }
                    None => Ok(()),
                };
                then_result?;
                else_result?;
            }
            Statement::While {
                condition, body, ..
            } => {
                let cond_type = self.check_expr(condition)?;
                check_condition("While", &cond_type)?;
                self.check_block(body)?;
            }
            Statement::For {
                variable,
                iterable,
                body,
                ..
            } => {
                let item_type = self.iterable_item_type(iterable)?;
                self.enter_scope();
                self.define_var(variable, item_type);
                let result = body.iter().try_for_each(|stmt| self.check_stmt(stmt));
                self.exit_scope();
                result?;
            }
            Statement::ExprStmt { expr, .. } => {
                self.check_expr(expr)?;
            }
            Statement::Return {
                value: Some(expr), ..
            } => {
                self.check_expr(expr)?;
            }
            Statement::Return { value: None, .. } => {}
            Statement::StructDef { .. } => {} // Already handled in Pass 1
            Statement::LangBlock { meta, .. } => {
                // A polyglot block's own body is opaque to Crush's checker
                // (it's a different language's source text), but if a
                // free-variable analysis pass (crush-lang-sdk::compile, for
                // @python blocks) determined output variables and
                // recorded them in meta["polyglot_outputs"], those names are
                // real and must be declared here — otherwise every read of
                // them later in the same scope reports as undefined, even
                // though the compiler emits a `store` into exactly those
                // names right after `exec_lang`.
                for output_var in polyglot_outputs(meta) {
                    self.define_var(&output_var, Type::Any);
                }
            }
            Statement::Assign { value, .. } => {
                // Same posture as the return-type inference walk: the value
                // expression must type-check; the target's type is not
                // re-inferred (reassignment widening is a separate decision).
                self.check_expr(value)?;
            }
            Statement::Export { value, .. } => {
                self.check_expr(value)?;
            }
            Statement::Throw { value, .. } => {
                self.check_expr(value)?;
            }
            Statement::TryCatch {
                body, error_var, handler, ..
            } => {
                self.check_block(body)?;
                self.enter_scope();
                self.define_var(error_var, Type::Any);
                let result = self.check_block(handler);
                self.exit_scope();
                result?;
            }
            Statement::SetField { target, value, .. } => {
                self.check_expr(target)?;
                self.check_expr(value)?;
            }
            Statement::DomMutate {
                target,
                value,
                value2,
                ..
            } => {
                self.check_expr(target)?;
                if let Some(v) = value {
                    self.check_expr(v)?;
                }
                if let Some(v) = value2 {
                    self.check_expr(v)?;
                }
            }
            Statement::DomEventListener { target, callback, .. } => {
                self.check_expr(target)?;
                self.check_expr(callback)?;
            }
            // Nested function bodies compile as their own functions, but the
            // checker's return-type inference covers `program.functions` only;
            // checking them here without that plumbing would produce false
            // positives. Deferred explicitly (ruling 28 follow-up), not
            // silently.
            Statement::FunctionDef { .. } => {}
            // `impl` / `trait` methods are lowered into `program.functions` by
            // `cosm_lower` before the checker runs (and `check` re-lowers a
            // freshly parsed program), so the checker never sees these nodes
            // post-lower.
            Statement::ImplBlock { .. } | Statement::TraitDef { .. } => {}
            // Unsupported import forms are refused before checking
            // (`refuse_unsupported_imports`); a resolved import carries no
            // expression to check.
            Statement::Import { .. } => {}
            // Pure control flow: nothing to type-check.
            Statement::Break { .. } | Statement::Continue { .. } => {}
            // AI statement bodies are provider-side, opaque to the checker
            // like a LangBlock's foreign source.
            Statement::AI(_) => {}
            // Ruling 28 will make `Statement` `#[non_exhaustive]`, so a
            // wildcard must remain — but it must not be silent: name the
            // unhandled kind. Every current variant is named above, so the
            // wildcard is unreachable today (hence the allow); it becomes
            // live the moment a variant is added or the enum goes
            // `#[non_exhaustive]`, which is exactly when it must fire.
            #[allow(unreachable_patterns)]
            other => bail!(
                "Semantic checker has no arm for statement kind: {}",
                statement_kind_name(other)
            ),
        }
        Ok(())
    }

    fn check_block(&mut self, stmts: &[Statement]) -> Result<()> {
        self.enter_scope();
        for stmt in stmts {
            self.check_stmt(stmt)?;
        }
        self.exit_scope();
        Ok(())
    }

    fn check_expr(&mut self, expr: &Expression) -> Result<Type> {
        self.check_expr_inner(expr)
            .map_err(|e| locate(e, expression_meta(expr)))
    }

    fn check_expr_inner(&mut self, expr: &Expression) -> Result<Type> {
        match expr {
            Expression::IntLiteral { .. } => Ok(Type::Int),
            Expression::FloatLiteral { .. } => Ok(Type::Float),
            Expression::StringLiteral { .. } => Ok(Type::String),
            Expression::BoolLiteral { .. } => Ok(Type::Bool),
            Expression::NullLiteral { .. } => Ok(Type::Null),
            Expression::Var { name, meta } => match self.resolve_var(name) {
                Some(ty) => Ok(ty),
                // A function's name used as a value (CRUSH-251), unless it is
                // a module's builtin probe (CRUSH-802).
                None if self.functions.contains_key(name)
                    && !meta.contains_key(crate::import_system::BUILTIN_PROBE_META) =>
                {
                    Ok(Type::Any)
                }
                // A built-in has no function value (#257): say so, with the
                // lambda that gives it one, instead of "Undefined variable".
                None => match crate::walker_intrinsics::builtin(name) {
                    Some(b) => {
                        let params = ["x", "y", "z"][..b.min_args.clamp(1, 3)].join(", ");
                        Err(anyhow::anyhow!(
                            "`{name}` is a built-in, not a function value; wrap it in a lambda: `|{params}| {name}({params})`"
                        ))
                    }
                    None => Err(anyhow::anyhow!("Undefined variable: {}", name)),
                },
            },
            Expression::BinaryOp {
                operator,
                left,
                right,
                ..
            } => {
                let l_type = self.check_expr(left)?;
                let r_type = self.check_expr(right)?;
                match operator.as_str() {
                    "+" => {
                        if l_type == Type::String && r_type == Type::String {
                            Ok(Type::String)
                        } else if self.is_numeric(&l_type) && self.is_numeric(&r_type) {
                            Ok(self.numeric_result_type(&l_type, &r_type))
                        } else if l_type == Type::String || r_type == Type::String {
                            Ok(Type::String)
                        } else if let (Type::Array(l), Type::Array(r)) = (&l_type, &r_type) {
                            // Array concatenation: a new array, a's elements
                            // then b's (#75, CRUSH-135).
                            let elem = self.merge_types(l, r).unwrap_or(Type::Any);
                            Ok(Type::Array(Box::new(elem)))
                        } else if l_type == Type::Any || r_type == Type::Any {
                            Ok(Type::Any)
                        } else if l_type == Type::Null || r_type == Type::Null {
                            // During return-type inference, a `Null` type means "not yet
                            // inferred" (placeholder for recursive/forward calls). Allow the
                            // fixed-point iteration to converge by returning the non-null type
                            // when one side is known and the other is Null, or Any when both
                            // are Null.
                            Ok(if l_type == Type::Null && r_type == Type::Null {
                                Type::Any
                            } else if l_type == Type::Null {
                                r_type
                            } else {
                                l_type
                            })
                        } else {
                            bail!("Invalid binary op + for types {} and {}", l_type, r_type)
                        }
                    }
                    "-" | "*" | "/" | "%" => {
                        if self.is_numeric(&l_type) && self.is_numeric(&r_type) {
                            Ok(self.numeric_result_type(&l_type, &r_type))
                        } else if l_type == Type::Any || r_type == Type::Any {
                            Ok(Type::Any)
                        } else if l_type == Type::Null || r_type == Type::Null {
                            // Lenient Null handling during return-type inference.
                            Ok(if l_type == Type::Null && r_type == Type::Null {
                                Type::Any
                            } else if l_type == Type::Null {
                                r_type
                            } else {
                                l_type
                            })
                        } else {
                            bail!(
                                "Invalid binary op {} for types {} and {}",
                                operator,
                                l_type,
                                r_type
                            )
                        }
                    }
                    "==" | "!=" | "<" | ">" | "<=" | ">=" => {
                        // `null` compares against an optional: an inferred-nullable
                        // value's natural presence test is `x != null` (CRUSH-346).
                        // A map takes the same test (#714). Ordering against
                        // `null` stays refused.
                        let nullable = |t: &Type| matches!(t, Type::Optional(_) | Type::Map(_, _));
                        let presence_test = matches!(operator.as_str(), "==" | "!=")
                            && ((l_type == Type::Null && nullable(&r_type))
                                || (r_type == Type::Null && nullable(&l_type)));
                        if l_type == r_type
                            || (self.is_numeric(&l_type) && self.is_numeric(&r_type))
                            || l_type == Type::Any
                            || r_type == Type::Any
                            || presence_test
                        {
                            Ok(Type::Bool)
                        } else {
                            bail!("Cannot compare types {} and {}", l_type, r_type)
                        }
                    }
                    "&&" | "||" => {
                        if (l_type == Type::Bool && r_type == Type::Bool)
                            || l_type == Type::Any
                            || r_type == Type::Any
                        {
                            Ok(Type::Bool)
                        } else {
                            bail!(
                                "Logical operator {} requires bool operands, found {} and {}",
                                operator,
                                l_type,
                                r_type
                            )
                        }
                    }
                    // Python's words. They yield an operand there but a bool once
                    // compiled, so unlike `&&`/`||` an `Any` operand is refused:
                    // it could be a non-bool that would silently become one.
                    "and" | "or" => {
                        if l_type == Type::Bool && r_type == Type::Bool {
                            Ok(Type::Bool)
                        } else {
                            bail!(
                                "Logical operator {} requires bool operands, found {} and {}",
                                operator,
                                l_type,
                                r_type
                            )
                        }
                    }
                    // Exact for int ** non-negative int, float otherwise, so an
                    // int result type can't be promised.
                    "**" => {
                        if l_type == Type::Float || r_type == Type::Float {
                            Ok(Type::Float)
                        } else if (self.is_numeric(&l_type) || l_type == Type::Any)
                            && (self.is_numeric(&r_type) || r_type == Type::Any)
                        {
                            Ok(Type::Any)
                        } else {
                            bail!("Invalid binary op ** for types {} and {}", l_type, r_type)
                        }
                    }
                    // Bitwise (#425, ruling H1): Int operands only. An `Any`
                    // operand is left to the runtime check (TypeError).
                    "&" | "|" | "^" | "<<" | ">>" => {
                        let int_or_any = |t: &Type| *t == Type::Int || *t == Type::Any;
                        if int_or_any(&l_type) && int_or_any(&r_type) {
                            Ok(Type::Int)
                        } else {
                            bail!(
                                "Invalid binary op {} for types {} and {}: bitwise operators take int operands",
                                operator,
                                l_type,
                                r_type
                            )
                        }
                    }
                    // JS's unsigned shift has no i64 meaning; matrix `@` has no
                    // runtime here. Both stay refused, by name (#425).
                    ">>>" | "@" => bail!("Unsupported operator: {} (#425)", operator),
                    _ => bail!("Unknown operator: {}", operator),
                }
            }
            Expression::Call {
                function,
                args,
                meta,
            } => {
                if function == "len"
                    && meta
                        .get("rust_value_method")
                        .and_then(serde_json::Value::as_str)
                        == Some("len")
                {
                    if args.len() != 1 {
                        bail!("Rust len method expects exactly 1 argument");
                    }
                    self.check_expr(&args[0])?;
                    return Ok(Type::Int);
                }
                let source_global = meta.get("rust_source_call")
                    == Some(&serde_json::Value::Bool(true))
                    && self.functions.contains_key(function);
                if let Some(intrinsic) =
                    crate::walker_intrinsics::lookup(function).filter(|_| !source_global)
                {
                    intrinsic.validate(function, args)?;
                    if function == "__crush_apply__" {
                        let callee_type = self.check_expr(&args[0])?;
                        if !matches!(callee_type, Type::Function(_, _) | Type::Any) {
                            bail!("__crush_apply__ callee must be a function value");
                        }
                        let args_type = self.check_expr(&args[1])?;
                        if !matches!(args_type, Type::Array(_) | Type::Any) {
                            bail!("__crush_apply__ arguments must be an array");
                        }
                        return Ok(Type::Any);
                    }
                    // Assignment's first argument names a destination. It is
                    // not a load; Python's named-expression can bind a new name.
                    if function == "__crush_assign__" {
                        let ty = self.check_expr(&args[1])?;
                        if let Expression::Var { name, .. } = &args[0]
                            && self.resolve_var(name).is_none()
                        {
                            self.define_var(name, ty);
                        }
                        return Ok(Type::Null);
                    }
                    let types = args
                        .iter()
                        .map(|arg| self.check_expr(arg))
                        .collect::<Result<Vec<_>>>()?;
                    use crate::walker_intrinsics::ResultType;
                    return Ok(match intrinsic.result {
                        ResultType::Null => Type::Null,
                        ResultType::Bool => Type::Bool,
                        ResultType::First => types[0].clone(),
                        ResultType::Branches => {
                            self.merge_types(&types[1], &types[2]).unwrap_or(Type::Any)
                        }
                        ResultType::Any => Type::Any,
                        ResultType::Int => {
                            if !matches!(types[0], Type::Int | Type::Any) {
                                bail!("{function} requires an integer operand");
                            }
                            Type::Int
                        }
                    });
                }
                // A module's builtin probe call is never another file's
                // function of the same name (CRUSH-802).
                let builtin_probe = meta.contains_key(crate::import_system::BUILTIN_PROBE_META);
                // A local or parameter of the name is what gets called, as the
                // compiler does: never a function of the merged program, which
                // may be another file's (#807).
                let bound = !source_global && self.resolve_var(function).is_some();
                let func_type = if let Some((arg_types, ret_type)) = self
                    .functions
                    .get(function)
                    .filter(|_| !builtin_probe && !bound)
                    .cloned()
                {
                    Some((arg_types, ret_type))
                } else if let Some(Type::Function(arg_types, ret_type)) = self.resolve_var(function)
                {
                    Some((arg_types, *ret_type))
                } else {
                    None
                };

                if let Some((arg_types, ret_type)) = func_type {
                    if args.len() != arg_types.len() {
                        bail!(
                            "Function '{}' expects {} arguments, found {}",
                            function,
                            arg_types.len(),
                            args.len()
                        );
                    }
                    for (i, arg) in args.iter().enumerate() {
                        let actual_type = self.check_expr(arg)?;
                        if !self.is_assignable(&arg_types[i], &actual_type) {
                            bail!(
                                "Argument {} to '{}' has wrong type: expected {}, found {}",
                                i,
                                function,
                                arg_types[i],
                                actual_type
                            );
                        }
                    }
                    Ok(ret_type)
                } else if self.resolve_var(function).is_some() {
                    // A variable holding a function value (CRUSH-251). Its
                    // static type isn't reliable here (a function returning a
                    // lambda infers as null; a variable keeps its first type
                    // after reassignment), so a non-function is caught at run
                    // time: "<type> is not callable".
                    for arg in args {
                        self.check_expr(arg)?;
                    }
                    Ok(Type::Any)
                } else if let Some(builtin) = crate::walker_intrinsics::builtin(function) {
                    // A name `Compiler::compile_call` lowers inline (CRUSH-111).
                    // Declared functions and variables were tried first, so they
                    // still shadow it; the argument types themselves are the
                    // compiler's business, not the checker's.
                    builtin.check_arity(args.len())?;
                    for arg in args {
                        self.check_expr(arg)?;
                    }
                    use crate::walker_intrinsics::BuiltinRet;
                    Ok(match builtin.ret {
                        BuiltinRet::Null => Type::Null,
                        BuiltinRet::Bool => Type::Bool,
                        BuiltinRet::Int => Type::Int,
                        BuiltinRet::Str => Type::String,
                        BuiltinRet::Any => Type::Any,
                        BuiltinRet::ArrayAny => Type::Array(Box::new(Type::Any)),
                        BuiltinRet::ArrayInt => Type::Array(Box::new(Type::Int)),
                        BuiltinRet::ArrayStr => Type::Array(Box::new(Type::String)),
                    })
                } else if let Some((receiver, _method)) = function.split_once('.') {
                    // `obj.method(args)` — the compiler lowers this shape as
                    // `load obj` + `cap_call method` (CRUSH-111). For a receiver
                    // the walker generated itself, the name cannot be a source
                    // typo, so accept it and let the runtime resolve the method.
                    if crate::walker_intrinsics::is_generated_receiver(receiver) {
                        if self.resolve_var(receiver).is_none() {
                            bail!("Undefined variable: {}", receiver);
                        }
                        for arg in args {
                            self.check_expr(arg)?;
                        }
                        Ok(Type::Any)
                    } else {
                        bail!("Undefined function: {}", function)
                    }
                } else {
                    bail!("Undefined function: {}", function)
                }
            }
            Expression::ArrayLiteral { elements, .. } => {
                if elements.is_empty() {
                    return Ok(Type::Array(Box::new(Type::Any)));
                }
                // Uniform literals keep their element type; mixed ones are
                // `array<any>`, like map values (#75, CRUSH-135).
                let mut current = self.check_expr(&elements[0])?;
                for elem in elements.iter().skip(1) {
                    let elem_ty = self.check_expr(elem)?;
                    current = self.merge_types(&current, &elem_ty).unwrap_or(Type::Any);
                }
                Ok(Type::Array(Box::new(current)))
            }
            Expression::Range { start, end, .. } => {
                self.check_expr(start)?;
                self.check_expr(end)?;
                Ok(Type::Array(Box::new(Type::Int)))
            }
            Expression::Lambda { params, body, meta } => {
                self.enter_scope();
                self.declare_python_locals(meta, body);
                let result = (|| {
                    let mut param_types = Vec::new();
                    for (name, ty) in params {
                        let ty = self.parse_cast_type(ty)?;
                        self.define_var(name, ty.clone());
                        param_types.push(ty);
                    }
                    let mut returns = Vec::new();
                    self.collect_return_types_in_order(body, &mut returns)?;
                    for stmt in body {
                        self.check_stmt(stmt)?;
                    }
                    let ret = returns
                        .into_iter()
                        .reduce(|left, right| self.merge_types(&left, &right).unwrap_or(Type::Any))
                        .unwrap_or(Type::Null);
                    Ok(Type::Function(param_types, Box::new(ret)))
                })();
                self.exit_scope();
                result
            }
            Expression::ObjectLiteral { properties, .. } => {
                // Object literals are used for dynamic JSON construction; allow mixed types.
                for (_, value) in properties {
                    self.check_expr(value)?;
                }
                Ok(Type::Map(Box::new(Type::String), Box::new(Type::Any)))
            }
            Expression::NewStruct { name, .. } => {
                if self.structs.contains_key(name) {
                    Ok(Type::Struct(name.clone()))
                } else {
                    bail!("Unknown struct: {}", name)
                }
            }
            Expression::GetField { target, field, .. } => {
                let target_type = self.check_expr(target)?;
                if let Type::Struct(struct_name) = target_type {
                    if let Some(f_map) = self.structs.get(&struct_name) {
                        if let Some(f_type) = f_map.get(field) {
                            Ok(f_type.clone())
                        } else {
                            bail!("Struct '{}' has no field '{}'", struct_name, field)
                        }
                    } else {
                        bail!(
                            "Inconsistent state: Struct '{}' not found in definitions",
                            struct_name
                        )
                    }
                } else if matches!(target_type, Type::Map(_, _) | Type::Any) {
                    // Maps, and values whose type isn't known statically
                    // (untyped params, `m.outer.inner`), are looked up at run
                    // time; a missing key is `null`, as every VM's GET_FIELD
                    // already does (#74/#77, CRUSH-134).
                    Ok(Type::Any)
                } else {
                    bail!(
                        "Cannot access field '{}' on non-struct type {}",
                        field,
                        target_type
                    )
                }
            }
            Expression::CapabilityCall { name, args, meta } => {
                // crush-ast#630: a name in a pure stdlib module that the
                // stdlib does not provide is a typo, not a capability. The
                // capability message it used to get ("not available in this
                // host", "add it to [capabilities]") sent authors after a
                // grant that does not exist. Names the walkers resolved
                // themselves and names the program declares stay host calls.
                let walker_resolved = meta
                    .get("resolved_capability")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false);
                if !walker_resolved
                    && !self.declared_capabilities.contains(name)
                    && let Some(message) = crate::stdlib_names::unknown_function(name)
                {
                    bail!("{message}");
                }
                // Type-check argument expressions
                for arg in args {
                    self.check_expr(arg)?;
                }
                Ok(self.capability_return_type(name))
            }
            Expression::MethodCall { target, args, .. } => {
                self.check_expr(target)?;
                for arg in args {
                    self.check_expr(arg)?;
                }
                Ok(Type::Any)
            }
            Expression::CallValue { callee, args, .. } => {
                // CRUSH-363: the callee's value is called at run time. Its
                // static type isn't reliable here (an indexed map field, a
                // call result); a non-function is caught at run time:
                // "<type> is not callable".
                self.check_expr(callee)?;
                for arg in args {
                    self.check_expr(arg)?;
                }
                Ok(Type::Any)
            }
            // `!x` is always a bool (the VM negates truthiness, so the operand
            // may be anything); `-x` keeps a numeric operand's type. Falling
            // through to `Any` made `if !is_digit(c)` a type error once
            // CRUSH-128 let `!` apply to calls.
            Expression::UnaryOp {
                operator, operand, ..
            } => {
                let operand_type = self.check_expr(operand)?;
                Ok(match (operator.as_str(), operand_type) {
                    ("!", _) => Type::Bool,
                    ("-", t @ (Type::Int | Type::Float)) => t,
                    // Bitwise NOT (#425): Int only; `Any` is checked at runtime.
                    ("~", Type::Int | Type::Any) => Type::Int,
                    ("~", other) => {
                        bail!(
                            "Invalid unary op ~ for type {other}: bitwise operators take int operands"
                        )
                    }
                    _ => Type::Any,
                })
            }
            _ => Ok(Type::Any), // Default for complex expressions (capabilities, index, etc.)
        }
    }

    /// Bind loop variables to the element (or map key) type.
    fn iterable_item_type(&mut self, iterable: &Expression) -> Result<Type> {
        Ok(match self.check_expr(iterable)? {
            Type::Array(item) | Type::List(item) | Type::Vector(item) | Type::Set(item) => *item,
            Type::Map(key, _) => *key,
            // Structs currently use the VM's map representation, so the
            // existing loop lowering visits their field names.
            Type::String | Type::Struct(_) => Type::String,
            Type::Any | Type::Optional(_) | Type::Tuple(_) => Type::Any,
            other => bail!("For requires an iterable, found {other}"),
        })
    }

    /// Return the known return type for a built-in capability name
    fn capability_return_type(&self, name: &str) -> Type {
        match name {
            "io.print" | "array.push" => Type::Null,
            "math.random" => Type::Float,
            "math.random_int" | "math.seed" | "conv.ord" => Type::Int,
            "conv.chr" => Type::String,
            "arr_slice" => Type::Array(Box::new(Type::Any)),
            "str.contains" => Type::Bool,
            "str.split" => Type::Array(Box::new(Type::String)),
            "str.replace" | "str.join" | "type_of" => Type::String,
            "str.len" | "len" => Type::Int,
            _ => Type::Any,
        }
    }

    fn enter_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn exit_scope(&mut self) {
        self.scopes.pop();
    }

    fn define_var(&mut self, name: &str, ty: Type) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), ty);
        }
    }

    fn resolve_var(&self, name: &str) -> Option<Type> {
        for scope in self.scopes.iter().rev() {
            if let Some(ty) = scope.get(name) {
                return Some(ty.clone());
            }
        }
        None
    }

    /// Null-narrowing for `if` conditions (CRUSH-346): for `x == null` /
    /// `x != null` (either operand order) where `x` resolves to `Optional(T)`,
    /// return `(x, T)` for the branch in which `x` is known to be non-null —
    /// the `then` branch of `!=`, the `else` branch of `==`.
    fn null_narrowing(&self, condition: &Expression, then_branch: bool) -> Option<(String, Type)> {
        let Expression::BinaryOp {
            operator,
            left,
            right,
            ..
        } = condition
        else {
            return None;
        };
        if operator != "==" && operator != "!=" {
            return None;
        }
        let var_name = match (left.as_ref(), right.as_ref()) {
            (Expression::Var { name, .. }, Expression::NullLiteral { .. })
            | (Expression::NullLiteral { .. }, Expression::Var { name, .. }) => name,
            _ => return None,
        };
        let Type::Optional(inner) = self.resolve_var(var_name)? else {
            return None;
        };
        let non_null_branch = operator == "!=";
        if non_null_branch == then_branch {
            Some((var_name.clone(), (*inner).clone()))
        } else {
            None
        }
    }

    fn is_numeric(&self, ty: &Type) -> bool {
        matches!(ty, Type::Int | Type::Float)
    }

    fn numeric_result_type(&self, left: &Type, right: &Type) -> Type {
        if left == &Type::Float || right == &Type::Float {
            Type::Float
        } else {
            Type::Int
        }
    }

    fn is_assignable(&self, expected: &Type, actual: &Type) -> bool {
        if expected == &Type::Any || actual == &Type::Any {
            return true;
        }
        if expected == actual {
            return true;
        }
        match (expected, actual) {
            // A bare container annotation (`Array`, `List`, `Set`, `Map`, #504)
            // has an `Any` element type: any element type fits. Crush has one
            // sequence value (what `[..]` makes), so a `List` takes it too.
            (Type::Array(e), Type::Array(_))
            | (Type::List(e), Type::List(_) | Type::Array(_))
            | (Type::Set(e), Type::Set(_))
                if **e == Type::Any =>
            {
                true
            }
            (Type::Map(_, v), Type::Map(_, _)) if **v == Type::Any => true,
            (Type::Float, Type::Int) => true,
            (Type::Optional(_), Type::Null) => true,
            (Type::Optional(inner), other) => self.is_assignable(inner, other),
            _ => false,
        }
    }

    fn merge_types(&self, a: &Type, b: &Type) -> Option<Type> {
        if a == b {
            return Some(a.clone());
        }
        match (a, b) {
            (Type::Int, Type::Float) | (Type::Float, Type::Int) => Some(Type::Float),
            (Type::Optional(inner), Type::Null) | (Type::Null, Type::Optional(inner)) => {
                Some(Type::Optional(inner.clone()))
            }
            (Type::Optional(inner), other) | (other, Type::Optional(inner)) => self
                .merge_types(inner, other)
                .map(|merged| Type::Optional(Box::new(merged))),
            (Type::Null, other) | (other, Type::Null) => {
                Some(Type::Optional(Box::new(other.clone())))
            }
            // Any is compatible with everything — merge to the concrete type
            // (or keep Any if both are Any, already handled by the top eq check).
            (Type::Any, concrete) | (concrete, Type::Any) => Some(concrete.clone()),
            _ => None,
        }
    }

    fn infer_function_return_type(&mut self, func: &Function) -> Result<Type> {
        self.enter_scope();
        self.declare_python_locals(&func.meta, &func.body);
        for (param_name, cast_type) in &func.params {
            let ty = self.parse_cast_type(cast_type)?;
            self.define_var(param_name, ty);
        }

        let mut return_types = Vec::new();
        self.collect_return_types_in_order(&func.body, &mut return_types)?;
        self.exit_scope();

        if return_types.is_empty() {
            return Ok(Type::Null);
        }

        let mut current = return_types[0].clone();
        for ty in return_types.iter().skip(1) {
            current = self.merge_types(&current, ty).ok_or_else(|| {
                anyhow::anyhow!("Conflicting return types: {} and {}", current, ty)
            })?;
        }
        Ok(current)
    }

    fn collect_return_types_in_order(
        &mut self,
        stmts: &[Statement],
        out: &mut Vec<Type>,
    ) -> Result<()> {
        for stmt in stmts {
            match stmt {
                Statement::VarDecl { name, value, .. } => {
                    if matches!(value, Expression::Lambda { .. }) {
                        self.define_var(name, Type::Any);
                    }
                    let ty = self.check_expr(value)?;
                    self.define_var(name, ty);
                }
                Statement::Assign {
                    target: _, value, ..
                } => {
                    self.check_expr(value)?;
                    // In a stricter lang we'd check if target is defined and matches ty.
                }
                Statement::ExprStmt { expr, .. } => {
                    self.check_expr(expr)?;
                }
                Statement::Return { value, .. } => {
                    let ty = match value {
                        Some(expr) => self.check_expr(expr)?,
                        None => Type::Null,
                    };
                    out.push(ty);
                }
                Statement::If {
                    condition,
                    then_body,
                    else_body,
                    ..
                } => {
                    let cond_type = self.check_expr(condition)?;
                    check_condition("If", &cond_type)?;
                    // Same null-narrowing as the `check_stmt` arm (CRUSH-346):
                    // this inference walk also type-checks expressions, so an
                    // `x != null` branch must see `x` unwrapped here too.
                    let then_narrow = self.null_narrowing(condition, true);
                    let else_narrow = self.null_narrowing(condition, false);
                    self.enter_scope();
                    if let Some((name, ty)) = &then_narrow {
                        self.define_var(name, ty.clone());
                    }
                    self.collect_return_types_in_order(then_body, out)?;
                    self.exit_scope();
                    if let Some(else_body) = else_body {
                        self.enter_scope();
                        if let Some((name, ty)) = &else_narrow {
                            self.define_var(name, ty.clone());
                        }
                        self.collect_return_types_in_order(else_body, out)?;
                        self.exit_scope();
                    }
                }
                Statement::While {
                    condition, body, ..
                } => {
                    let cond_type = self.check_expr(condition)?;
                    check_condition("While", &cond_type)?;
                    self.enter_scope();
                    self.collect_return_types_in_order(body, out)?;
                    self.exit_scope();
                }
                Statement::For {
                    variable,
                    iterable,
                    body,
                    ..
                } => {
                    let item_type = self.iterable_item_type(iterable)?;
                    self.enter_scope();
                    self.define_var(variable, item_type);
                    let result = self.collect_return_types_in_order(body, out);
                    self.exit_scope();
                    result?;
                }
                Statement::TryCatch {
                    body,
                    error_var,
                    handler,
                    ..
                } => {
                    self.enter_scope();
                    self.collect_return_types_in_order(body, out)?;
                    self.exit_scope();
                    self.enter_scope();
                    self.define_var(error_var, Type::Any);
                    self.collect_return_types_in_order(handler, out)?;
                    self.exit_scope();
                }
                Statement::LangBlock { meta, .. } => {
                    // See the matching arm in `check_stmt` for why this is
                    // needed: a polyglot block's marshaled output variables
                    // (meta["polyglot_outputs"]) are real and must be
                    // declared, or any read of them later in this same
                    // return-type-inference walk reports as undefined.
                    for output_var in polyglot_outputs(meta) {
                        self.define_var(&output_var, Type::Any);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// The names `stmts` assigns, at any block depth but not inside a nested
/// function. A `binding: "block"` declaration belongs to its block only.
pub(crate) fn assigned_names<'a>(stmts: &'a [Statement], out: &mut Vec<&'a str>) {
    for stmt in stmts {
        match stmt {
            Statement::VarDecl { name, meta, .. } => {
                if meta.get("binding").and_then(|b| b.as_str()) != Some("block") {
                    out.push(name);
                }
            }
            Statement::Assign { target, .. } => out.push(target),
            Statement::If {
                then_body,
                else_body,
                ..
            } => {
                assigned_names(then_body, out);
                if let Some(else_body) = else_body {
                    assigned_names(else_body, out);
                }
            }
            Statement::While { body, .. } => assigned_names(body, out),
            Statement::For { variable, body, .. } => {
                out.push(variable);
                assigned_names(body, out);
            }
            Statement::TryCatch { body, handler, .. } => {
                assigned_names(body, out);
                assigned_names(handler, out);
            }
            _ => {}
        }
    }
}

/// Collect the names of every function called (by name) anywhere in `stmts`,
/// for call-graph construction. This is a superset of the positions the
/// inference walk actually visits — extra edges only add harmless ordering
/// constraints, whereas a missed edge would let a caller be inferred before
/// its callee. `AI` nodes are skipped because inference skips them too.
fn collect_called_functions<'a>(stmts: &'a [Statement], out: &mut Vec<&'a str>) {
    for stmt in stmts {
        match stmt {
            Statement::VarDecl { value, .. }
            | Statement::Assign { value, .. }
            | Statement::Export { value, .. }
            | Statement::Throw { value, .. } => collect_called_in_expr(value, out),
            Statement::ExprStmt { expr, .. } => collect_called_in_expr(expr, out),
            Statement::If {
                condition,
                then_body,
                else_body,
                ..
            } => {
                collect_called_in_expr(condition, out);
                collect_called_functions(then_body, out);
                if let Some(eb) = else_body {
                    collect_called_functions(eb, out);
                }
            }
            Statement::While {
                condition, body, ..
            } => {
                collect_called_in_expr(condition, out);
                collect_called_functions(body, out);
            }
            Statement::For { iterable, body, .. } => {
                collect_called_in_expr(iterable, out);
                collect_called_functions(body, out);
            }
            Statement::Return { value, .. } => {
                if let Some(expr) = value {
                    collect_called_in_expr(expr, out);
                }
            }
            Statement::TryCatch { body, handler, .. } => {
                collect_called_functions(body, out);
                collect_called_functions(handler, out);
            }
            Statement::FunctionDef { body, .. } => collect_called_functions(body, out),
            Statement::SetField { target, value, .. } => {
                collect_called_in_expr(target, out);
                collect_called_in_expr(value, out);
            }
            Statement::DomMutate {
                target,
                value,
                value2,
                ..
            } => {
                collect_called_in_expr(target, out);
                if let Some(v) = value {
                    collect_called_in_expr(v, out);
                }
                if let Some(v) = value2 {
                    collect_called_in_expr(v, out);
                }
            }
            Statement::DomEventListener {
                target, callback, ..
            } => {
                collect_called_in_expr(target, out);
                collect_called_in_expr(callback, out);
            }
            Statement::ImplBlock { methods, .. } | Statement::TraitDef { methods, .. } => {
                for m in methods {
                    if let Some(body) = &m.body {
                        collect_called_functions(body, out);
                    }
                }
            }
            Statement::LangBlock { .. }
            | Statement::Import { .. }
            | Statement::StructDef { .. }
            | Statement::Break { .. }
            | Statement::Continue { .. }
            | Statement::AI(_) => {}
        }
    }
}

/// `if` / `while` accept a `bool`, or an `any` whose truthiness is decided at
/// run time (null/false/0 are falsy — what every backend's branch already
/// does). A type known not to be `bool`, like `if 5`, is still an error
/// (#74, CRUSH-134).
fn check_condition(kind: &str, cond_type: &Type) -> Result<()> {
    if matches!(cond_type, Type::Bool | Type::Any) {
        Ok(())
    } else {
        bail!("{kind} condition must be bool, found {cond_type}")
    }
}

fn collect_called_in_expr<'a>(expr: &'a Expression, out: &mut Vec<&'a str>) {
    match expr {
        Expression::Call { function, args, .. } | Expression::Spawn { function, args, .. } => {
            out.push(function.as_str());
            for arg in args {
                collect_called_in_expr(arg, out);
            }
        }
        Expression::BinaryOp { left, right, .. } => {
            collect_called_in_expr(left, out);
            collect_called_in_expr(right, out);
        }
        Expression::UnaryOp { operand, .. } => collect_called_in_expr(operand, out),
        Expression::CapabilityCall { args, .. }
        | Expression::VectorMath { args, .. }
        | Expression::Construct { args, .. } => {
            for arg in args {
                collect_called_in_expr(arg, out);
            }
        }
        Expression::MethodCall { target, args, .. } => {
            collect_called_in_expr(target, out);
            for arg in args {
                collect_called_in_expr(arg, out);
            }
        }
        Expression::CallValue { callee, args, .. } => {
            collect_called_in_expr(callee, out);
            for arg in args {
                collect_called_in_expr(arg, out);
            }
        }
        Expression::Pipeline { segments, .. }
        | Expression::ArrayLiteral {
            elements: segments, ..
        }
        | Expression::TupleLiteral {
            elements: segments, ..
        }
        | Expression::ListLiteral {
            elements: segments, ..
        }
        | Expression::VectorLiteral {
            elements: segments, ..
        }
        | Expression::SetLiteral {
            elements: segments, ..
        } => {
            for seg in segments {
                collect_called_in_expr(seg, out);
            }
        }
        Expression::Lambda { body, .. } | Expression::Scope { body, .. } => {
            collect_called_functions(body, out)
        }
        Expression::GetField { target, .. } => collect_called_in_expr(target, out),
        Expression::Range { start, end, .. } => {
            collect_called_in_expr(start, out);
            collect_called_in_expr(end, out);
        }
        Expression::Await { expression, .. } => collect_called_in_expr(expression, out),
        Expression::ObjectLiteral { properties, .. } => {
            for (_, value) in properties {
                collect_called_in_expr(value, out);
            }
        }
        Expression::Index { target, index, .. } => {
            collect_called_in_expr(target, out);
            collect_called_in_expr(index, out);
        }
        Expression::DomQuery { selector, .. } => collect_called_in_expr(selector, out),
        Expression::Match {
            expression, arms, ..
        } => {
            collect_called_in_expr(expression, out);
            for arm in arms {
                collect_called_functions(&arm.body, out);
            }
        }
        Expression::IntLiteral { .. }
        | Expression::FloatLiteral { .. }
        | Expression::StringLiteral { .. }
        | Expression::BoolLiteral { .. }
        | Expression::NullLiteral { .. }
        | Expression::Var { .. }
        | Expression::Yield { .. }
        | Expression::NewStruct { .. }
        | Expression::AI(_) => {}
    }
}

/// Iterative Tarjan SCC. Returns components in reverse topological order of
/// the condensation: with edges pointing caller → callee, every callee's
/// component is emitted before any of its callers'.
fn tarjan_sccs(edges: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const UNVISITED: usize = usize::MAX;
    let n = edges.len();
    let mut index = vec![UNVISITED; n];
    let mut lowlink = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut next_index = 0usize;
    let mut sccs: Vec<Vec<usize>> = Vec::new();
    let mut dfs: Vec<(usize, usize)> = Vec::new(); // (node, next edge offset)

    for start in 0..n {
        if index[start] != UNVISITED {
            continue;
        }
        index[start] = next_index;
        lowlink[start] = next_index;
        next_index += 1;
        stack.push(start);
        on_stack[start] = true;
        dfs.push((start, 0));

        while let Some(&mut (v, ref mut ei)) = dfs.last_mut() {
            if *ei < edges[v].len() {
                let w = edges[v][*ei];
                *ei += 1;
                if index[w] == UNVISITED {
                    index[w] = next_index;
                    lowlink[w] = next_index;
                    next_index += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    dfs.push((w, 0));
                } else if on_stack[w] {
                    lowlink[v] = lowlink[v].min(index[w]);
                }
            } else {
                dfs.pop();
                if let Some(&mut (parent, _)) = dfs.last_mut() {
                    lowlink[parent] = lowlink[parent].min(lowlink[v]);
                }
                if lowlink[v] == index[v] {
                    let mut scc = Vec::new();
                    loop {
                        let w = stack.pop().expect("Tarjan stack cannot underflow");
                        on_stack[w] = false;
                        scc.push(w);
                        if w == v {
                            break;
                        }
                    }
                    sccs.push(scc);
                }
            }
        }
    }
    sccs
}

#[cfg(test)]
mod statement_kind_tests {
    use super::statement_kind_name;
    use crush_cast::Statement;
    use std::collections::HashMap;

    #[test]
    fn kind_name_covers_struct_tuple_and_unit_variants() {
        let try_catch = Statement::TryCatch {
            body: vec![],
            error_var: "e".to_string(),
            handler: vec![],
            meta: HashMap::new(),
        };
        assert_eq!(statement_kind_name(&try_catch), "TryCatch");
        let brk = Statement::Break { meta: Default::default() };
        assert_eq!(statement_kind_name(&brk), "Break");
    }
}

