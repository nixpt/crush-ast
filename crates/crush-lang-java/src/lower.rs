//! Java to CAST lowering.
//!
//! Subset: one class of static methods with a `static void main(String[] args)`;
//! locals of type `int` / `long` / `double` / `boolean` / `String` / `var` and
//! one-dimensional arrays of those; arithmetic, comparison and logic;
//! `if` / `else`, `while`, `for`, enhanced `for` over arrays, `return`; calls
//! to the class's own methods; string concatenation; `System.out.print(ln)`;
//! `new T[n]`, array initializers, indexing and `.length`.
//!
//! The walker tracks static types, because Java's meaning depends on them:
//! `int` arithmetic wraps at 32 bits, `double x = 5` is `5.0`, and `==` on a
//! `String` compares references (refused). Anything outside the subset is an
//! error naming the construct and the line; nothing is dropped.

use anyhow::{anyhow, Result};
use crush_cast::{self as ast, CastType, Expression, Statement};
use crush_walker_core::BaseWalker;
use std::collections::HashMap;
use tree_sitter::{Node, Tree};

type Meta = HashMap<String, serde_json::Value>;

/// Prefix of lowered method names, so a Java method called `len` or `print`
/// is never taken for the Crush builtin, nor for a local of the same name.
const METHOD: &str = "__java_m_";
/// The helper behind `new T[n]`.
const NEW_ARRAY: &str = "__java_new_array";
/// The helpers behind `a[i]` and `a[i] = v`. The VM takes an index from the end
/// when it is negative, so Java's bounds check has to be spelled out.
const LOAD: &str = "__java_load";
const STORE: &str = "__java_store";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Scalar {
    Int,
    Long,
    Double,
    Boolean,
    Str,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Type {
    Void,
    One(Scalar),
    Array(Scalar),
}

const INT: Type = Type::One(Scalar::Int);
const LONG: Type = Type::One(Scalar::Long);
const DOUBLE: Type = Type::One(Scalar::Double);
const BOOLEAN: Type = Type::One(Scalar::Boolean);
const STRING: Type = Type::One(Scalar::Str);

impl Type {
    fn name(self) -> String {
        let scalar = |s| match s {
            Scalar::Int => "int",
            Scalar::Long => "long",
            Scalar::Double => "double",
            Scalar::Boolean => "boolean",
            Scalar::Str => "String",
        };
        match self {
            Type::Void => "void".to_string(),
            Type::One(s) => scalar(s).to_string(),
            Type::Array(s) => format!("{}[]", scalar(s)),
        }
    }

    fn is_numeric(self) -> bool {
        matches!(self, INT | LONG | DOUBLE)
    }
}

#[derive(Clone, Copy)]
struct Local {
    ty: Type,
    is_final: bool,
}

struct Signature {
    params: Vec<Type>,
    ret: Type,
}

fn at(node: Node, message: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("java: line {}: {message}", node.start_position().row + 1)
}

fn unsupported(node: Node, what: impl std::fmt::Display) -> anyhow::Error {
    at(
        node,
        format!("{what} is not supported by the Crush Java walker"),
    )
}

/// Named children without comments.
fn parts(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    let children = node.named_children(&mut cursor);
    children.filter(|c| !c.is_extra()).collect()
}

fn field<'t>(node: Node<'t>, name: &str) -> Result<Node<'t>> {
    node.child_by_field_name(name)
        .ok_or_else(|| at(node, format!("`{}` without a {name}", node.kind())))
}

fn first_error(node: Node) -> Option<Node> {
    if node.is_error() || node.is_missing() {
        return Some(node);
    }
    if !node.has_error() {
        return None;
    }
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).find_map(first_error);
    found
}

fn int_lit(value: i64, meta: &Meta) -> Expression {
    Expression::IntLiteral {
        value,
        meta: meta.clone(),
    }
}

fn var(name: &str, meta: &Meta) -> Expression {
    Expression::Var {
        name: name.to_string(),
        meta: meta.clone(),
    }
}

fn binary(op: &str, left: Expression, right: Expression, meta: &Meta) -> Expression {
    Expression::BinaryOp {
        operator: op.to_string(),
        left: Box::new(left),
        right: Box::new(right),
        meta: meta.clone(),
    }
}

fn call(function: &str, args: Vec<Expression>, meta: &Meta) -> Expression {
    Expression::Call {
        function: function.to_string(),
        args,
        meta: meta.clone(),
    }
}

fn capability(name: &str, args: Vec<Expression>, meta: &Meta) -> Expression {
    let mut meta = meta.clone();
    meta.insert("capability".to_string(), true.into());
    meta.insert("resolved_capability".to_string(), true.into());
    Expression::CapabilityCall {
        name: name.to_string(),
        args,
        meta,
    }
}

/// Reduce an `int` result to 32 bits, two's complement.
fn wrap(ty: Type, value: Expression, meta: &Meta) -> Expression {
    if ty != INT {
        return value;
    }
    let signed = Expression::BoolLiteral {
        value: true,
        meta: meta.clone(),
    };
    call(
        "__crush_rust_int_cast__",
        vec![value, int_lit(32, meta), signed],
        meta,
    )
}

/// Java's assignment conversion: only the widening ones, never a silent
/// narrowing. A value widened to `double` becomes a float at run time.
fn convert(node: Node, value: Expression, from: Type, to: Type, meta: &Meta) -> Result<Expression> {
    match (from, to) {
        _ if from == to => Ok(value),
        (INT, LONG) => Ok(value),
        (INT | LONG, DOUBLE) => Ok(to_double(value, meta)),
        _ => Err(at(
            node,
            format!("incompatible types: {} to {}", from.name(), to.name()),
        )),
    }
}

fn to_double(value: Expression, meta: &Meta) -> Expression {
    let one = Expression::FloatLiteral {
        value: 1.0,
        meta: meta.clone(),
    };
    binary("*", value, one, meta)
}

/// Whether control cannot run off the end of `body`.
fn always_returns(body: &[Statement]) -> bool {
    match body.last() {
        Some(Statement::Return { .. }) => true,
        Some(Statement::If {
            then_body,
            else_body: Some(else_body),
            ..
        }) => always_returns(then_body) && always_returns(else_body),
        // There is no `break` in the subset, so `while (true)` never exits.
        Some(Statement::While { condition, .. }) => {
            matches!(**condition, Expression::BoolLiteral { value: true, .. })
        }
        _ => false,
    }
}

struct Lowerer<'a> {
    base: BaseWalker<'a>,
    file_name: &'a str,
    class_name: String,
    methods: HashMap<String, Signature>,
    scopes: Vec<HashMap<String, Local>>,
    ret: Type,
    temps: usize,
    uses_new_array: bool,
    uses_load: bool,
    uses_store: bool,
}

pub(crate) fn lower(tree: &Tree, source: &[u8], file_name: &str) -> Result<ast::Program> {
    let root = tree.root_node();
    if let Some(bad) = first_error(root) {
        return Err(at(bad, "syntax error"));
    }
    let mut class = None;
    for node in parts(root) {
        match node.kind() {
            "package_declaration" => {}
            "class_declaration" if class.is_none() => class = Some(node),
            "class_declaration" => return Err(unsupported(node, "a second class")),
            other => return Err(unsupported(node, format!("`{other}`"))),
        }
    }
    let class = class.ok_or_else(|| at(root, format!("no class in {file_name}")))?;

    let mut lowerer = Lowerer {
        base: BaseWalker::new(source),
        file_name,
        class_name: String::new(),
        methods: HashMap::new(),
        scopes: Vec::new(),
        ret: Type::Void,
        temps: 0,
        uses_new_array: false,
        uses_load: false,
        uses_store: false,
    };
    let functions = lowerer.class(class)?;
    Ok(ast::Program {
        cast_version: crush_cast::CAST_VERSION.to_string(),
        entry: "main".to_string(),
        lang: Some("java".to_string()),
        functions,
        ..Default::default()
    })
}

impl<'a> Lowerer<'a> {
    fn text(&self, node: Node) -> Result<String> {
        Ok(self.base.text(node)?.to_string())
    }

    fn meta(&self, node: Node) -> Meta {
        self.base.create_meta(node, "java", self.file_name)
    }

    fn modifiers(&self, node: Node, allowed: &[&str]) -> Result<Vec<String>> {
        let mut found = Vec::new();
        for child in parts(node) {
            if child.kind() != "modifiers" {
                continue;
            }
            for modifier in child.children(&mut child.walk()) {
                if modifier.is_extra() {
                    continue;
                }
                let text = self.text(modifier)?;
                if !allowed.contains(&text.as_str()) {
                    return Err(unsupported(modifier, format!("`{text}` here")));
                }
                found.push(text);
            }
        }
        Ok(found)
    }

    fn only(&self, node: Node, kinds: &[&str]) -> Result<()> {
        for child in parts(node) {
            if !kinds.contains(&child.kind()) {
                return Err(unsupported(child, format!("`{}`", child.kind())));
            }
        }
        Ok(())
    }

    fn class(&mut self, class: Node) -> Result<HashMap<String, ast::Function>> {
        self.modifiers(class, &["public", "final"])?;
        self.only(class, &["modifiers", "identifier", "class_body"])?;
        self.class_name = self.text(field(class, "name")?)?;

        // Signatures first: a method may call one declared below it.
        let mut bodies = Vec::new();
        for method in parts(field(class, "body")?) {
            if method.kind() != "method_declaration" {
                return Err(unsupported(
                    method,
                    format!("`{}` in a class body", method.kind()),
                ));
            }
            let modifiers = self.modifiers(
                method,
                &["public", "private", "protected", "static", "final"],
            )?;
            if !modifiers.iter().any(|m| m == "static") {
                return Err(unsupported(method, "an instance method"));
            }
            self.only(
                method,
                &[
                    "modifiers",
                    "integral_type",
                    "floating_point_type",
                    "boolean_type",
                    "type_identifier",
                    "array_type",
                    "void_type",
                    "identifier",
                    "formal_parameters",
                    "block",
                ],
            )?;
            let name = self.text(field(method, "name")?)?;
            let type_node = field(method, "type")?;
            let ret = if type_node.kind() == "void_type" {
                Type::Void
            } else {
                self.ty(type_node)?
            };
            let mut params = Vec::new();
            for param in parts(field(method, "parameters")?) {
                if param.kind() != "formal_parameter" {
                    return Err(unsupported(param, format!("`{}`", param.kind())));
                }
                let is_final = !self.modifiers(param, &["final"])?.is_empty();
                if param.child_by_field_name("dimensions").is_some() {
                    return Err(unsupported(param, "`name[]` (write `type[] name`)"));
                }
                params.push((
                    self.local_name(field(param, "name")?)?,
                    Local {
                        ty: self.ty(field(param, "type")?)?,
                        is_final,
                    },
                ));
            }
            if name == "main" {
                let types: Vec<Type> = params.iter().map(|p| p.1.ty).collect();
                if ret != Type::Void || types != [Type::Array(Scalar::Str)] {
                    return Err(unsupported(
                        method,
                        "a `main` other than `void main(String[])`",
                    ));
                }
            }
            let signature = Signature {
                params: params.iter().map(|p| p.1.ty).collect(),
                ret,
            };
            if self.methods.insert(name.clone(), signature).is_some() {
                return Err(unsupported(method, format!("overloading `{name}`")));
            }
            bodies.push((method, name, params, ret));
        }
        if !self.methods.contains_key("main") {
            return Err(at(
                class,
                format!(
                    "class {} has no `static void main(String[] args)`",
                    self.class_name
                ),
            ));
        }

        let mut functions = HashMap::new();
        for (method, name, params, ret) in bodies {
            self.ret = ret;
            let main = name == "main";
            // `args` is not available: the entry point takes no arguments.
            let scope = if main {
                HashMap::new()
            } else {
                params.iter().cloned().collect()
            };
            self.scopes = vec![scope];
            let body = self.block(field(method, "body")?)?;
            if ret != Type::Void && !always_returns(&body) {
                return Err(at(method, format!("missing return in `{name}`")));
            }
            let function = ast::Function {
                params: if main {
                    vec![]
                } else {
                    params.into_iter().map(|p| (p.0, CastType::Any)).collect()
                },
                body,
                meta: self.meta(method),
                ..Default::default()
            };
            let lowered = if main {
                name
            } else {
                format!("{METHOD}{name}")
            };
            functions.insert(lowered, function);
        }
        for (used, name, helper) in [
            (
                self.uses_new_array,
                NEW_ARRAY,
                new_array_helper as fn() -> ast::Function,
            ),
            (self.uses_load, LOAD, load_helper),
            (self.uses_store, STORE, store_helper),
        ] {
            if used {
                functions.insert(name.to_string(), helper());
            }
        }
        Ok(functions)
    }

    fn ty(&self, node: Node) -> Result<Type> {
        let text = self.text(node)?;
        match (node.kind(), text.as_str()) {
            ("integral_type", "int") => Ok(INT),
            ("integral_type", "long") => Ok(LONG),
            ("floating_point_type", "double") => Ok(DOUBLE),
            ("boolean_type", _) => Ok(BOOLEAN),
            ("type_identifier", "String") => Ok(STRING),
            ("array_type", _) => {
                let dimensions = self.text(field(node, "dimensions")?)?;
                match self.ty(field(node, "element")?)? {
                    Type::One(s) if dimensions.matches('[').count() == 1 => Ok(Type::Array(s)),
                    _ => Err(unsupported(node, format!("type `{text}`"))),
                }
            }
            _ => Err(unsupported(node, format!("type `{text}`"))),
        }
    }

    fn local_name(&self, node: Node) -> Result<String> {
        let name = self.text(node)?;
        if name.starts_with("__") {
            return Err(unsupported(node, "a name starting with `__`"));
        }
        Ok(name)
    }

    fn lookup(&self, name: &str) -> Option<Local> {
        self.scopes.iter().rev().find_map(|s| s.get(name).copied())
    }

    fn declare(&mut self, node: Node, name: &str, local: Local) -> Result<()> {
        if self.lookup(name).is_some() {
            return Err(at(node, format!("`{name}` is already defined")));
        }
        self.scopes
            .last_mut()
            .expect("inside a method")
            .insert(name.to_string(), local);
        Ok(())
    }

    /// The statements of a block or of a single statement, in a new scope.
    fn block(&mut self, node: Node) -> Result<Vec<Statement>> {
        self.scopes.push(HashMap::new());
        let mut out = Vec::new();
        if node.kind() == "block" {
            for child in parts(node) {
                out.extend(self.statement(child)?);
            }
        } else {
            out = self.statement(node)?;
        }
        self.scopes.pop();
        Ok(out)
    }

    fn condition(&mut self, node: Node) -> Result<Expression> {
        let (condition, ty) = self.expression(node)?;
        if ty != BOOLEAN {
            return Err(at(node, format!("condition is {}, not boolean", ty.name())));
        }
        Ok(condition)
    }

    fn statement(&mut self, node: Node) -> Result<Vec<Statement>> {
        let meta = self.meta(node);
        match node.kind() {
            "block" => self.block(node),
            ";" => Ok(vec![]),
            "local_variable_declaration" => self.declaration(node),
            "expression_statement" => {
                let expr = *parts(node)
                    .first()
                    .ok_or_else(|| at(node, "empty statement"))?;
                self.effect(expr)
            }
            "if_statement" => {
                let condition = self.condition(field(node, "condition")?)?;
                let then_body = self.block(field(node, "consequence")?)?;
                let else_body = match node.child_by_field_name("alternative") {
                    Some(alternative) => Some(self.block(alternative)?),
                    None => None,
                };
                Ok(vec![Statement::If {
                    condition,
                    then_body,
                    else_body,
                    meta,
                }])
            }
            "while_statement" => {
                let condition = self.condition(field(node, "condition")?)?;
                let body = self.block(field(node, "body")?)?;
                Ok(vec![Statement::While {
                    condition: Box::new(condition),
                    body,
                    meta,
                }])
            }
            "for_statement" => self.for_loop(node, meta),
            "enhanced_for_statement" => self.for_each(node, meta),
            "return_statement" => {
                let value = match parts(node).first() {
                    None if self.ret == Type::Void => None,
                    None => return Err(at(node, "`return` without a value")),
                    Some(_) if self.ret == Type::Void => {
                        return Err(at(node, "`return` with a value in a void method"))
                    }
                    Some(&child) => {
                        let ret = self.ret;
                        Some(self.value_as(child, ret)?)
                    }
                };
                Ok(vec![Statement::Return { value, meta }])
            }
            other => Err(unsupported(node, format!("`{other}`"))),
        }
    }

    fn declaration(&mut self, node: Node) -> Result<Vec<Statement>> {
        let is_final = !self.modifiers(node, &["final"])?.is_empty();
        let type_node = field(node, "type")?;
        let inferred = type_node.kind() == "type_identifier" && self.text(type_node)? == "var";
        let declared = if inferred {
            None
        } else {
            Some(self.ty(type_node)?)
        };
        if inferred
            && node
                .children_by_field_name("declarator", &mut node.walk())
                .count()
                > 1
        {
            return Err(at(node, "`var` is not allowed in a compound declaration"));
        }
        let mut out = Vec::new();
        for declarator in node.children_by_field_name("declarator", &mut node.walk()) {
            if declarator.child_by_field_name("dimensions").is_some() {
                return Err(unsupported(declarator, "`name[]` (write `type[] name`)"));
            }
            let name = self.local_name(field(declarator, "name")?)?;
            let Some(value_node) = declarator.child_by_field_name("value") else {
                return Err(unsupported(declarator, "a declaration without a value"));
            };
            let (value, ty) = match declared {
                Some(ty) => (self.value_as(value_node, ty)?, ty),
                None => self.expression(value_node)?,
            };
            if ty == Type::Void {
                return Err(at(declarator, "a void value"));
            }
            self.declare(declarator, &name, Local { ty, is_final })?;
            out.push(Statement::VarDecl {
                name,
                value,
                type_hint: CastType::Any,
                meta: self.meta(declarator),
            });
        }
        Ok(out)
    }

    /// An expression used as a value of type `ty`; `{…}` is allowed for arrays.
    fn value_as(&mut self, node: Node, ty: Type) -> Result<Expression> {
        if node.kind() == "array_initializer" {
            let Type::Array(element) = ty else {
                return Err(at(node, "array initializer for a non-array"));
            };
            return self.initializer(node, Type::One(element));
        }
        let meta = self.meta(node);
        let (value, from) = self.expression(node)?;
        convert(node, value, from, ty, &meta)
    }

    fn initializer(&mut self, node: Node, element: Type) -> Result<Expression> {
        let elements = parts(node)
            .into_iter()
            .map(|c| self.value_as(c, element))
            .collect::<Result<Vec<_>>>()?;
        Ok(Expression::ArrayLiteral {
            elements,
            meta: self.meta(node),
        })
    }

    /// An expression used as a statement: assignment, `++`/`--` or a call.
    fn effect(&mut self, node: Node) -> Result<Vec<Statement>> {
        let meta = self.meta(node);
        match node.kind() {
            "assignment_expression" => {
                let operator = self.text(field(node, "operator")?)?;
                let left = field(node, "left")?;
                let right = field(node, "right")?;
                let op = match operator.as_str() {
                    "=" => None,
                    "+=" | "-=" | "*=" | "/=" | "%=" => Some(&operator[..1]),
                    other => return Err(unsupported(node, format!("`{other}`"))),
                };
                self.assign(node, left, op, Some(right))
            }
            "update_expression" => {
                let operand = *parts(node)
                    .first()
                    .ok_or_else(|| at(node, "`++` without an operand"))?;
                // The operator is a token of its own: the node's text also
                // holds the operand and any comments.
                let op = node
                    .children(&mut node.walk())
                    .find_map(|c| match c.kind() {
                        "++" => Some("+"),
                        "--" => Some("-"),
                        _ => None,
                    })
                    .ok_or_else(|| at(node, "`++` or `--` without an operator"))?;
                self.assign(node, operand, Some(op), None)
            }
            "method_invocation" => {
                let (expr, _) = self.invocation(node)?;
                Ok(vec![Statement::ExprStmt { expr, meta }])
            }
            other => Err(unsupported(node, format!("`{other}` as a statement"))),
        }
    }

    /// `target = value`, `target op= value`, or with no value `target op= 1`.
    fn assign(
        &mut self,
        node: Node,
        target: Node,
        op: Option<&str>,
        value: Option<Node>,
    ) -> Result<Vec<Statement>> {
        let meta = self.meta(node);
        let mut out = Vec::new();
        // Where to store and what is there now. An element's array and index
        // are evaluated once, into temporaries, left to right.
        let (ty, current, element) = match target.kind() {
            "identifier" => {
                let name = self.text(target)?;
                let local = self
                    .lookup(&name)
                    .ok_or_else(|| at(target, format!("unknown variable `{name}`")))?;
                if local.is_final {
                    return Err(at(node, format!("cannot assign to final `{name}`")));
                }
                (local.ty, var(&name, &meta), None)
            }
            "array_access" => {
                let (array, index, element) = self.element(target)?;
                let array_temp = format!("__java_a{}", self.temps);
                let index_temp = format!("__java_i{}", self.temps);
                self.temps += 1;
                for (name, value) in [(&array_temp, array), (&index_temp, index)] {
                    out.push(Statement::VarDecl {
                        name: name.clone(),
                        value,
                        type_hint: CastType::Any,
                        meta: meta.clone(),
                    });
                }
                let array = var(&array_temp, &meta);
                let index = var(&index_temp, &meta);
                // A plain `=` checks the bounds after the right side, as
                // Java does, so it does not read the element first.
                let current = match op {
                    Some(_) => self.load(array.clone(), index.clone(), &meta),
                    None => Expression::NullLiteral { meta: meta.clone() },
                };
                (element, current, Some((array, index)))
            }
            other => return Err(unsupported(target, format!("assigning to `{other}`"))),
        };

        let new_value = match op {
            None => self.value_as(value.expect("`=` has a value"), ty)?,
            Some(op) => {
                let (right, right_ty) = match value {
                    Some(value) => self.expression(value)?,
                    None if ty.is_numeric() => (int_lit(1, &meta), INT),
                    None => return Err(at(node, format!("`++` on {}", ty.name()))),
                };
                let (result, result_ty) =
                    self.operate(node, op, (current, ty), (right, right_ty), &meta)?;
                // `int += double` narrows silently in Java: refused here.
                convert(node, result, result_ty, ty, &meta)?
            }
        };

        out.push(match element {
            Some((array, index)) => {
                self.uses_store = true;
                Statement::ExprStmt {
                    expr: call(STORE, vec![array, index, new_value], &meta),
                    meta,
                }
            }
            None => Statement::Assign {
                target: self.text(target)?,
                value: new_value,
                meta,
            },
        });
        Ok(out)
    }

    fn for_loop(&mut self, node: Node, meta: Meta) -> Result<Vec<Statement>> {
        self.scopes.push(HashMap::new());
        let mut out = Vec::new();
        for init in node.children_by_field_name("init", &mut node.walk()) {
            if init.kind() == "local_variable_declaration" {
                out.extend(self.declaration(init)?);
            } else {
                out.extend(self.effect(init)?);
            }
        }
        let condition = match node.child_by_field_name("condition") {
            Some(condition) => self.condition(condition)?,
            None => Expression::BoolLiteral {
                value: true,
                meta: meta.clone(),
            },
        };
        let mut body = self.block(field(node, "body")?)?;
        // No `continue` in the subset, so appending the update is exact.
        for update in node.children_by_field_name("update", &mut node.walk()) {
            body.extend(self.effect(update)?);
        }
        self.scopes.pop();
        out.push(Statement::While {
            condition: Box::new(condition),
            body,
            meta,
        });
        Ok(out)
    }

    fn for_each(&mut self, node: Node, meta: Meta) -> Result<Vec<Statement>> {
        let is_final = !self.modifiers(node, &["final"])?.is_empty();
        let (iterable, ty) = self.expression(field(node, "value")?)?;
        let Type::Array(element) = ty else {
            return Err(unsupported(node, format!("`for` over {}", ty.name())));
        };
        let element = Type::One(element);
        let type_node = field(node, "type")?;
        let declared = if type_node.kind() == "type_identifier" && self.text(type_node)? == "var" {
            element
        } else {
            self.ty(type_node)?
        };
        let name = self.local_name(field(node, "name")?)?;
        self.scopes.push(HashMap::new());
        let local = Local {
            ty: declared,
            is_final,
        };
        self.declare(node, &name, local)?;
        let converted = convert(node, var(&name, &meta), element, declared, &meta)?;
        let mut body = Vec::new();
        if declared == DOUBLE && element != DOUBLE {
            body.push(Statement::Assign {
                target: name.clone(),
                value: converted,
                meta: meta.clone(),
            });
        }
        body.extend(self.block(field(node, "body")?)?);
        self.scopes.pop();
        Ok(vec![Statement::For {
            variable: name,
            iterable: Box::new(iterable),
            body,
            meta,
        }])
    }

    /// The array, index and element type of `a[i]`.
    fn element(&mut self, node: Node) -> Result<(Expression, Expression, Type)> {
        let (array, ty) = self.expression(field(node, "array")?)?;
        let Type::Array(element) = ty else {
            return Err(at(node, format!("indexing {}", ty.name())));
        };
        let index = self.value_as(field(node, "index")?, INT)?;
        Ok((array, index, Type::One(element)))
    }

    fn load(&mut self, array: Expression, index: Expression, meta: &Meta) -> Expression {
        self.uses_load = true;
        call(LOAD, vec![array, index], meta)
    }

    fn operate(
        &mut self,
        node: Node,
        op: &str,
        (left, lt): (Expression, Type),
        (right, rt): (Expression, Type),
        meta: &Meta,
    ) -> Result<(Expression, Type)> {
        let mismatch = || unsupported(node, format!("`{op}` on {} and {}", lt.name(), rt.name()));
        let numeric = lt.is_numeric() && rt.is_numeric();
        // Binary numeric promotion.
        let promoted = if lt == DOUBLE || rt == DOUBLE {
            DOUBLE
        } else if lt == LONG || rt == LONG {
            LONG
        } else {
            INT
        };
        let printable = |t: Type| matches!(t, Type::One(_));
        match op {
            "+" if (lt == STRING && printable(rt)) || (rt == STRING && printable(lt)) => {
                // A `String` can be `null`, and the VM concatenates only when
                // one side is a string at run time. Without a literal to
                // guarantee that, start from `""` so `null + null` is
                // `nullnull`, as in Java.
                let literal = |e: &Expression| matches!(e, Expression::StringLiteral { .. });
                let left = if literal(&left) || literal(&right) {
                    left
                } else {
                    let empty = Expression::StringLiteral {
                        value: String::new(),
                        meta: meta.clone(),
                    };
                    binary(op, empty, left, meta)
                };
                Ok((binary(op, left, right, meta), STRING))
            }
            "+" | "-" | "*" | "/" | "%" if numeric => Ok((
                wrap(promoted, binary(op, left, right, meta), meta),
                promoted,
            )),
            "<" | ">" | "<=" | ">=" if numeric => Ok((binary(op, left, right, meta), BOOLEAN)),
            "==" | "!=" if numeric => {
                let (left, right) = if promoted == DOUBLE {
                    (to_double(left, meta), to_double(right, meta))
                } else {
                    (left, right)
                };
                Ok((binary(op, left, right, meta), BOOLEAN))
            }
            "==" | "!=" | "&&" | "||" if lt == BOOLEAN && rt == BOOLEAN => {
                Ok((binary(op, left, right, meta), BOOLEAN))
            }
            _ => Err(mismatch()),
        }
    }

    fn expression(&mut self, node: Node) -> Result<(Expression, Type)> {
        let meta = self.meta(node);
        match node.kind() {
            "parenthesized_expression" => {
                let inner = *parts(node)
                    .first()
                    .ok_or_else(|| at(node, "empty parentheses"))?;
                self.expression(inner)
            }
            "identifier" => {
                let name = self.text(node)?;
                let local = self
                    .lookup(&name)
                    .ok_or_else(|| at(node, format!("unknown variable `{name}`")))?;
                Ok((var(&name, &meta), local.ty))
            }
            "decimal_integer_literal" => self.integer(node, false),
            "decimal_floating_point_literal" => {
                let text = self.text(node)?.replace('_', "");
                if text.ends_with(['f', 'F']) {
                    return Err(unsupported(node, "a `float` literal"));
                }
                let value: f64 = text
                    .trim_end_matches(['d', 'D'])
                    .parse()
                    .map_err(|e| at(node, format!("bad number `{text}`: {e}")))?;
                Ok((Expression::FloatLiteral { value, meta }, DOUBLE))
            }
            "true" | "false" => Ok((
                Expression::BoolLiteral {
                    value: node.kind() == "true",
                    meta,
                },
                BOOLEAN,
            )),
            "string_literal" => Ok((
                Expression::StringLiteral {
                    value: self.string(node)?,
                    meta,
                },
                STRING,
            )),
            "unary_expression" => {
                let operator = self.text(field(node, "operator")?)?;
                let operand = field(node, "operand")?;
                if operator == "-" && operand.kind() == "decimal_integer_literal" {
                    return self.integer(operand, true);
                }
                let (value, ty) = self.expression(operand)?;
                let negate = |value| Expression::UnaryOp {
                    operator: "-".to_string(),
                    operand: Box::new(value),
                    meta: meta.clone(),
                };
                match operator.as_str() {
                    "-" if ty.is_numeric() => Ok((wrap(ty, negate(value), &meta), ty)),
                    "+" if ty.is_numeric() => Ok((value, ty)),
                    "!" if ty == BOOLEAN => Ok((
                        Expression::UnaryOp {
                            operator: "!".to_string(),
                            operand: Box::new(value),
                            meta,
                        },
                        BOOLEAN,
                    )),
                    _ => Err(unsupported(node, format!("`{operator}` on {}", ty.name()))),
                }
            }
            "binary_expression" => {
                let op = self.text(field(node, "operator")?)?;
                let left = self.expression(field(node, "left")?)?;
                let right = self.expression(field(node, "right")?)?;
                self.operate(node, &op, left, right, &meta)
            }
            "array_access" => {
                let (array, index, ty) = self.element(node)?;
                Ok((self.load(array, index, &meta), ty))
            }
            "field_access" => {
                let name = self.text(field(node, "field")?)?;
                let (object, ty) = self.expression(field(node, "object")?)?;
                if name != "length" || !matches!(ty, Type::Array(_)) {
                    return Err(unsupported(node, format!("`.{name}` on {}", ty.name())));
                }
                Ok((capability("len", vec![object], &meta), INT))
            }
            "array_creation_expression" => self.new_array(node),
            "method_invocation" => {
                let (expr, ty) = self.invocation(node)?;
                if ty == Type::Void {
                    return Err(at(node, "a void call used as a value"));
                }
                Ok((expr, ty))
            }
            other => Err(unsupported(node, format!("`{other}`"))),
        }
    }

    fn integer(&mut self, node: Node, negative: bool) -> Result<(Expression, Type)> {
        let text = self.text(node)?.replace('_', "");
        let long = text.ends_with(['l', 'L']);
        let magnitude: i128 = text
            .trim_end_matches(['l', 'L'])
            .parse()
            .map_err(|e| at(node, format!("bad number `{text}`: {e}")))?;
        let value = if negative { -magnitude } else { magnitude };
        let fits = if long {
            i64::try_from(value).ok()
        } else {
            i32::try_from(value).ok().map(i64::from)
        };
        let value = fits.ok_or_else(|| at(node, format!("integer `{text}` is too large")))?;
        Ok((
            int_lit(value, &self.meta(node)),
            if long { LONG } else { INT },
        ))
    }

    fn string(&self, node: Node) -> Result<String> {
        let text = self.text(node)?;
        if text.starts_with("\"\"\"") {
            return Err(unsupported(node, "a text block"));
        }
        let mut chars = text[1..text.len() - 1].chars();
        let mut out = String::new();
        while let Some(c) = chars.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            out.push(match chars.next() {
                Some('n') => '\n',
                Some('t') => '\t',
                Some('r') => '\r',
                Some('b') => '\u{8}',
                Some('f') => '\u{c}',
                Some('s') => ' ',
                Some(c @ ('"' | '\'' | '\\')) => c,
                _ => return Err(unsupported(node, "this string escape")),
            });
        }
        Ok(out)
    }

    fn new_array(&mut self, node: Node) -> Result<(Expression, Type)> {
        let meta = self.meta(node);
        let type_node = field(node, "type")?;
        let Type::One(element) = self.ty(type_node)? else {
            return Err(unsupported(node, "an array of arrays"));
        };
        let dimensions: Vec<Node> = node
            .children_by_field_name("dimensions", &mut node.walk())
            .collect();
        let [dimension] = dimensions[..] else {
            return Err(unsupported(node, "a multi-dimensional array"));
        };
        let ty = Type::Array(element);
        if let Some(initializer) = node.child_by_field_name("value") {
            if self.text(dimension)?.matches('[').count() != 1 {
                return Err(unsupported(node, "a multi-dimensional array"));
            }
            return Ok((self.initializer(initializer, Type::One(element))?, ty));
        }
        let length = *parts(dimension)
            .first()
            .ok_or_else(|| at(node, "array without a length"))?;
        let length = self.value_as(length, INT)?;
        let zero = match element {
            Scalar::Int | Scalar::Long => int_lit(0, &meta),
            Scalar::Double => Expression::FloatLiteral {
                value: 0.0,
                meta: meta.clone(),
            },
            Scalar::Boolean => Expression::BoolLiteral {
                value: false,
                meta: meta.clone(),
            },
            Scalar::Str => Expression::NullLiteral { meta: meta.clone() },
        };
        self.uses_new_array = true;
        Ok((call(NEW_ARRAY, vec![length, zero], &meta), ty))
    }

    fn invocation(&mut self, node: Node) -> Result<(Expression, Type)> {
        let meta = self.meta(node);
        if node.child_by_field_name("type_arguments").is_some() {
            return Err(unsupported(node, "type arguments"));
        }
        let name = self.text(field(node, "name")?)?;
        let args = parts(field(node, "arguments")?);
        if let Some(object) = node.child_by_field_name("object") {
            let object = self.text(object)?;
            let shadowed = self
                .lookup(object.split('.').next().unwrap_or(""))
                .is_some();
            if object == "System.out" && !shadowed && (name == "println" || name == "print") {
                // `println` ends the line; `print` does not.
                let cap = if name == "println" {
                    "io.print"
                } else {
                    "io.write"
                };
                let value = match args[..] {
                    [] if name == "println" => Expression::StringLiteral {
                        value: String::new(),
                        meta: meta.clone(),
                    },
                    [arg] => {
                        let (value, ty) = self.expression(arg)?;
                        if !matches!(ty, Type::One(_)) {
                            return Err(unsupported(node, format!("printing {}", ty.name())));
                        }
                        value
                    }
                    _ => return Err(at(node, format!("wrong arguments to `{name}`"))),
                };
                return Ok((capability(cap, vec![value], &meta), Type::Void));
            }
            if object != self.class_name || shadowed {
                return Err(unsupported(node, format!("calling `{object}.{name}`")));
            }
        }
        if name == "main" {
            return Err(unsupported(node, "calling `main`"));
        }
        let Some(signature) = self.methods.get(&name) else {
            return Err(unsupported(node, format!("calling `{name}`")));
        };
        let (params, ret) = (signature.params.clone(), signature.ret);
        if params.len() != args.len() {
            return Err(at(
                node,
                format!("`{name}` takes {} argument(s)", params.len()),
            ));
        }
        let args = args
            .into_iter()
            .zip(params)
            .map(|(arg, ty)| self.value_as(arg, ty))
            .collect::<Result<Vec<_>>>()?;
        Ok((call(&format!("{METHOD}{name}"), args, &meta), ret))
    }
}

/// `throw ArrayIndexOutOfBoundsException` unless `0 <= __i < len(__a)`.
fn bounds_check() -> Statement {
    let m = Meta::new();
    let text = |value: &str| Expression::StringLiteral {
        value: value.to_string(),
        meta: Meta::new(),
    };
    let length = || capability("len", vec![var("__a", &m)], &m);
    let message = binary(
        "+",
        binary(
            "+",
            binary(
                "+",
                text("java.lang.ArrayIndexOutOfBoundsException: Index "),
                var("__i", &m),
                &m,
            ),
            text(" out of bounds for length "),
            &m,
        ),
        length(),
        &m,
    );
    Statement::If {
        condition: binary(
            "||",
            binary("<", var("__i", &m), int_lit(0, &m), &m),
            binary(">=", var("__i", &m), length(), &m),
            &m,
        ),
        then_body: vec![Statement::Throw {
            value: message,
            meta: Meta::new(),
        }],
        else_body: None,
        meta: Meta::new(),
    }
}

fn helper(params: &[&str], body: Vec<Statement>) -> ast::Function {
    ast::Function {
        params: params
            .iter()
            .map(|p| (p.to_string(), CastType::Any))
            .collect(),
        body,
        ..Default::default()
    }
}

/// `__java_load(a, i)`: `a[i]`.
fn load_helper() -> ast::Function {
    let m = Meta::new();
    let element = Expression::Index {
        target: Box::new(var("__a", &m)),
        index: Box::new(var("__i", &m)),
        meta: Meta::new(),
    };
    let ret = Statement::Return {
        value: Some(element),
        meta: Meta::new(),
    };
    helper(&["__a", "__i"], vec![bounds_check(), ret])
}

/// `__java_store(a, i, v)`: `a[i] = v`.
fn store_helper() -> ast::Function {
    let m = Meta::new();
    let store = Statement::ExprStmt {
        expr: call(
            "__crush_setindex__",
            vec![var("__a", &m), var("__i", &m), var("__v", &m)],
            &m,
        ),
        meta: Meta::new(),
    };
    helper(&["__a", "__i", "__v"], vec![bounds_check(), store])
}

/// `__java_new_array(n, zero)`: an array of `n` copies of `zero`.
fn new_array_helper() -> ast::Function {
    let m = Meta::new();
    let decl = |name: &str, value| Statement::VarDecl {
        name: name.to_string(),
        value,
        type_hint: CastType::Any,
        meta: Meta::new(),
    };
    let negative = Statement::If {
        condition: binary("<", var("n", &m), int_lit(0, &m), &m),
        then_body: vec![Statement::Throw {
            value: binary(
                "+",
                Expression::StringLiteral {
                    value: "java.lang.NegativeArraySizeException: ".to_string(),
                    meta: Meta::new(),
                },
                var("n", &m),
                &m,
            ),
            meta: Meta::new(),
        }],
        else_body: None,
        meta: Meta::new(),
    };
    let fill = Statement::While {
        condition: Box::new(binary("<", var("i", &m), var("n", &m), &m)),
        body: vec![
            Statement::ExprStmt {
                expr: capability("array.push", vec![var("a", &m), var("zero", &m)], &m),
                meta: Meta::new(),
            },
            Statement::Assign {
                target: "i".to_string(),
                value: binary("+", var("i", &m), int_lit(1, &m), &m),
                meta: Meta::new(),
            },
        ],
        meta: Meta::new(),
    };
    ast::Function {
        params: vec![
            ("n".to_string(), CastType::Any),
            ("zero".to_string(), CastType::Any),
        ],
        body: vec![
            negative,
            decl(
                "a",
                Expression::ArrayLiteral {
                    elements: vec![],
                    meta: Meta::new(),
                },
            ),
            decl("i", int_lit(0, &m)),
            fill,
            Statement::Return {
                value: Some(var("a", &m)),
                meta: Meta::new(),
            },
        ],
        ..Default::default()
    }
}
