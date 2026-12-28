//! Kotlin to CAST lowering.
//!
//! Subset: top-level functions with `fun main()` as the entry point; `val` /
//! `var` of type `Int` / `Long` / `Double` / `Boolean` / `String` (stated or
//! inferred) and one-dimensional arrays of those; arithmetic, comparison and
//! logic; `if` / `else` as a statement and as an expression; `while`; `for`
//! over `a..b`, `a..<b`, `a until b`, `a downTo b` and arrays; `return`; calls
//! to top-level functions; string templates; `print` / `println`;
//! `intArrayOf` / `arrayOf` and friends, `IntArray(n)` and friends, indexing
//! and `.size`; `.toLong()` and `.toDouble()`.
//!
//! The walker tracks static types, because Kotlin's meaning depends on them:
//! `Int` arithmetic wraps at 32 bits and nothing converts implicitly (only an
//! integer literal takes the expected `Long`). Anything outside the subset is
//! an error naming the construct and the line; nothing is dropped.
//!
//! Four quirks of the grammar are undone here:
//! - a prefix operator binds tighter than `.`, `[]` and `()`, so `!f(x)`
//!   parses as `(!f)(x)`; see [`Lowerer::postfix`];
//! - `$name` in a string is not an interpolation node; see [`Lowerer::template`];
//! - an operator at the start of a line joins the line above, where Kotlin ends
//!   the expression there; it is refused outside brackets;
//! - `true`, `false`, `null`, `break` and `continue` parse as identifiers.

use anyhow::{anyhow, Result};
use crush_cast::{self as ast, CastType, Expression, Statement};
use crush_walker_core::BaseWalker;
use std::collections::{HashMap, HashSet};
use tree_sitter::{Node, Tree};

type Meta = HashMap<String, serde_json::Value>;

/// Prefix of lowered function names, so a Kotlin function called `len` is never
/// taken for the Crush builtin, nor for a local of the same name.
const FUNCTION: &str = "__kotlin_f_";
/// The helper behind `IntArray(n)`.
const NEW_ARRAY: &str = "__kotlin_new_array";
/// The helpers behind `a[i]` and `a[i] = v`. The VM takes an index from the end
/// when it is negative, so Kotlin's bounds check has to be spelled out.
const LOAD: &str = "__kotlin_load";
const STORE: &str = "__kotlin_store";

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
    Unit,
    One(Scalar),
    /// `boxed` tells `Array<Int>` from `IntArray`: they are different types.
    Array {
        element: Scalar,
        boxed: bool,
    },
}

const INT: Type = Type::One(Scalar::Int);
const LONG: Type = Type::One(Scalar::Long);
const DOUBLE: Type = Type::One(Scalar::Double);
const BOOLEAN: Type = Type::One(Scalar::Boolean);
const STRING: Type = Type::One(Scalar::Str);

impl Scalar {
    fn name(self) -> &'static str {
        match self {
            Scalar::Int => "Int",
            Scalar::Long => "Long",
            Scalar::Double => "Double",
            Scalar::Boolean => "Boolean",
            Scalar::Str => "String",
        }
    }

    fn from_name(name: &str) -> Option<Scalar> {
        Some(match name {
            "Int" => Scalar::Int,
            "Long" => Scalar::Long,
            "Double" => Scalar::Double,
            "Boolean" => Scalar::Boolean,
            "String" => Scalar::Str,
            _ => return None,
        })
    }
}

impl Type {
    fn name(self) -> String {
        match self {
            Type::Unit => "Unit".to_string(),
            Type::One(s) => s.name().to_string(),
            Type::Array {
                element,
                boxed: true,
            } => format!("Array<{}>", element.name()),
            Type::Array { element, .. } => format!("{}Array", element.name()),
        }
    }

    fn is_numeric(self) -> bool {
        matches!(self, INT | LONG | DOUBLE)
    }
}

/// A lowered expression. `pre` holds the statements that must run before
/// `expr` is evaluated: CAST has no conditional expression, so an `if` used as
/// a value becomes statements that assign a temporary.
struct Val {
    pre: Vec<Statement>,
    expr: Expression,
    ty: Type,
}

impl Val {
    fn new(expr: Expression, ty: Type) -> Val {
        Val {
            pre: Vec::new(),
            expr,
            ty,
        }
    }
}

#[derive(Clone, Copy)]
struct Declared<'t> {
    node: Node<'t>,
}

struct Signature {
    params: Vec<(String, Type)>,
    /// `None` until inferred from an expression body.
    ret: Option<Type>,
}

fn at(node: Node, message: impl std::fmt::Display) -> anyhow::Error {
    anyhow!("kotlin: line {}: {message}", node.start_position().row + 1)
}

fn unsupported(node: Node, what: impl std::fmt::Display) -> anyhow::Error {
    at(
        node,
        format!("{what} is not supported by the Crush Kotlin walker"),
    )
}

/// The Kotlin name of a construct outside the subset.
fn describe(node: Node) -> String {
    match node.kind() {
        "when_expression" => "`when`",
        "class_declaration" => "a class or interface",
        "object_declaration" | "object_literal" => "`object`",
        "property_declaration" => "a top-level property",
        "type_alias" => "`typealias`",
        "import" => "`import`",
        "do_while_statement" => "`do`/`while`",
        "try_expression" => "`try`",
        "throw_expression" => "`throw`",
        "lambda_literal" | "annotated_lambda" => "a lambda",
        "anonymous_function" => "an anonymous function",
        "character_literal" => "a `Char` literal",
        "multiline_string_literal" => "a raw string",
        "in_expression" => "`in`",
        "is_expression" => "`is`",
        "as_expression" => "`as`",
        "range_expression" => "a range outside `for`",
        "infix_expression" => "this infix call",
        "function_declaration" => "a local function",
        "nullable_type" => "a nullable type",
        other => return format!("`{other}`"),
    }
    .to_string()
}

/// Children without comments.
fn children(node: Node) -> Vec<Node> {
    let mut cursor = node.walk();
    let all = node.children(&mut cursor);
    all.filter(|c| !c.is_extra()).collect()
}

/// Named children without comments.
fn parts(node: Node) -> Vec<Node> {
    children(node)
        .into_iter()
        .filter(|c| c.is_named())
        .collect()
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

/// Whether newlines inside `node` are ignored, as between `(` and `)`.
fn bracketed(mut node: Node) -> bool {
    while let Some(parent) = node.parent() {
        match parent.kind() {
            "parenthesized_expression"
            | "value_arguments"
            | "index_expression"
            | "interpolation" => return true,
            "if_expression" | "while_statement"
                if parent.child_by_field_name("condition") == Some(node) =>
            {
                return true;
            }
            "block" | "function_body" => return false,
            _ => node = parent,
        }
    }
    false
}

/// A prefix operator application: `(operator, operand)`.
fn prefix_operator(node: Node) -> Option<(&'static str, Node)> {
    if node.kind() != "unary_expression" {
        return None;
    }
    let operator = node.child_by_field_name("operator")?;
    let argument = node.child_by_field_name("argument")?;
    (operator.start_byte() < argument.start_byte()).then(|| (operator.kind(), argument))
}

fn int_lit(value: i64, meta: &Meta) -> Expression {
    Expression::IntLiteral {
        value,
        meta: meta.clone(),
    }
}

fn bool_lit(value: bool, meta: &Meta) -> Expression {
    Expression::BoolLiteral {
        value,
        meta: meta.clone(),
    }
}

fn str_lit(value: &str, meta: &Meta) -> Expression {
    Expression::StringLiteral {
        value: value.to_string(),
        meta: meta.clone(),
    }
}

/// What a temporary holds before it is assigned. It has the temporary's type:
/// the compiler checks types from the declaration, and refuses `1 < null`.
fn placeholder(ty: Type, meta: &Meta) -> Expression {
    match ty {
        DOUBLE => Expression::FloatLiteral {
            value: 0.0,
            meta: meta.clone(),
        },
        BOOLEAN => bool_lit(false, meta),
        STRING => str_lit("", meta),
        Type::Array { .. } => Expression::ArrayLiteral {
            elements: vec![],
            meta: meta.clone(),
        },
        _ => int_lit(0, meta),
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

fn unary(op: &str, operand: Expression, meta: &Meta) -> Expression {
    Expression::UnaryOp {
        operator: op.to_string(),
        operand: Box::new(operand),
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

fn declare_stmt(name: &str, value: Expression, meta: &Meta) -> Statement {
    Statement::VarDecl {
        name: name.to_string(),
        value,
        type_hint: CastType::Any,
        meta: meta.clone(),
    }
}

fn assign_stmt(name: &str, value: Expression, meta: &Meta) -> Statement {
    Statement::Assign {
        target: name.to_string(),
        value,
        meta: meta.clone(),
    }
}

fn if_stmt(
    condition: Expression,
    then_body: Vec<Statement>,
    else_body: Option<Vec<Statement>>,
    meta: &Meta,
) -> Statement {
    Statement::If {
        condition,
        then_body,
        else_body,
        meta: meta.clone(),
    }
}

fn while_stmt(condition: Expression, body: Vec<Statement>, meta: &Meta) -> Statement {
    Statement::While {
        condition: Box::new(condition),
        body,
        meta: meta.clone(),
    }
}

/// Reduce an `Int` result to 32 bits, two's complement.
fn wrap(ty: Type, value: Expression, meta: &Meta) -> Expression {
    if ty != INT {
        return value;
    }
    let signed = bool_lit(true, meta);
    call(
        "__crush_rust_int_cast__",
        vec![value, int_lit(32, meta), signed],
        meta,
    )
}

/// Kotlin converts nothing implicitly.
fn expect(node: Node, value: Val, ty: Type) -> Result<Val> {
    if value.ty == ty {
        return Ok(value);
    }
    Err(at(
        node,
        format!("incompatible types: {} to {}", value.ty.name(), ty.name()),
    ))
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

struct Lowerer<'a, 't> {
    base: BaseWalker<'a>,
    source: &'a [u8],
    file_name: &'a str,
    declared: HashMap<String, Declared<'t>>,
    signatures: HashMap<String, Signature>,
    functions: HashMap<String, ast::Function>,
    lowering: HashSet<String>,
    scopes: Vec<HashMap<String, (Type, bool)>>,
    /// The return type of the function being lowered.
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
    let mut lowerer = Lowerer {
        base: BaseWalker::new(source),
        source,
        file_name,
        declared: HashMap::new(),
        signatures: HashMap::new(),
        functions: HashMap::new(),
        lowering: HashSet::new(),
        scopes: Vec::new(),
        ret: Type::Unit,
        temps: 0,
        uses_new_array: false,
        uses_load: false,
        uses_store: false,
    };

    // Signatures first: a function may call one declared below it.
    let mut order = Vec::new();
    for node in parts(root) {
        match node.kind() {
            "package_header" => {}
            "function_declaration" => order.push(lowerer.signature(node)?),
            _ => return Err(unsupported(node, describe(node))),
        }
    }
    if !lowerer.declared.contains_key("main") {
        return Err(at(root, format!("no `fun main()` in {file_name}")));
    }
    for name in order {
        lowerer.function(&name)?;
    }
    for (used, name, helper) in [
        (
            lowerer.uses_new_array,
            NEW_ARRAY,
            new_array_helper as fn() -> ast::Function,
        ),
        (lowerer.uses_load, LOAD, load_helper),
        (lowerer.uses_store, STORE, store_helper),
    ] {
        if used {
            lowerer.functions.insert(name.to_string(), helper());
        }
    }
    Ok(ast::Program {
        cast_version: crush_cast::CAST_VERSION.to_string(),
        entry: "main".to_string(),
        lang: Some("kotlin".to_string()),
        functions: lowerer.functions,
        ..Default::default()
    })
}

impl<'a, 't> Lowerer<'a, 't> {
    fn text(&self, node: Node) -> Result<String> {
        Ok(self.base.text(node)?.to_string())
    }

    fn meta(&self, node: Node) -> Meta {
        self.base.create_meta(node, "kotlin", self.file_name)
    }

    fn temp(&mut self) -> String {
        self.temps += 1;
        format!("__kotlin_t{}", self.temps)
    }

    // ── Declarations ────────────────────────────────────────────────────

    fn signature(&mut self, node: Node<'t>) -> Result<String> {
        let name_node = field(node, "name")?;
        let name = self.local_name(name_node)?;
        let mut params = Vec::new();
        let mut ret = None;
        let mut body = None;
        let mut colon = false;
        for child in children(node) {
            match child.kind() {
                "fun" => {}
                "modifiers" => {
                    for modifier in children(child) {
                        let text = self.text(modifier)?;
                        if !matches!(text.as_str(), "public" | "private" | "internal") {
                            return Err(unsupported(modifier, format!("`{text}` here")));
                        }
                    }
                }
                _ if child == name_node => {}
                "function_value_parameters" => params = self.parameters(child)?,
                ":" if child.start_byte() > name_node.start_byte() => colon = true,
                "function_body" => body = Some(child),
                _ if colon => ret = Some(self.ty(child)?),
                "type_parameters" => return Err(unsupported(child, "a generic function")),
                "user_type" | "nullable_type" | "parenthesized_type" | "." => {
                    return Err(unsupported(child, "an extension function"))
                }
                _ => return Err(unsupported(child, describe(child))),
            }
        }
        let Some(body) = body else {
            return Err(unsupported(node, "a function without a body"));
        };
        // A block body without a return type is `Unit`; `= expr` infers it.
        if ret.is_none() && children(body).first().map(|c| c.kind()) == Some("block") {
            ret = Some(Type::Unit);
        }
        if name == "main" && (!params.is_empty() || !matches!(ret, None | Some(Type::Unit))) {
            return Err(unsupported(node, "a `main` other than `fun main()`"));
        }
        if self
            .declared
            .insert(name.clone(), Declared { node })
            .is_some()
        {
            return Err(unsupported(node, format!("overloading `{name}`")));
        }
        self.signatures
            .insert(name.clone(), Signature { params, ret });
        Ok(name)
    }

    fn parameters(&self, node: Node) -> Result<Vec<(String, Type)>> {
        let mut params: Vec<(String, Type)> = Vec::new();
        for child in children(node) {
            match child.kind() {
                "(" | ")" | "," => {}
                "parameter" => {
                    let [name, colon, ty] = children(child)[..] else {
                        return Err(unsupported(child, "this parameter"));
                    };
                    if colon.kind() != ":" {
                        return Err(unsupported(child, "this parameter"));
                    }
                    let name = self.local_name(name)?;
                    if params.iter().any(|p| p.0 == name) {
                        return Err(at(child, format!("`{name}` is already defined")));
                    }
                    params.push((name, self.ty(ty)?));
                }
                "parameter_modifiers" => return Err(unsupported(child, "`vararg` or a modifier")),
                _ => return Err(unsupported(child, "a default argument")),
            }
        }
        Ok(params)
    }

    /// Lower the function `name`, once. Returns its return type.
    fn function(&mut self, name: &str) -> Result<Type> {
        let node = self.declared[name].node;
        let lowered = if name == "main" {
            name.to_string()
        } else {
            format!("{FUNCTION}{name}")
        };
        if self.functions.contains_key(&lowered) {
            return Ok(self.signatures[name].ret.expect("lowered"));
        }
        if !self.lowering.insert(name.to_string()) {
            return self.signatures[name].ret.ok_or_else(|| {
                at(
                    node,
                    format!("recursive function `{name}` needs a return type"),
                )
            });
        }
        let params = self.signatures[name].params.clone();
        let declared = self.signatures[name].ret;
        let scope = params.iter().map(|(n, t)| (n.clone(), (*t, false)));
        let outer_scopes = std::mem::replace(&mut self.scopes, vec![scope.collect()]);
        let outer_ret = std::mem::replace(&mut self.ret, declared.unwrap_or(Type::Unit));

        let body_node = parts(node)
            .into_iter()
            .find(|c| c.kind() == "function_body")
            .expect("checked in `signature`");
        let meta = self.meta(body_node);
        let inner = *parts(body_node)
            .first()
            .ok_or_else(|| at(body_node, "empty function body"))?;
        let (body, ret) = if inner.kind() == "block" {
            let body = self.block(inner)?;
            let ret = self.ret;
            if ret != Type::Unit && !always_returns(&body) {
                return Err(at(node, format!("missing return in `{name}`")));
            }
            (body, ret)
        } else if self.is_unit_expression(inner)?
            || (declared == Some(Type::Unit) && inner.kind() == "if_expression")
        {
            if !matches!(declared, None | Some(Type::Unit)) {
                return Err(at(inner, "incompatible types: Unit"));
            }
            (self.statement(inner)?, Type::Unit)
        } else if declared == Some(Type::Unit) {
            return Err(at(inner, "incompatible types: a value in a Unit function"));
        } else {
            let mut value = self.expression(inner, declared)?;
            if let Some(ty) = declared {
                value = expect(inner, value, ty)?;
            }
            let mut body = value.pre;
            body.push(Statement::Return {
                value: Some(value.expr),
                meta,
            });
            (body, value.ty)
        };

        self.scopes = outer_scopes;
        self.ret = outer_ret;
        self.signatures.get_mut(name).expect("declared").ret = Some(ret);
        let function = ast::Function {
            params: params.into_iter().map(|p| (p.0, CastType::Any)).collect(),
            body,
            meta: self.meta(node),
            ..Default::default()
        };
        self.functions.insert(lowered, function);
        Ok(ret)
    }

    /// Whether an expression body is a `Unit` one: a call that returns nothing.
    fn is_unit_expression(&mut self, node: Node<'t>) -> Result<bool> {
        if node.kind() != "call_expression" {
            return Ok(false);
        }
        let Some(&callee) = parts(node).first() else {
            return Ok(false);
        };
        if callee.kind() != "identifier" {
            return Ok(false);
        }
        let name = self.text(callee)?;
        if self.declared.contains_key(&name) {
            return Ok(self.return_type(&name)? == Type::Unit);
        }
        Ok(name == "println" || name == "print")
    }

    fn return_type(&mut self, name: &str) -> Result<Type> {
        match self.signatures[name].ret {
            Some(ret) => Ok(ret),
            None => self.function(name),
        }
    }

    fn ty(&self, node: Node) -> Result<Type> {
        let text = self.text(node)?;
        let refused = || unsupported(node, format!("type `{text}`"));
        if node.kind() == "nullable_type" {
            return Err(unsupported(node, format!("a nullable type (`{text}`)")));
        }
        if node.kind() != "user_type" {
            return Err(refused());
        }
        let inner = parts(node);
        let name = self.text(*inner.first().ok_or_else(refused)?)?;
        match inner[1..] {
            [] => {
                if let Some(scalar) = Scalar::from_name(&name) {
                    return Ok(Type::One(scalar));
                }
                if name == "Unit" {
                    return Ok(Type::Unit);
                }
                match name.strip_suffix("Array").and_then(Scalar::from_name) {
                    Some(element) if element != Scalar::Str => Ok(Type::Array {
                        element,
                        boxed: false,
                    }),
                    _ => Err(refused()),
                }
            }
            [arguments] if name == "Array" && arguments.kind() == "type_arguments" => {
                let [projection] = parts(arguments)[..] else {
                    return Err(refused());
                };
                let [argument] = children(projection)[..] else {
                    return Err(refused());
                };
                match self.ty(argument)? {
                    Type::One(element) => Ok(Type::Array {
                        element,
                        boxed: true,
                    }),
                    _ => Err(refused()),
                }
            }
            _ => Err(refused()),
        }
    }

    // ── Names and scopes ────────────────────────────────────────────────

    fn local_name(&self, node: Node) -> Result<String> {
        let name = self.text(node)?;
        if node.kind() != "identifier" || name.starts_with('`') {
            return Err(unsupported(node, format!("the name `{name}`")));
        }
        if name.starts_with("__") {
            return Err(unsupported(node, "a name starting with `__`"));
        }
        if matches!(
            name.as_str(),
            "_" | "true" | "false" | "null" | "this" | "super" | "break" | "continue"
        ) {
            return Err(unsupported(node, format!("the name `{name}`")));
        }
        Ok(name)
    }

    fn lookup(&self, name: &str) -> Option<(Type, bool)> {
        self.scopes.iter().rev().find_map(|s| s.get(name).copied())
    }

    fn declare(&mut self, node: Node, name: &str, ty: Type, mutable: bool) -> Result<()> {
        if self.lookup(name).is_some() {
            return Err(at(
                node,
                format!("`{name}` is already defined (shadowing is not supported)"),
            ));
        }
        self.scopes
            .last_mut()
            .expect("inside a function")
            .insert(name.to_string(), (ty, mutable));
        Ok(())
    }

    // ── Statements ──────────────────────────────────────────────────────

    /// The statements of a block or of a single statement, in a new scope.
    fn block(&mut self, node: Node<'t>) -> Result<Vec<Statement>> {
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

    fn statement(&mut self, node: Node<'t>) -> Result<Vec<Statement>> {
        let meta = self.meta(node);
        match node.kind() {
            "block" => self.block(node),
            "property_declaration" => self.declaration(node),
            "assignment" => {
                let operator = field(node, "operator")?.kind();
                let op = match operator {
                    "=" => None,
                    "+=" | "-=" | "*=" | "/=" | "%=" => Some(&operator[..1]),
                    other => return Err(unsupported(node, format!("`{other}`"))),
                };
                let right = field(node, "right")?;
                let left = field(node, "left")?;
                if field(node, "operator")?.start_position().row != left.end_position().row {
                    return Err(unsupported(
                        node,
                        format!("`{operator}` at the start of a line"),
                    ));
                }
                self.assign(node, field(node, "left")?, op, Some(right))
            }
            "unary_expression" => {
                let operator = field(node, "operator")?.kind();
                if operator != "++" && operator != "--" {
                    return Err(unsupported(node, "an expression whose value is unused"));
                }
                self.assign(node, field(node, "argument")?, Some(&operator[..1]), None)
            }
            "if_expression" => {
                let (condition, then_node, else_node) = self.if_parts(node)?;
                let condition = self.condition(condition)?;
                let then_body = match then_node {
                    Some(then_node) => self.block(then_node)?,
                    None => Vec::new(),
                };
                let else_body = match else_node {
                    Some(else_node) => Some(self.block(else_node)?),
                    None => None,
                };
                let mut out = condition.pre;
                out.push(if_stmt(condition.expr, then_body, else_body, &meta));
                Ok(out)
            }
            "while_statement" => self.while_loop(node, meta),
            "for_statement" => self.for_loop(node, meta),
            "return_expression" => {
                if children(node).first().map(|c| c.kind()) != Some("return") {
                    return Err(unsupported(node, "a labelled `return`"));
                }
                let (mut out, value) = match parts(node).first() {
                    None if self.ret == Type::Unit => (Vec::new(), None),
                    None => return Err(at(node, "`return` without a value")),
                    Some(_) if self.ret == Type::Unit => {
                        return Err(at(node, "`return` with a value in a Unit function"))
                    }
                    Some(&child) => {
                        let value = self.value_as(child, self.ret)?;
                        (value.pre, Some(value.expr))
                    }
                };
                out.push(Statement::Return { value, meta });
                Ok(out)
            }
            "call_expression" => {
                let value = self.expression_or_unit(node, None)?;
                let mut out = value.pre;
                out.push(Statement::ExprStmt {
                    expr: value.expr,
                    meta,
                });
                Ok(out)
            }
            "identifier" => {
                let name = self.text(node)?;
                if name == "break" || name == "continue" {
                    return Err(unsupported(node, format!("`{name}`")));
                }
                Err(unsupported(node, "an expression whose value is unused"))
            }
            // `++a[0]` parses as `(++a)[0]`: lowering it names the operator.
            "index_expression" | "navigation_expression" => {
                self.expression_or_unit(node, None)?;
                Err(unsupported(node, "an expression whose value is unused"))
            }
            "labeled_expression" => Err(unsupported(node, "a label")),
            "binary_expression"
            | "parenthesized_expression"
            | "number_literal"
            | "float_literal"
            | "string_literal" => Err(unsupported(node, "an expression whose value is unused")),
            _ => Err(unsupported(node, describe(node))),
        }
    }

    fn declaration(&mut self, node: Node<'t>) -> Result<Vec<Statement>> {
        let mut mutable = false;
        let mut variable = None;
        let mut value = None;
        let mut equals = false;
        for child in children(node) {
            match child.kind() {
                "val" => {}
                "var" => mutable = true,
                "variable_declaration" => variable = Some(child),
                "=" => equals = true,
                ";" => {}
                "multi_variable_declaration" => {
                    return Err(unsupported(child, "destructuring"));
                }
                _ if equals && value.is_none() => value = Some(child),
                "modifiers" => {
                    let text = self.text(child)?;
                    return Err(unsupported(child, format!("`{text}` here")));
                }
                "property_delegate" => return Err(unsupported(child, "`by` delegation")),
                _ => return Err(unsupported(child, describe(child))),
            }
        }
        let variable = variable.ok_or_else(|| at(node, "a declaration without a name"))?;
        let (name, declared) = self.variable(variable)?;
        let Some(value_node) = value else {
            return Err(unsupported(node, "a declaration without a value"));
        };
        let value = match declared {
            Some(ty) => self.value_as(value_node, ty)?,
            None => self.expression(value_node, None)?,
        };
        if value.ty == Type::Unit {
            return Err(at(node, "a Unit value"));
        }
        self.declare(node, &name, value.ty, mutable)?;
        let mut out = value.pre;
        out.push(declare_stmt(&name, value.expr, &self.meta(node)));
        Ok(out)
    }

    /// `name` or `name: Type`.
    fn variable(&self, node: Node) -> Result<(String, Option<Type>)> {
        match children(node)[..] {
            [name] => Ok((self.local_name(name)?, None)),
            [name, colon, ty] if colon.kind() == ":" => {
                Ok((self.local_name(name)?, Some(self.ty(ty)?)))
            }
            _ => Err(unsupported(node, "this declaration")),
        }
    }

    /// `target = value`, `target op= value`, or with no value `target op= 1`.
    fn assign(
        &mut self,
        node: Node<'t>,
        target: Node<'t>,
        op: Option<&str>,
        value: Option<Node<'t>>,
    ) -> Result<Vec<Statement>> {
        let meta = self.meta(node);
        match target.kind() {
            "identifier" => {
                let name = self.text(target)?;
                let (ty, mutable) = self
                    .lookup(&name)
                    .ok_or_else(|| at(target, format!("unknown variable `{name}`")))?;
                if !mutable {
                    return Err(at(node, format!("`{name}` is a val: cannot be reassigned")));
                }
                let Some(op) = op else {
                    let value = self.value_as(value.expect("`=` has a value"), ty)?;
                    let mut out = value.pre;
                    out.push(assign_stmt(&name, value.expr, &meta));
                    return Ok(out);
                };
                let current = Val::new(var(&name, &meta), ty);
                let right = self.step_or(node, value, ty, &meta)?;
                let result = self.operate(node, op, current, right, &meta)?;
                let result = expect(node, result, ty)?;
                let mut out = result.pre;
                out.push(assign_stmt(&name, result.expr, &meta));
                Ok(out)
            }
            "index_expression" => {
                let (array, index, element) = self.element(target)?;
                let (mut out, array, index) = match op {
                    None => {
                        let value = self.value_as(value.expect("`=` has a value"), element)?;
                        let (mut out, mut values) = self.sequence(vec![array, index, value], &meta);
                        let value = values.pop().expect("three");
                        let index = values.pop().expect("three");
                        let array = values.pop().expect("three");
                        out.push(self.store(array, index, value, meta));
                        return Ok(out);
                    }
                    Some(_) => {
                        // The array and index are evaluated once, left to right.
                        let (mut out, mut values) = self.sequence(vec![array, index], &meta);
                        let index = values.pop().expect("two");
                        let array = values.pop().expect("two");
                        let array_temp = self.temp();
                        let index_temp = self.temp();
                        out.push(declare_stmt(&array_temp, array, &meta));
                        out.push(declare_stmt(&index_temp, index, &meta));
                        (out, var(&array_temp, &meta), var(&index_temp, &meta))
                    }
                };
                let op = op.expect("compound");
                let current = Val::new(self.load(array.clone(), index.clone(), &meta), element);
                let right = self.step_or(node, value, element, &meta)?;
                let result = self.operate(node, op, current, right, &meta)?;
                let result = expect(node, result, element)?;
                out.extend(result.pre);
                out.push(self.store(array, index, result.expr, meta));
                Ok(out)
            }
            _ => Err(unsupported(
                target,
                format!("assigning to `{}`", self.text(target)?),
            )),
        }
    }

    fn load(&mut self, array: Expression, index: Expression, meta: &Meta) -> Expression {
        self.uses_load = true;
        call(LOAD, vec![array, index], meta)
    }

    fn store(
        &mut self,
        array: Expression,
        index: Expression,
        value: Expression,
        meta: Meta,
    ) -> Statement {
        self.uses_store = true;
        Statement::ExprStmt {
            expr: call(STORE, vec![array, index, value], &meta),
            meta,
        }
    }

    /// The right side of `op=`, or the `1` of `++` / `--`.
    fn step_or(
        &mut self,
        node: Node,
        value: Option<Node<'t>>,
        ty: Type,
        meta: &Meta,
    ) -> Result<Val> {
        match value {
            Some(value) => self.expression(value, None),
            None if ty.is_numeric() => Ok(Val::new(int_lit(1, meta), INT)),
            None => Err(at(node, format!("`++` on {}", ty.name()))),
        }
    }

    fn while_loop(&mut self, node: Node<'t>, meta: Meta) -> Result<Vec<Statement>> {
        let condition_node = field(node, "condition")?;
        let mut body_node = None;
        let mut closed = false;
        for child in children(node) {
            match child.kind() {
                "label" => return Err(unsupported(child, "a label")),
                ")" => closed = true,
                ";" => {}
                _ if closed => body_node = Some(child),
                _ => {}
            }
        }
        let condition = self.condition(condition_node)?;
        let mut body = match body_node {
            Some(body_node) => self.block(body_node)?,
            None => Vec::new(),
        };
        if condition.pre.is_empty() {
            return Ok(vec![while_stmt(condition.expr, body, &meta)]);
        }
        // The condition needs statements: run them again after the body.
        let flag = self.temp();
        let mut out = condition.pre.clone();
        out.push(declare_stmt(&flag, condition.expr.clone(), &meta));
        body.extend(condition.pre);
        body.push(assign_stmt(&flag, condition.expr, &meta));
        out.push(while_stmt(var(&flag, &meta), body, &meta));
        Ok(out)
    }

    fn for_loop(&mut self, node: Node<'t>, meta: Meta) -> Result<Vec<Statement>> {
        let mut variable = None;
        let mut iterable = None;
        let mut body_node = None;
        let (mut after_in, mut closed) = (false, false);
        for child in children(node) {
            match child.kind() {
                "for" | "(" => {}
                "label" => return Err(unsupported(child, "a label")),
                "annotation" => return Err(unsupported(child, "an annotation")),
                "variable_declaration" if !after_in => variable = Some(child),
                "multi_variable_declaration" => {
                    return Err(unsupported(child, "destructuring"));
                }
                "in" if !after_in => after_in = true,
                ")" => closed = true,
                _ if closed => body_node = Some(child),
                _ => iterable = Some(child),
            }
        }
        let variable = variable.ok_or_else(|| at(node, "`for` without a variable"))?;
        let iterable = iterable.ok_or_else(|| at(node, "`for` without a range"))?;
        let (name, declared) = self.variable(variable)?;
        let meta = &meta;

        // `(start, operator, end)` when the iterable is a range.
        let range = match iterable.kind() {
            "range_expression" => {
                let [start, operator, end] = children(iterable)[..] else {
                    return Err(unsupported(iterable, "this range"));
                };
                Some((start, operator.kind().to_string(), end))
            }
            "infix_expression" => {
                let [start, operator, end] = children(iterable)[..] else {
                    return Err(unsupported(iterable, "this range"));
                };
                let operator = self.text(operator)?;
                if operator != "until" && operator != "downTo" {
                    return Err(unsupported(iterable, format!("`{operator}`")));
                }
                Some((start, operator, end))
            }
            _ => None,
        };

        let mut out;
        let element;
        let mut array = None;
        let mut bounds = None;
        match range {
            Some((start, operator, end)) => {
                let start_value = self.expression(start, None)?;
                let end_value = self.expression(end, None)?;
                for (node, ty) in [(start, start_value.ty), (end, end_value.ty)] {
                    if ty != INT && ty != LONG {
                        return Err(unsupported(node, format!("a range of {}", ty.name())));
                    }
                }
                element = if start_value.ty == LONG || end_value.ty == LONG {
                    LONG
                } else {
                    INT
                };
                let (pre, mut values) = self.sequence(vec![start_value, end_value], meta);
                out = pre;
                let end = values.pop().expect("two");
                let start = values.pop().expect("two");
                bounds = Some((start, operator, end));
            }
            None => {
                let value = self.expression(iterable, None)?;
                let Type::Array { element: of, .. } = value.ty else {
                    return Err(unsupported(
                        iterable,
                        format!("`for` over {}", value.ty.name()),
                    ));
                };
                element = Type::One(of);
                out = value.pre;
                array = Some(value.expr);
            }
        }
        if declared.is_some_and(|d| d != element) {
            return Err(at(
                variable,
                format!("the loop variable is {}", element.name()),
            ));
        }

        self.scopes.push(HashMap::new());
        self.declare(variable, &name, element, false)?;
        let mut body = match body_node {
            Some(body_node) if body_node.kind() != ";" => self.block(body_node)?,
            _ => Vec::new(),
        };
        self.scopes.pop();

        if let Some(array) = array {
            out.push(Statement::For {
                variable: name,
                iterable: Box::new(array),
                body,
                meta: meta.clone(),
            });
            return Ok(out);
        }

        // A counted loop. It decides whether to step before stepping, so a
        // range ending at the type's limit never overflows.
        let (start, operator, end) = bounds.expect("a range");
        let (first, again, step) = match operator.as_str() {
            ".." => ("<=", "<", "+"),
            "downTo" => (">=", ">", "-"),
            _ => ("<", "<", "+"),
        };
        let inclusive = operator == ".." || operator == "downTo";
        let (counter, limit, more) = (self.temp(), self.temp(), self.temp());
        out.push(declare_stmt(&counter, start, meta));
        out.push(declare_stmt(&limit, end, meta));
        let test = binary(first, var(&counter, meta), var(&limit, meta), meta);
        out.push(declare_stmt(&more, test, meta));
        body.insert(0, declare_stmt(&name, var(&counter, meta), meta));
        let next = binary(step, var(&counter, meta), int_lit(1, meta), meta);
        // Exclusive: go on while the next value is still below the limit.
        let left = if inclusive {
            var(&counter, meta)
        } else {
            next.clone()
        };
        let test = binary(again, left, var(&limit, meta), meta);
        body.push(assign_stmt(&more, test, meta));
        body.push(if_stmt(
            var(&more, meta),
            vec![assign_stmt(&counter, next, meta)],
            None,
            meta,
        ));
        out.push(while_stmt(var(&more, meta), body, meta));
        Ok(out)
    }

    // ── Expressions ─────────────────────────────────────────────────────

    fn condition(&mut self, node: Node<'t>) -> Result<Val> {
        let value = self.expression(node, None)?;
        if value.ty != BOOLEAN {
            return Err(at(
                node,
                format!("condition is {}, not Boolean", value.ty.name()),
            ));
        }
        Ok(value)
    }

    /// An expression used as a value of type `ty`.
    fn value_as(&mut self, node: Node<'t>, ty: Type) -> Result<Val> {
        let value = self.expression(node, Some(ty))?;
        expect(node, value, ty)
    }

    /// An expression that has a value. `expected` types integer literals and
    /// empty arrays; it converts nothing.
    fn expression(&mut self, node: Node<'t>, expected: Option<Type>) -> Result<Val> {
        let value = self.expression_or_unit(node, expected)?;
        if value.ty == Type::Unit {
            return Err(at(node, "a Unit call used as a value"));
        }
        Ok(value)
    }

    fn expression_or_unit(&mut self, node: Node<'t>, expected: Option<Type>) -> Result<Val> {
        let (prefixes, mut value) = self.postfix(node, expected)?;
        for (operator, at_node) in prefixes.into_iter().rev() {
            let meta = self.meta(at_node);
            let ty = value.ty;
            value.expr = match operator {
                "-" if ty.is_numeric() => wrap(ty, unary("-", value.expr, &meta), &meta),
                "+" if ty.is_numeric() => value.expr,
                "!" if ty == BOOLEAN => unary("!", value.expr, &meta),
                "++" | "--" => {
                    return Err(unsupported(
                        at_node,
                        format!("`{operator}` used as a value or before an index"),
                    ))
                }
                _ => {
                    return Err(unsupported(
                        at_node,
                        format!("`{operator}` on {}", ty.name()),
                    ))
                }
            };
        }
        Ok(value)
    }

    /// A value and the prefix operators still to apply to it, outermost first.
    ///
    /// The grammar binds a prefix operator tighter than `.`, `[]` and `()`;
    /// Kotlin binds it looser. So the operators are carried out past every
    /// postfix and applied by the caller. Parentheses stop them.
    fn postfix(
        &mut self,
        node: Node<'t>,
        expected: Option<Type>,
    ) -> Result<(Vec<(&'static str, Node<'t>)>, Val)> {
        let meta = self.meta(node);
        if let Some((operator, argument)) = prefix_operator(node) {
            if operator == "-" && argument.kind() == "number_literal" {
                return Ok((Vec::new(), self.integer(argument, true, expected)?));
            }
            let (mut prefixes, value) = self.postfix(argument, expected)?;
            prefixes.insert(0, (operator, node));
            return Ok((prefixes, value));
        }
        match node.kind() {
            "index_expression" => {
                let (prefixes, array, index, element) = self.element_parts(node)?;
                let (pre, mut values) = self.sequence(vec![array, index], &meta);
                let index = values.pop().expect("two");
                let array = values.pop().expect("two");
                let expr = self.load(array, index, &meta);
                Ok((
                    prefixes,
                    Val {
                        pre,
                        expr,
                        ty: element,
                    },
                ))
            }
            "navigation_expression" => {
                let (receiver, name) = self.navigation(node)?;
                let (prefixes, value) = self.postfix(receiver, None)?;
                if name != "size" || !matches!(value.ty, Type::Array { .. }) {
                    return Err(unsupported(
                        node,
                        format!("`.{name}` on {}", value.ty.name()),
                    ));
                }
                let expr = capability("len", vec![value.expr], &meta);
                Ok((
                    prefixes,
                    Val {
                        pre: value.pre,
                        expr,
                        ty: INT,
                    },
                ))
            }
            "call_expression" => self.invocation(node, expected),
            "unary_expression" => {
                let operator = field(node, "operator")?.kind();
                Err(unsupported(node, format!("`{operator}` used as a value")))
            }
            _ => Ok((Vec::new(), self.primary(node, expected)?)),
        }
    }

    fn primary(&mut self, node: Node<'t>, expected: Option<Type>) -> Result<Val> {
        let meta = self.meta(node);
        match node.kind() {
            "parenthesized_expression" => {
                let inner = *parts(node)
                    .first()
                    .ok_or_else(|| at(node, "empty parentheses"))?;
                self.expression_or_unit(inner, expected)
            }
            "identifier" => {
                let name = self.text(node)?;
                match name.as_str() {
                    "true" | "false" => Ok(Val::new(bool_lit(name == "true", &meta), BOOLEAN)),
                    "null" | "this" | "break" | "continue" => {
                        Err(unsupported(node, format!("`{name}`")))
                    }
                    _ => {
                        let (ty, _) = self
                            .lookup(&name)
                            .ok_or_else(|| at(node, format!("unknown variable `{name}`")))?;
                        Ok(Val::new(var(&name, &meta), ty))
                    }
                }
            }
            "number_literal" => self.integer(node, false, expected),
            "float_literal" => {
                let text = self.text(node)?.replace('_', "");
                if text.ends_with(['f', 'F']) {
                    return Err(unsupported(node, "a `Float` literal"));
                }
                let value: f64 = text
                    .parse()
                    .map_err(|e| at(node, format!("bad number `{text}`: {e}")))?;
                Ok(Val::new(Expression::FloatLiteral { value, meta }, DOUBLE))
            }
            "string_literal" => self.template(node),
            "binary_expression" => {
                let operator_node = field(node, "operator")?;
                let operator = operator_node.kind();
                let left_node = field(node, "left")?;
                // Kotlin ends the expression at the line break (`a` then `-b`),
                // or rejects the program; the grammar joins the lines.
                if operator_node.start_position().row != left_node.end_position().row
                    && !matches!(operator, "&&" | "||")
                    && !bracketed(node)
                {
                    return Err(unsupported(
                        operator_node,
                        format!("`{operator}` at the start of a line"),
                    ));
                }
                let left = self.expression(left_node, None)?;
                let right = self.expression(field(node, "right")?, None)?;
                self.operate(node, operator, left, right, &meta)
            }
            "if_expression" => self.if_value(node, expected),
            _ => Err(unsupported(node, describe(node))),
        }
    }

    /// Lowered operands, in order, with every statement they need first. An
    /// operand followed by one that needs statements is saved in a temporary,
    /// so evaluation stays left to right.
    fn sequence(&mut self, values: Vec<Val>, meta: &Meta) -> (Vec<Statement>, Vec<Expression>) {
        let last = values.iter().rposition(|v| !v.pre.is_empty());
        let mut pre = Vec::new();
        let mut exprs = Vec::new();
        for (i, value) in values.into_iter().enumerate() {
            pre.extend(value.pre);
            let constant = matches!(
                value.expr,
                Expression::IntLiteral { .. }
                    | Expression::FloatLiteral { .. }
                    | Expression::StringLiteral { .. }
                    | Expression::BoolLiteral { .. }
                    | Expression::NullLiteral { .. }
            );
            if last.is_some_and(|last| i < last) && !constant {
                let temp = self.temp();
                pre.push(declare_stmt(&temp, value.expr, meta));
                exprs.push(var(&temp, meta));
            } else {
                exprs.push(value.expr);
            }
        }
        (pre, exprs)
    }

    fn operate(&mut self, node: Node, op: &str, left: Val, right: Val, meta: &Meta) -> Result<Val> {
        let (lt, rt) = (left.ty, right.ty);
        let numeric = lt.is_numeric() && rt.is_numeric();
        let promoted = if lt == DOUBLE || rt == DOUBLE {
            DOUBLE
        } else if lt == LONG || rt == LONG {
            LONG
        } else {
            INT
        };
        let printable = |t: Type| matches!(t, Type::One(_));
        let ty = match op {
            // `String.plus` takes anything; `1 + "a"` does not compile.
            "+" if lt == STRING && printable(rt) => STRING,
            "+" | "-" | "*" | "/" | "%" if numeric => promoted,
            "<" | ">" | "<=" | ">=" if numeric => BOOLEAN,
            "==" | "!=" if lt == rt && printable(lt) => BOOLEAN,
            "&&" | "||" if lt == BOOLEAN && rt == BOOLEAN => BOOLEAN,
            _ => {
                return Err(unsupported(
                    node,
                    format!("`{op}` on {} and {}", lt.name(), rt.name()),
                ))
            }
        };
        if (op == "&&" || op == "||") && !right.pre.is_empty() {
            // Keep the short circuit around the right side's statements.
            let temp = self.temp();
            let mut pre = left.pre;
            pre.push(declare_stmt(&temp, left.expr, meta));
            let mut then_body = right.pre;
            then_body.push(assign_stmt(&temp, right.expr, meta));
            let test = if op == "&&" {
                var(&temp, meta)
            } else {
                unary("!", var(&temp, meta), meta)
            };
            pre.push(if_stmt(test, then_body, None, meta));
            return Ok(Val {
                pre,
                expr: var(&temp, meta),
                ty,
            });
        }
        let (pre, mut values) = self.sequence(vec![left, right], meta);
        let right = values.pop().expect("two");
        let left = values.pop().expect("two");
        let mut expr = binary(op, left, right, meta);
        if matches!(op, "+" | "-" | "*" | "/" | "%") {
            expr = wrap(ty, expr, meta);
        }
        Ok(Val { pre, expr, ty })
    }

    /// `(condition, then, else)` of an `if`.
    fn if_parts(&self, node: Node<'t>) -> Result<(Node<'t>, Option<Node<'t>>, Option<Node<'t>>)> {
        let condition = field(node, "condition")?;
        let (mut then_node, mut else_node) = (None, None);
        let (mut closed, mut otherwise) = (false, false);
        for child in children(node) {
            match child.kind() {
                ")" => closed = true,
                "else" => otherwise = true,
                ";" => {}
                _ if !closed => {}
                _ if otherwise => else_node = Some(child),
                _ => then_node = Some(child),
            }
        }
        Ok((condition, then_node, else_node))
    }

    /// `if` used as a value: a temporary assigned in both branches.
    fn if_value(&mut self, node: Node<'t>, expected: Option<Type>) -> Result<Val> {
        let meta = self.meta(node);
        let (condition, then_node, else_node) = self.if_parts(node)?;
        let (Some(then_node), Some(else_node)) = (then_node, else_node) else {
            return Err(at(node, "`if` used as a value needs both branches"));
        };
        let condition = self.condition(condition)?;
        let then_value = self.branch(then_node, expected)?;
        let else_value = self.branch(else_node, expected)?;
        if then_value.ty != else_value.ty {
            return Err(unsupported(
                node,
                format!(
                    "`if` with branches of {} and {}",
                    then_value.ty.name(),
                    else_value.ty.name()
                ),
            ));
        }
        let ty = then_value.ty;
        let temp = self.temp();
        let mut then_body = then_value.pre;
        then_body.push(assign_stmt(&temp, then_value.expr, &meta));
        let mut else_body = else_value.pre;
        else_body.push(assign_stmt(&temp, else_value.expr, &meta));
        let mut pre = condition.pre;
        pre.push(declare_stmt(&temp, placeholder(ty, &meta), &meta));
        pre.push(if_stmt(condition.expr, then_body, Some(else_body), &meta));
        Ok(Val {
            pre,
            expr: var(&temp, &meta),
            ty,
        })
    }

    /// The value of an `if` branch: an expression, or a block ending in one.
    fn branch(&mut self, node: Node<'t>, expected: Option<Type>) -> Result<Val> {
        if node.kind() != "block" {
            return self.expression(node, expected);
        }
        let statements = parts(node);
        let Some((&last, rest)) = statements.split_last() else {
            return Err(at(node, "an `if` branch without a value"));
        };
        if matches!(
            last.kind(),
            "property_declaration"
                | "assignment"
                | "while_statement"
                | "for_statement"
                | "return_expression"
        ) {
            return Err(at(last, "an `if` branch without a value"));
        }
        self.scopes.push(HashMap::new());
        let mut pre = Vec::new();
        for &statement in rest {
            pre.extend(self.statement(statement)?);
        }
        let mut value = self.expression(last, expected)?;
        self.scopes.pop();
        pre.append(&mut value.pre);
        value.pre = pre;
        Ok(value)
    }

    fn integer(&mut self, node: Node, negative: bool, expected: Option<Type>) -> Result<Val> {
        let text = self.text(node)?.replace('_', "");
        let long = text.ends_with('L');
        let digits = text.strip_suffix('L').unwrap_or(&text);
        if !digits.bytes().all(|b| b.is_ascii_digit())
            || (digits.len() > 1 && digits.starts_with('0'))
        {
            return Err(unsupported(node, format!("the literal `{text}`")));
        }
        let too_large = || at(node, format!("integer `{text}` is too large"));
        let magnitude: i128 = digits.parse().map_err(|_| too_large())?;
        let value = if negative { -magnitude } else { magnitude };
        let value = i64::try_from(value).map_err(|_| too_large())?;
        // Kotlin: `L`, an expected `Long`, or too big for `Int` makes a `Long`.
        let ty = if long || expected == Some(LONG) || i32::try_from(value).is_err() {
            LONG
        } else {
            INT
        };
        Ok(Val::new(int_lit(value, &self.meta(node)), ty))
    }

    /// A string literal, with its templates.
    ///
    /// The text between `${…}` nodes is read from the source: the grammar does
    /// not make a node of `$name`.
    fn template(&mut self, node: Node<'t>) -> Result<Val> {
        let meta = self.meta(node);
        let mut values = Vec::new();
        let mut from = node.start_byte() + 1;
        for child in parts(node) {
            if child.kind() != "interpolation" {
                continue;
            }
            self.raw_text(node, from, child.start_byte(), &mut values)?;
            let inner = *parts(child)
                .first()
                .ok_or_else(|| at(child, "an empty template"))?;
            let value = self.expression(inner, None)?;
            if !matches!(value.ty, Type::One(_)) {
                return Err(unsupported(
                    child,
                    format!("a template of {}", value.ty.name()),
                ));
            }
            values.push(value);
            from = child.end_byte();
        }
        self.raw_text(node, from, node.end_byte() - 1, &mut values)?;

        let starts_with_string = values.first().is_some_and(|v| v.ty == STRING);
        if !starts_with_string {
            values.insert(0, Val::new(str_lit("", &meta), STRING));
        }
        let (pre, exprs) = self.sequence(values, &meta);
        let expr = exprs
            .into_iter()
            .reduce(|left, right| binary("+", left, right, &meta))
            .expect("at least one part");
        Ok(Val {
            pre,
            expr,
            ty: STRING,
        })
    }

    /// The source between two `${…}`: text, escapes and `$name`.
    fn raw_text(
        &mut self,
        node: Node,
        from: usize,
        to: usize,
        values: &mut Vec<Val>,
    ) -> Result<()> {
        let meta = self.meta(node);
        let text = std::str::from_utf8(&self.source[from..to])?;
        let mut chars = text.chars().peekable();
        let mut out = String::new();
        let starts_name = |c: &char| c.is_alphabetic() || *c == '_';
        while let Some(c) = chars.next() {
            match c {
                '\\' => out.push(match chars.next() {
                    Some('n') => '\n',
                    Some('t') => '\t',
                    Some('r') => '\r',
                    Some('b') => '\u{8}',
                    Some(c @ ('"' | '\'' | '\\' | '$')) => c,
                    Some('u') => {
                        let hex: String = chars.by_ref().take(4).collect();
                        u32::from_str_radix(&hex, 16)
                            .ok()
                            .filter(|_| hex.len() == 4)
                            .and_then(char::from_u32)
                            .ok_or_else(|| unsupported(node, "this string escape"))?
                    }
                    _ => return Err(unsupported(node, "this string escape")),
                }),
                '$' if chars.peek().is_some_and(starts_name) => {
                    let mut name = String::new();
                    while let Some(c) = chars.next_if(|c| c.is_alphanumeric() || *c == '_') {
                        name.push(c);
                    }
                    let (ty, _) = self
                        .lookup(&name)
                        .ok_or_else(|| at(node, format!("unknown variable `{name}`")))?;
                    if !matches!(ty, Type::One(_)) {
                        return Err(unsupported(node, format!("a template of {}", ty.name())));
                    }
                    if !out.is_empty() {
                        values.push(Val::new(str_lit(&out, &meta), STRING));
                        out.clear();
                    }
                    values.push(Val::new(var(&name, &meta), ty));
                }
                '$' if matches!(chars.peek(), Some('{' | '`')) => {
                    return Err(unsupported(node, "this template"));
                }
                c => out.push(c),
            }
        }
        if !out.is_empty() {
            values.push(Val::new(str_lit(&out, &meta), STRING));
        }
        Ok(())
    }

    /// The receiver and member name of `a.b`.
    fn navigation(&self, node: Node<'t>) -> Result<(Node<'t>, String)> {
        let [receiver, dot, name] = children(node)[..] else {
            return Err(unsupported(node, "this member access"));
        };
        if dot.kind() != "." {
            let dot = self.text(dot)?;
            return Err(unsupported(node, format!("`{dot}`")));
        }
        Ok((receiver, self.text(name)?))
    }

    /// The array, index and element type of `a[i]`, as an assignment target.
    fn element(&mut self, node: Node<'t>) -> Result<(Val, Val, Type)> {
        let (prefixes, array, index, element) = self.element_parts(node)?;
        if !prefixes.is_empty() {
            return Err(unsupported(
                node,
                "a prefix operator on an assigned element",
            ));
        }
        Ok((array, index, element))
    }

    #[allow(clippy::type_complexity)]
    fn element_parts(
        &mut self,
        node: Node<'t>,
    ) -> Result<(Vec<(&'static str, Node<'t>)>, Val, Val, Type)> {
        let [array_node, open, index_node, close] = children(node)[..] else {
            return Err(unsupported(node, "a multi-dimensional index"));
        };
        if open.kind() != "[" || close.kind() != "]" {
            return Err(unsupported(node, "this index"));
        }
        if open.start_position().row != array_node.end_position().row {
            return Err(unsupported(node, "`[` on a new line"));
        }
        let (prefixes, array) = self.postfix(array_node, None)?;
        let Type::Array { element, .. } = array.ty else {
            return Err(at(node, format!("indexing {}", array.ty.name())));
        };
        let index = self.value_as(index_node, INT)?;
        Ok((prefixes, array, index, Type::One(element)))
    }

    // ── Calls ───────────────────────────────────────────────────────────

    fn invocation(
        &mut self,
        node: Node<'t>,
        expected: Option<Type>,
    ) -> Result<(Vec<(&'static str, Node<'t>)>, Val)> {
        let meta = self.meta(node);
        let [mut callee, arguments] = parts(node)[..] else {
            return Err(unsupported(node, "a trailing lambda or type arguments"));
        };
        if arguments.kind() != "value_arguments" {
            return Err(unsupported(arguments, describe(arguments)));
        }
        let mut args = Vec::new();
        for argument in parts(arguments) {
            let [value] = children(argument)[..] else {
                return Err(unsupported(argument, "a named or spread argument"));
            };
            args.push(value);
        }

        let mut prefixes = Vec::new();
        while let Some((operator, argument)) = prefix_operator(callee) {
            prefixes.push((operator, callee));
            callee = argument;
        }

        if callee.kind() == "navigation_expression" {
            let (receiver, name) = self.navigation(callee)?;
            let (inner, mut value) = self.postfix(receiver, None)?;
            prefixes.extend(inner);
            let ty = value.ty;
            value.ty = match name.as_str() {
                "toLong" if args.is_empty() && (ty == INT || ty == LONG) => LONG,
                "toDouble" if args.is_empty() && ty.is_numeric() => {
                    let one = Expression::FloatLiteral {
                        value: 1.0,
                        meta: meta.clone(),
                    };
                    value.expr = binary("*", value.expr, one, &meta);
                    DOUBLE
                }
                _ => {
                    return Err(unsupported(
                        node,
                        format!("calling `.{name}` on {}", ty.name()),
                    ))
                }
            };
            return Ok((prefixes, value));
        }
        if callee.kind() != "identifier" {
            return Err(unsupported(node, "calling this expression"));
        }
        let name = self.text(callee)?;
        let value = if self.declared.contains_key(&name) {
            self.user_call(node, &name, args)?
        } else {
            self.builtin_call(node, &name, args, expected)?
        };
        Ok((prefixes, value))
    }

    fn user_call(&mut self, node: Node<'t>, name: &str, args: Vec<Node<'t>>) -> Result<Val> {
        let meta = self.meta(node);
        if name == "main" {
            return Err(unsupported(node, "calling `main`"));
        }
        let params = self.signatures[name].params.clone();
        if params.len() != args.len() {
            return Err(at(
                node,
                format!("`{name}` takes {} argument(s)", params.len()),
            ));
        }
        let ret = self.return_type(name)?;
        let args = args
            .into_iter()
            .zip(params)
            .map(|(arg, (_, ty))| self.value_as(arg, ty))
            .collect::<Result<Vec<_>>>()?;
        let (pre, args) = self.sequence(args, &meta);
        let expr = call(&format!("{FUNCTION}{name}"), args, &meta);
        Ok(Val { pre, expr, ty: ret })
    }

    fn builtin_call(
        &mut self,
        node: Node<'t>,
        name: &str,
        args: Vec<Node<'t>>,
        expected: Option<Type>,
    ) -> Result<Val> {
        let meta = self.meta(node);
        let array = |element, boxed| Type::Array { element, boxed };
        match name {
            "println" | "print" => {
                // `println` ends the line; `print` does not.
                let cap = if name == "println" {
                    "io.print"
                } else {
                    "io.write"
                };
                let value = match args[..] {
                    [] if name == "println" => Val::new(str_lit("", &meta), STRING),
                    [arg] => {
                        let value = self.expression(arg, None)?;
                        if !matches!(value.ty, Type::One(_)) {
                            return Err(unsupported(node, format!("printing {}", value.ty.name())));
                        }
                        value
                    }
                    _ => return Err(at(node, format!("wrong arguments to `{name}`"))),
                };
                Ok(Val {
                    pre: value.pre,
                    expr: capability(cap, vec![value.expr], &meta),
                    ty: Type::Unit,
                })
            }
            "intArrayOf" => self.literal_array(node, args, Some(array(Scalar::Int, false))),
            "longArrayOf" => self.literal_array(node, args, Some(array(Scalar::Long, false))),
            "doubleArrayOf" => self.literal_array(node, args, Some(array(Scalar::Double, false))),
            "booleanArrayOf" => self.literal_array(node, args, Some(array(Scalar::Boolean, false))),
            "arrayOf" => {
                let expected = expected.filter(|t| matches!(t, Type::Array { boxed: true, .. }));
                self.literal_array(node, args, expected)
            }
            "IntArray" => self.zeroed_array(node, args, Scalar::Int),
            "LongArray" => self.zeroed_array(node, args, Scalar::Long),
            "DoubleArray" => self.zeroed_array(node, args, Scalar::Double),
            "BooleanArray" => self.zeroed_array(node, args, Scalar::Boolean),
            _ => Err(unsupported(node, format!("calling `{name}`"))),
        }
    }

    /// `intArrayOf(…)` and friends; with no `ty`, `arrayOf` infers it.
    fn literal_array(
        &mut self,
        node: Node<'t>,
        args: Vec<Node<'t>>,
        ty: Option<Type>,
    ) -> Result<Val> {
        let meta = self.meta(node);
        let mut element = match ty {
            Some(Type::Array { element, .. }) => Some(Type::One(element)),
            _ => None,
        };
        let mut values = Vec::new();
        for arg in args {
            let value = match element {
                Some(element) => self.value_as(arg, element)?,
                None => self.expression(arg, None)?,
            };
            element = Some(value.ty);
            values.push(value);
        }
        let Some(Type::One(scalar)) = element else {
            return Err(unsupported(node, "an array whose element type is unknown"));
        };
        let ty = ty.unwrap_or(Type::Array {
            element: scalar,
            boxed: true,
        });
        let (pre, elements) = self.sequence(values, &meta);
        Ok(Val {
            pre,
            expr: Expression::ArrayLiteral { elements, meta },
            ty,
        })
    }

    /// `IntArray(n)` and friends.
    fn zeroed_array(
        &mut self,
        node: Node<'t>,
        args: Vec<Node<'t>>,
        element: Scalar,
    ) -> Result<Val> {
        let meta = self.meta(node);
        let [length] = args[..] else {
            return Err(unsupported(node, "an array initializer lambda"));
        };
        let length = self.value_as(length, INT)?;
        let zero = match element {
            Scalar::Double => Expression::FloatLiteral {
                value: 0.0,
                meta: meta.clone(),
            },
            Scalar::Boolean => bool_lit(false, &meta),
            _ => int_lit(0, &meta),
        };
        self.uses_new_array = true;
        Ok(Val {
            pre: length.pre,
            expr: call(NEW_ARRAY, vec![length.expr, zero], &meta),
            ty: Type::Array {
                element,
                boxed: false,
            },
        })
    }
}

/// `throw ArrayIndexOutOfBoundsException` unless `0 <= __i < len(__a)`.
fn bounds_check() -> Statement {
    let m = Meta::new();
    let length = || capability("len", vec![var("__a", &m)], &m);
    let prefix = str_lit("java.lang.ArrayIndexOutOfBoundsException: Index ", &m);
    let message = binary("+", prefix, var("__i", &m), &m);
    let message = binary("+", message, str_lit(" out of bounds for length ", &m), &m);
    let message = binary("+", message, length(), &m);
    let outside = binary(
        "||",
        binary("<", var("__i", &m), int_lit(0, &m), &m),
        binary(">=", var("__i", &m), length(), &m),
        &m,
    );
    let throw = Statement::Throw {
        value: message,
        meta: Meta::new(),
    };
    if_stmt(outside, vec![throw], None, &m)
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

/// `__kotlin_load(a, i)`: `a[i]`.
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

/// `__kotlin_store(a, i, v)`: `a[i] = v`.
fn store_helper() -> ast::Function {
    let m = Meta::new();
    let args = vec![var("__a", &m), var("__i", &m), var("__v", &m)];
    let store = Statement::ExprStmt {
        expr: call("__crush_setindex__", args, &m),
        meta: Meta::new(),
    };
    helper(&["__a", "__i", "__v"], vec![bounds_check(), store])
}

/// `__kotlin_new_array(n, zero)`: an array of `n` copies of `zero`.
fn new_array_helper() -> ast::Function {
    let m = Meta::new();
    let negative = if_stmt(
        binary("<", var("n", &m), int_lit(0, &m), &m),
        vec![Statement::Throw {
            value: binary(
                "+",
                str_lit("java.lang.NegativeArraySizeException: ", &m),
                var("n", &m),
                &m,
            ),
            meta: Meta::new(),
        }],
        None,
        &m,
    );
    let fill = while_stmt(
        binary("<", var("i", &m), var("n", &m), &m),
        vec![
            Statement::ExprStmt {
                expr: capability("array.push", vec![var("a", &m), var("zero", &m)], &m),
                meta: Meta::new(),
            },
            assign_stmt("i", binary("+", var("i", &m), int_lit(1, &m), &m), &m),
        ],
        &m,
    );
    let empty = Expression::ArrayLiteral {
        elements: vec![],
        meta: Meta::new(),
    };
    ast::Function {
        params: vec![
            ("n".to_string(), CastType::Any),
            ("zero".to_string(), CastType::Any),
        ],
        body: vec![
            negative,
            declare_stmt("a", empty, &m),
            declare_stmt("i", int_lit(0, &m), &m),
            fill,
            Statement::Return {
                value: Some(var("a", &m)),
                meta: Meta::new(),
            },
        ],
        ..Default::default()
    }
}
