//! Block scope for native Crush (GitHub issue #634, CRUSH-771).
//!
//! A `let` belongs to the block or closure it is written in: once that ends,
//! the name means what it meant before. The semantic checker works that way,
//! but the engines key a function's locals by name, so an inner `let x` and an
//! outer `x` were one slot, and a `let helper` anywhere in a function made
//! every later `helper(…)` in it a call on that variable.
//!
//! This pass gives such a binding a storage name of its own, the way the Rust
//! walker does for Rust (`crush-lang-rust/src/bindings.rs`, CRUSH-xps-6). Every
//! backend compiles from the renamed program, so none needs to know about
//! scopes. A binding is renamed only when its name also means something else in
//! the same function:
//!
//! - it shadows an outer binding (`let x = 1; if c { let x = 2 }`);
//! - the name is used where no binding is in scope, so it names a function, a
//!   module or a capability there (`if c { let helper = 5 }  helper(1)`, or
//!   `let helper = helper(1)`);
//! - a closure captures it and another block binds the same name.
//!
//! Every other local keeps its name, so most programs come out untouched.
//!
//! Only functions written in Crush are resolved. Walkers lower other
//! languages' scoping rules themselves, and a Python or `var` name is meant to
//! outlive its block.

use std::collections::{HashMap, HashSet};

use crush_cast::ai::{AIExpression, AIStatement};
use crush_cast::{Expression, Pattern, Program, Statement};

/// The meta key on a `LangBlock` whose Crush variables were renamed: source
/// name → storage name. The block's text uses the source names, so they stay
/// in `variables` and `polyglot_outputs`.
const LANG_BLOCK_STORAGE: &str = "crush_storage";

/// The local a `LangBlock` with this `meta` means by `name`.
pub(crate) fn stored_name<'a>(
    meta: &'a HashMap<String, serde_json::Value>,
    name: &'a str,
) -> &'a str {
    meta.get(LANG_BLOCK_STORAGE)
        .and_then(|names| names.get(name))
        .and_then(|stored| stored.as_str())
        .unwrap_or(name)
}

/// The locals a `LangBlock` with this `meta` writes.
pub(crate) fn stored_outputs(meta: &HashMap<String, serde_json::Value>) -> Vec<String> {
    crate::semantics::polyglot_outputs(meta)
        .iter()
        .map(|name| stored_name(meta, name).to_string())
        .collect()
}

/// Resolve every Crush function of `program`. Running it again changes
/// nothing: a resolved program has no name with two meanings left.
pub(crate) fn resolve(program: &mut Program) {
    if program.lang.as_deref() != Some("crush") {
        return;
    }
    let globals: HashSet<String> = program.functions.keys().cloned().collect();
    for function in program.functions.values_mut() {
        let params: Vec<String> = function.params.iter().map(|(p, _)| p.clone()).collect();
        resolve_function(&params, &mut function.body, &globals);
    }
}

fn resolve_function(params: &[String], body: &mut [Statement], globals: &HashSet<String>) {
    let mut facts = Resolver::new(Mode::Collect(Facts::default()));
    facts.function(params, body);
    let Mode::Collect(facts) = facts.mode else {
        unreachable!("the mode never changes")
    };
    let targets = facts.renamed();
    if !targets.is_empty() {
        let taken = facts.names;
        Resolver::new(Mode::Rename {
            targets,
            free: facts.free,
            taken,
            globals,
        })
        .function(params, body);
    }
    // A nested `fn` sees none of the enclosing function's variables.
    for statement in body {
        if let Statement::FunctionDef { params, body, .. } = statement {
            let params: Vec<String> = params.iter().map(|(p, _)| p.clone()).collect();
            resolve_function(&params, body, globals);
        }
    }
}

/// What one function does with each name.
#[derive(Default)]
struct Facts {
    /// Every name bound or used, so a storage name can avoid them all.
    names: HashSet<String>,
    /// Bound while an outer binding of the same name was in scope.
    shadowing: HashSet<String>,
    /// Used where no binding was in scope.
    free: HashSet<String>,
    /// Used in a closure and bound outside it.
    captured: HashSet<String>,
    /// How many scopes bind each name.
    scopes: HashMap<String, usize>,
    /// The function came from another language's walker.
    walker: bool,
}

impl Facts {
    fn renamed(&self) -> HashSet<String> {
        if self.walker {
            return HashSet::new();
        }
        self.scopes
            .keys()
            .filter(|name| {
                self.shadowing.contains(*name)
                    || self.free.contains(*name)
                    || (self.captured.contains(*name) && self.scopes[*name] > 1)
            })
            .cloned()
            .collect()
    }
}

/// Add `name` to `set`, allocating only the first time.
fn note(set: &mut HashSet<String>, name: &str) {
    if !set.contains(name) {
        set.insert(name.to_string());
    }
}

enum Mode<'a> {
    Collect(Facts),
    Rename {
        targets: HashSet<String>,
        /// Names that mean a function, module or capability somewhere here.
        free: HashSet<String>,
        /// Names this function uses, storage names included.
        taken: HashSet<String>,
        globals: &'a HashSet<String>,
    },
}

#[derive(Default)]
struct Scope {
    /// Source name → storage name.
    names: HashMap<String, String>,
    /// The scope is a closure's own: names outside it are captured.
    closure: bool,
}

/// One walk over a function, in evaluation order, keeping the scopes that are
/// open. The same walk collects the facts and applies the names.
struct Resolver<'a> {
    scopes: Vec<Scope>,
    mode: Mode<'a>,
}

impl<'a> Resolver<'a> {
    fn new(mode: Mode<'a>) -> Self {
        Self {
            scopes: Vec::new(),
            mode,
        }
    }

    fn function(&mut self, params: &[String], body: &mut [Statement]) {
        self.scopes.push(Scope::default());
        for param in params {
            self.bind_param(param);
        }
        self.statements(body);
        self.scopes.pop();
    }

    /// Run `f` in a scope of its own.
    fn scoped(&mut self, closure: bool, f: impl FnOnce(&mut Self)) {
        self.scopes.push(Scope {
            closure,
            ..Default::default()
        });
        f(self);
        self.scopes.pop();
    }

    fn block(&mut self, body: &mut [Statement]) {
        self.scoped(false, |this| this.statements(body));
    }

    /// Bind a parameter. It is the first thing its function or closure stores,
    /// so it never collides with an outer slot and keeps its name.
    fn bind_param(&mut self, name: &str) {
        self.declare(name, name.to_string());
        if let Mode::Collect(facts) = &mut self.mode {
            note(&mut facts.names, name);
            *facts.scopes.entry(name.to_string()).or_default() += 1;
        }
    }

    fn declare(&mut self, name: &str, storage: String) {
        let scope = self.scopes.last_mut().expect("a scope is open");
        scope.names.insert(name.to_string(), storage);
    }

    /// Bind `name` in the current scope and replace it with its storage name.
    /// A second `let` of a name in one scope is the same variable.
    fn bind(&mut self, name: &mut String) {
        let current = self.scopes.last().expect("a scope is open");
        if let Some(storage) = current.names.get(name.as_str()) {
            *name = storage.clone();
            return;
        }
        let nested = self.scopes.len() > 1;
        let shadows = self.scopes.iter().any(|s| s.names.contains_key(&*name));
        let storage = match &mut self.mode {
            Mode::Collect(facts) => {
                note(&mut facts.names, name);
                *facts.scopes.entry(name.clone()).or_default() += 1;
                if shadows {
                    facts.shadowing.insert(name.clone());
                }
                name.clone()
            }
            Mode::Rename {
                targets,
                free,
                taken,
                globals,
            } if targets.contains(name) && (nested || free.contains(name)) => {
                let storage = (2..)
                    .map(|n| format!("{name}__{n}"))
                    .find(|candidate| !taken.contains(candidate) && !globals.contains(candidate))
                    .expect("an unused name");
                taken.insert(storage.clone());
                storage
            }
            Mode::Rename { .. } => name.clone(),
        };
        self.declare(name, storage.clone());
        *name = storage;
    }

    /// The storage name `name` refers to here, when that is another name.
    fn lookup(&mut self, name: &str) -> Option<String> {
        let found = self
            .scopes
            .iter()
            .rposition(|scope| scope.names.contains_key(name));
        match &mut self.mode {
            Mode::Collect(facts) => {
                note(&mut facts.names, name);
                match found {
                    None => note(&mut facts.free, name),
                    Some(at) if self.scopes[at + 1..].iter().any(|scope| scope.closure) => {
                        note(&mut facts.captured, name);
                    }
                    Some(_) => {}
                }
                None
            }
            Mode::Rename { .. } => {
                let storage = &self.scopes[found?].names[name];
                (storage != name).then(|| storage.clone())
            }
        }
    }

    fn reference(&mut self, name: &mut String) {
        if let Some(storage) = self.lookup(name) {
            *name = storage;
        }
    }

    /// The name in a call: `f`, or `receiver.method`, which reads `receiver`
    /// when that is a variable.
    fn callee(&mut self, name: &mut String) {
        match name.split_once('.') {
            None => self.reference(name),
            Some((receiver, method)) => {
                if let Some(storage) = self.lookup(receiver) {
                    *name = format!("{storage}.{method}");
                }
            }
        }
    }

    fn meta(&mut self, meta: &HashMap<String, serde_json::Value>) {
        if let Mode::Collect(facts) = &mut self.mode {
            facts.walker |= meta.contains_key("lang");
        }
    }

    fn statements(&mut self, statements: &mut [Statement]) {
        for statement in statements {
            self.statement(statement);
        }
    }

    // Both matches name every variant: a new one must say here what it binds
    // and what it reads.
    fn statement(&mut self, statement: &mut Statement) {
        match statement {
            Statement::VarDecl {
                name, value, meta, ..
            } => {
                self.meta(meta);
                // The initializer sees the previous binding (`let x = x + 1`),
                // except that a closure may call itself by its new name.
                if matches!(value, Expression::Lambda { .. }) {
                    self.bind(name);
                    self.expression(value);
                } else {
                    self.expression(value);
                    self.bind(name);
                }
            }
            Statement::Assign {
                target,
                value,
                meta,
            } => {
                self.meta(meta);
                self.expression(value);
                self.reference(target);
            }
            Statement::Export { value, meta, .. }
            | Statement::ExprStmt { expr: value, meta }
            | Statement::Throw { value, meta } => {
                self.meta(meta);
                self.expression(value);
            }
            Statement::Return { value, meta } => {
                self.meta(meta);
                if let Some(value) = value {
                    self.expression(value);
                }
            }
            Statement::If {
                condition,
                then_body,
                else_body,
                meta,
            } => {
                self.meta(meta);
                self.expression(condition);
                self.block(then_body);
                if let Some(else_body) = else_body {
                    self.block(else_body);
                }
            }
            Statement::While {
                condition,
                body,
                meta,
            } => {
                self.meta(meta);
                self.expression(condition);
                self.block(body);
            }
            Statement::For {
                variable,
                iterable,
                body,
                meta,
            } => {
                self.meta(meta);
                self.expression(iterable);
                // The body is a block inside the loop variable's scope: `let i`
                // in it must not write the variable the loop counts with.
                self.scoped(false, |this| {
                    this.bind(variable);
                    this.block(body);
                });
            }
            Statement::TryCatch {
                body,
                error_var,
                handler,
                meta,
            } => {
                self.meta(meta);
                self.block(body);
                self.scoped(false, |this| {
                    this.bind(error_var);
                    this.block(handler);
                });
            }
            Statement::SetField {
                target,
                value,
                meta,
                ..
            } => {
                self.meta(meta);
                self.expression(target);
                self.expression(value);
            }
            Statement::LangBlock {
                variables, meta, ..
            } => {
                // This pass runs twice, so start from the names a first run gave.
                let mut storage = serde_json::Map::new();
                for name in variables.iter() {
                    let mut stored = stored_name(meta, name).to_string();
                    self.reference(&mut stored);
                    if stored != *name {
                        storage.insert(name.clone(), stored.into());
                    }
                }
                // An output writes the variable in scope, or declares one.
                for name in crate::semantics::polyglot_outputs(meta) {
                    let mut stored = stored_name(meta, &name).to_string();
                    if self.scopes.iter().any(|s| s.names.contains_key(&stored)) {
                        self.reference(&mut stored);
                    } else {
                        self.bind(&mut stored);
                    }
                    if stored != name {
                        storage.insert(name, stored.into());
                    }
                }
                if !storage.is_empty() {
                    meta.insert(LANG_BLOCK_STORAGE.to_string(), storage.into());
                }
            }
            Statement::DomMutate {
                target,
                value,
                value2,
                meta,
                ..
            } => {
                self.meta(meta);
                self.expression(target);
                for value in [value, value2].into_iter().flatten() {
                    self.expression(value);
                }
            }
            Statement::DomEventListener {
                target,
                callback,
                meta,
                ..
            } => {
                self.meta(meta);
                self.expression(target);
                self.expression(callback);
            }
            Statement::AI(AIStatement::SemanticSwitch {
                target,
                cases,
                fallback,
            }) => {
                self.expression(target);
                for (_, body) in cases {
                    self.block(body);
                }
                if let Some(body) = fallback {
                    self.block(body);
                }
            }
            // Their own functions, resolved separately (`FunctionDef`) or
            // already lifted into `Program::functions` (methods).
            Statement::FunctionDef { .. }
            | Statement::ImplBlock { .. }
            | Statement::TraitDef { .. } => {}
            Statement::Import { .. }
            | Statement::StructDef { .. }
            | Statement::Break { .. }
            | Statement::Continue { .. }
            | Statement::AI(_) => {}
        }
    }

    fn expressions(&mut self, expressions: &mut [Expression]) {
        for expression in expressions {
            self.expression(expression);
        }
    }

    fn expression(&mut self, expression: &mut Expression) {
        match expression {
            Expression::Var { name, .. } => self.reference(name),
            Expression::Call { function, args, .. } | Expression::Spawn { function, args, .. } => {
                self.expressions(args);
                self.callee(function);
            }
            Expression::CapabilityCall { name, args, .. } => {
                self.expressions(args);
                // `m.push(x)` parses as a capability call that reads `m`. One
                // without a receiver (`arr_set`) never means a variable.
                if name.contains('.') {
                    self.callee(name);
                }
            }
            Expression::CallValue { callee, args, .. }
            | Expression::MethodCall {
                target: callee,
                args,
                ..
            } => {
                self.expression(callee);
                self.expressions(args);
            }
            Expression::BinaryOp { left, right, .. }
            | Expression::Range {
                start: left,
                end: right,
                ..
            }
            | Expression::Index {
                target: left,
                index: right,
                ..
            } => {
                self.expression(left);
                self.expression(right);
            }
            Expression::UnaryOp { operand, .. }
            | Expression::GetField {
                target: operand, ..
            }
            | Expression::Await {
                expression: operand,
                ..
            }
            | Expression::DomQuery {
                selector: operand, ..
            } => self.expression(operand),
            Expression::VectorMath { args: items, .. }
            | Expression::Construct { args: items, .. }
            | Expression::Pipeline {
                segments: items, ..
            }
            | Expression::ArrayLiteral {
                elements: items, ..
            }
            | Expression::TupleLiteral {
                elements: items, ..
            }
            | Expression::ListLiteral {
                elements: items, ..
            }
            | Expression::VectorLiteral {
                elements: items, ..
            }
            | Expression::SetLiteral {
                elements: items, ..
            } => self.expressions(items),
            Expression::ObjectLiteral { properties, .. } => {
                for (_, value) in properties {
                    self.expression(value);
                }
            }
            Expression::Lambda { params, body, .. } => self.scoped(true, |this| {
                for (param, _) in params.iter() {
                    this.bind_param(param);
                }
                this.statements(body);
            }),
            Expression::Scope { body, .. } => self.block(body),
            Expression::Match {
                expression, arms, ..
            } => {
                self.expression(expression);
                for arm in arms {
                    self.scoped(false, |this| {
                        this.pattern(&mut arm.pattern);
                        this.block(&mut arm.body);
                    });
                }
            }
            Expression::AI(AIExpression::ContextAware {
                expression: operand,
                ..
            })
            | Expression::AI(AIExpression::SemanticMatch {
                target: operand, ..
            }) => self.expression(operand),
            Expression::AI(AIExpression::Synthesize {
                context_refs,
                examples,
                ..
            }) => {
                self.expressions(context_refs);
                self.expressions(examples.as_deref_mut().unwrap_or_default());
            }
            Expression::AI(
                AIExpression::Query { .. }
                | AIExpression::ToolChain { .. }
                | AIExpression::AgentDelegation { .. }
                | AIExpression::LearningLoop { .. },
            )
            | Expression::IntLiteral { .. }
            | Expression::FloatLiteral { .. }
            | Expression::StringLiteral { .. }
            | Expression::BoolLiteral { .. }
            | Expression::NullLiteral { .. }
            | Expression::NewStruct { .. }
            | Expression::Yield { .. } => {}
        }
    }

    fn pattern(&mut self, pattern: &mut Pattern) {
        match pattern {
            Pattern::Identifier { name } => self.bind(name),
            Pattern::Struct { fields, .. } => {
                for (_, field) in fields {
                    self.pattern(field);
                }
            }
            Pattern::Literal { value } => self.expression(value),
            Pattern::Wildcard => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mark `x` and `helper` as read and written by every `@python` block, as
    /// the SDK's polyglot pass does.
    fn marshal(statements: &mut [Statement]) {
        for statement in statements {
            match statement {
                Statement::LangBlock {
                    variables, meta, ..
                } => {
                    *variables = vec!["x".into(), "helper".into()];
                    let outputs = serde_json::json!(["x", "helper"]);
                    meta.insert("polyglot_outputs".into(), outputs);
                }
                Statement::If { then_body, .. } => marshal(then_body),
                Statement::While { body, .. } | Statement::For { body, .. } => marshal(body),
                _ => {}
            }
        }
    }

    #[test]
    fn resolving_twice_changes_nothing() {
        for source in [
            "fn helper(n) { return n }
             let x = 1
             if x == 1 {
                 let helper = 5
                 let x = x + 1
                 @python -> (x, helper) { pass }
                 while x < 3 { let x = helper; @python { pass } }
             }
             helper(x)",
            "let x = 1
             let f = || x
             for x in [1, 2] { let x = x * 2; f = || { let x = x; return x } }
             try { throw x } catch x { print(x) }
             print(match x { x => { let x = x; x } })
             if true { let x = 3; print(x) } else { let x = 4; print(x) }",
        ] {
            let mut program = crate::parse_source(source).expect("parse");
            marshal(&mut program.functions.get_mut("main").expect("main").body);
            resolve(&mut program);
            let once = serde_json::to_value(&program).expect("json");
            assert!(once.to_string().contains("x__2"), "{once}");
            resolve(&mut program);
            assert_eq!(serde_json::to_value(&program).expect("json"), once);
        }
    }
}
