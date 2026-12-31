use anyhow::Result;
use crush_cast::{self as ast, CastType, Expression, Statement};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use tree_sitter::{Node, Tree};

mod scope;
pub mod sdk;
use crush_walker_core::{BaseWalker, Walker};

pub struct CWalker {
    pub file_name: String,
}

impl Walker for CWalker {
    fn language(&self) -> tree_sitter::Language {
        let is_cpp = self.file_name.ends_with(".cpp")
            || self.file_name.ends_with(".cc")
            || self.file_name.ends_with(".cxx")
            || self.file_name.ends_with(".c++")
            || self.file_name.ends_with(".hpp");

        if is_cpp {
            tree_sitter_cpp::LANGUAGE.into()
        } else {
            tree_sitter_c::LANGUAGE.into()
        }
    }

    fn walk(&self, tree: &Tree, source: &[u8]) -> Result<ast::Program> {
        let root_node = tree.root_node();
        let mut functions = HashMap::new();
        let mut main_body = Vec::new();

        let mut visitor = Visitor {
            base: BaseWalker::with_renames(
                source,
                scope::resolve(root_node, std::str::from_utf8(source)?),
            ),
            functions: &mut functions,
            file_name: &self.file_name,
            floats: HashSet::new(),
            ints: HashSet::new(),
            returns_float: false,
            returns_int: false,
        };

        for child in root_node.children(&mut root_node.walk()) {
            main_body.extend(visitor.visit_statement(child)?);
        }

        if !functions.contains_key("main") || !main_body.is_empty() {
            functions
                .entry("main".to_string())
                .or_insert_with(|| ast::Function {
                    params: vec![],
                    body: Vec::new(),
                    meta: HashMap::new(),
                    ..Default::default()
                })
                .body
                .extend(main_body);
        }

        Ok(ast::Program {
            cast_version: crush_cast::CAST_VERSION.to_string(),
            entry: "main".to_string(),
            lang: Some("c".to_string()),
            functions,
            ai_meta: None,
            ..Default::default()
        })
    }
}

struct Visitor<'a> {
    base: BaseWalker<'a>,
    functions: &'a mut HashMap<String, ast::Function>,
    file_name: &'a str,
    /// `float`/`double` variables, and arrays of them, of the function being
    /// lowered (and at file scope).
    floats: HashSet<String>,
    /// The integer variables, likewise.
    ints: HashSet<String>,
    returns_float: bool,
    returns_int: bool,
}

impl<'a> Visitor<'a> {
    fn is_float_type(&self, decl: Node) -> bool {
        decl.child_by_field_name("type")
            .and_then(|t| self.base.text(t).ok())
            .is_some_and(|t| t.split_whitespace().any(|w| w == "float" || w == "double"))
    }

    fn is_int_type(&self, decl: Node) -> bool {
        decl.child_by_field_name("type")
            .filter(|t| matches!(t.kind(), "primitive_type" | "sized_type_specifier"))
            .and_then(|t| self.base.text(t).ok())
            .is_some_and(|t| {
                t.split_whitespace()
                    .all(|w| matches!(w, "int" | "char" | "short" | "long" | "signed" | "unsigned"))
            })
    }

    /// Is this value certainly a `double`?
    fn is_float_value(&self, value: &Expression) -> bool {
        match value {
            Expression::FloatLiteral { .. } => true,
            Expression::Var { .. } => self.is_float_var(value),
            Expression::UnaryOp {
                operator, operand, ..
            } => operator == "-" && self.is_float_value(operand),
            Expression::BinaryOp {
                operator,
                left,
                right,
                ..
            } => {
                matches!(operator.as_str(), "+" | "-" | "*" | "/")
                    && (self.is_float_value(left) || self.is_float_value(right))
            }
            Expression::Call { function, args, .. } => match function.as_str() {
                "__crush_subscript__" => args.first().is_some_and(|a| self.is_float_var(a)),
                "__crush_neg__" | "__crush_pos__" => {
                    args.first().is_some_and(|a| self.is_float_value(a))
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// The implicit conversion to an integer type drops the fraction. The
    /// guest has no such operation without a host capability, so only a
    /// constant converts; `int x = d` kept the fraction.
    fn to_int(&self, value: Expression, node: Node) -> Result<Expression> {
        match value {
            Expression::FloatLiteral { value, meta } if value.abs() < i32::MAX as f64 => {
                Ok(Expression::IntLiteral {
                    value: value.trunc() as i64,
                    meta,
                })
            }
            value if self.is_float_value(&value) => anyhow::bail!(
                "converting a `double` to an integer is not supported yet (line {}): `{}`",
                node.start_position().row + 1,
                self.base.text(node)?
            ),
            value => Ok(value),
        }
    }

    fn visit_statement(&mut self, node: Node) -> Result<Vec<Statement>> {
        let meta = self.base.create_meta(node, "c", self.file_name);
        match node.kind() {
            "function_definition" => {
                let decl = node.child_by_field_name("declarator").unwrap();
                let name = self.extract_name_from_declarator(decl)?.to_string();

                let file_floats = self.floats.clone();
                let file_ints = self.ints.clone();
                self.returns_int = self.is_int_type(node) && decl.kind() == "function_declarator";
                // `double f()`; a `double *f()` declarator returns a pointer.
                self.returns_float =
                    self.is_float_type(node) && decl.kind() == "function_declarator";
                // `f(3)` for `double x` passes 3.0.
                let mut conversions = Vec::new();
                let mut params = Vec::new();
                if let Some(params_node) = decl.child_by_field_name("parameters") {
                    for p_decl in params_node.children(&mut params_node.walk()) {
                        if p_decl.kind() == "parameter_declaration"
                            && let Some(p_var_decl) = p_decl.child_by_field_name("declarator") {
                                params
                                    .push((self.base.text(p_var_decl)?.to_string(), CastType::Any));
                                let name = self.base.text(p_var_decl)?.to_string();
                                self.floats.remove(&name);
                                self.ints.remove(&name);
                                if p_var_decl.kind() == "identifier" && self.is_int_type(p_decl) {
                                    self.ints.insert(name.clone());
                                }
                                if p_var_decl.kind() == "identifier" && self.is_float_type(p_decl) {
                                    self.floats.insert(name.clone());
                                    let value = to_float(Expression::Var {
                                        name: name.clone(),
                                        meta: meta.clone(),
                                    });
                                    conversions.push(Statement::Assign {
                                        target: name,
                                        value,
                                        meta: meta.clone(),
                                    });
                                }
                            }
                    }
                }

                let body_node = node.child_by_field_name("body").unwrap();
                conversions.extend(self.visit_block(body_node)?);
                let body = conversions;
                self.floats = file_floats;
                self.ints = file_ints;
                self.returns_float = false;
                self.returns_int = false;
                self.functions.insert(
                    name,
                    ast::Function {
                        params,
                        body,
                        meta,
                        ..Default::default()
                    },
                );
                Ok(vec![])
            }
            "declaration" => {
                // A static local keeps its value between calls; lowered as a
                // plain local it started over each time.
                if inside_function(node)
                    && node.children(&mut node.walk()).any(|c| {
                        c.kind() == "storage_class_specifier"
                            && self.base.text(c).is_ok_and(|t| t == "static")
                    })
                {
                    anyhow::bail!(
                        "C `static` local variable is not supported yet (line {}): `{}`",
                        node.start_position().row + 1,
                        self.base.text(node)?.chars().take(60).collect::<String>()
                    );
                }
                let mut decls = Vec::new();
                for child in node.children(&mut node.walk()) {
                    if child.kind() == "init_declarator" {
                        let name_node = child.child_by_field_name("declarator").unwrap();
                        let name = self.extract_name_from_declarator(name_node)?.to_string();
                        if let Some(value_node) = child.child_by_field_name("value") {
                            let value = if value_node.kind() == "initializer_list" {
                                self.initializer_list(value_node)?
                            } else {
                                self.visit_expression(value_node)?
                            };
                            decls.push(Statement::VarDecl {
                                name,
                                value,
                                type_hint: CastType::Any,
                                meta: meta.clone(),
                            });
                        } else {
                            // Bare declarator with no value (e.g., `int x;` inside init_declarator)
                            decls.push(Statement::VarDecl {
                                name,
                                value: self.default_value(node, name_node, &meta)?,
                                type_hint: CastType::Any,
                                meta: meta.clone(),
                            });
                        }
                    } else if child.kind() == "identifier" {
                        // `int i, j;` — plain declarators are bare identifiers.
                        decls.push(Statement::VarDecl {
                            name: self.base.text(child)?.to_string(),
                            value: self.default_value(node, child, &meta)?,
                            type_hint: CastType::Any,
                            meta: meta.clone(),
                        });
                    } else if child.kind() == "declarator" || child.kind() == "array_declarator" {
                        // Multi-variable declarations: `int i, j;` or `int arr[10];`
                        let name = self.extract_name_from_declarator(child)?.to_string();
                        decls.push(Statement::VarDecl {
                            name,
                            value: self.default_value(node, child, &meta)?,
                            type_hint: CastType::Any,
                            meta: meta.clone(),
                        });
                    }
                }
                if decls.is_empty()
                    && let Some(decl) = node.child_by_field_name("declarator") {
                        let name = self.extract_name_from_declarator(decl)?;
                        decls.push(Statement::VarDecl {
                            name: name.to_string(),
                            value: self.default_value(node, decl, &meta)?,
                            type_hint: CastType::Any,
                            meta: meta.clone(),
                        });
                    }
                let is_float = self.is_float_type(node);
                let is_int = self.is_int_type(node);
                for decl in &mut decls {
                    let Statement::VarDecl { name, value, .. } = decl else {
                        continue;
                    };
                    self.ints.remove(name);
                    if is_int && self.declares_value(node, name) {
                        let null = Expression::NullLiteral {
                            meta: HashMap::new(),
                        };
                        *value = match std::mem::replace(value, null) {
                            Expression::ArrayLiteral { elements, meta } => {
                                Expression::ArrayLiteral {
                                    elements: elements
                                        .into_iter()
                                        .map(|e| self.to_int(e, node))
                                        .collect::<Result<_>>()?,
                                    meta,
                                }
                            }
                            Expression::NullLiteral { meta } => Expression::IntLiteral {
                                value: 0,
                                meta,
                            },
                            value => self.to_int(value, node)?,
                        };
                        self.ints.insert(name.clone());
                    }
                    if !is_float || !self.declares_value(node, name) {
                        self.floats.remove(name);
                        continue;
                    }
                    self.floats.insert(name.clone());
                    let null = Expression::NullLiteral {
                        meta: HashMap::new(),
                    };
                    *value = match std::mem::replace(value, null) {
                        Expression::ArrayLiteral { elements, meta } => Expression::ArrayLiteral {
                            elements: elements.into_iter().map(to_float).collect(),
                            meta,
                        },
                        // `double x;` has no value yet.
                        unset @ Expression::NullLiteral { .. } => unset,
                        value => to_float(value),
                    };
                }
                Ok(decls)
            }
            "expression_statement" => {
                let expr_node = node.child(0).unwrap();
                if expr_node.kind() == "assignment_expression" {
                    let left_node = expr_node.child_by_field_name("left").unwrap();
                    let op_str = self
                        .base
                        .text(expr_node.child_by_field_name("operator").unwrap())?
                        .to_string();
                    let right_node = expr_node.child_by_field_name("right").unwrap();
                    let right_expr = self.visit_expression(right_node)?;

                    if left_node.kind() == "field_expression" {
                        self.refuse_target_run_twice(left_node, &op_str)?;
                        let target_node = left_node.child_by_field_name("argument").unwrap();
                        let target = self.visit_expression(target_node)?;
                        let field = self
                            .base
                            .text(left_node.child_by_field_name("field").unwrap())?
                            .to_string();

                        let value = match op_str.as_str() {
                            "=" => right_expr,
                            _ => Expression::BinaryOp {
                                operator: op_str.trim_end_matches('=').to_string(),
                                left: Box::new(Expression::GetField {
                                    target: Box::new(target.clone()),
                                    field: field.clone(),
                                    meta: meta.clone(),
                                }),
                                right: Box::new(right_expr),
                                meta: meta.clone(),
                            },
                        };

                        return Ok(vec![Statement::SetField {
                            target,
                            field,
                            value,
                            meta,
                        }]);
                    }
                }

                let expr = self.visit_effect(expr_node)?;

                // Special check for __crush_export__ call
                if let Expression::Call {
                    ref function,
                    ref args,
                    ..
                } = expr
                    && function == "__crush_export__" && args.len() == 2
                        && let Expression::StringLiteral {
                            value: export_name, ..
                        } = &args[0]
                        {
                            return Ok(vec![Statement::Export {
                                name: export_name.clone(),
                                value: args[1].clone(),
                                meta,
                            }]);
                        }

                Ok(vec![Statement::ExprStmt { expr, meta }])
            }
            "return_statement" => {
                let value = if let Some(expr) = node.child(1) {
                    if expr.kind() != ";" {
                        let value = self.visit_expression(expr)?;
                        Some(if self.returns_float {
                            to_float(value)
                        } else if self.returns_int {
                            self.to_int(value, expr)?
                        } else {
                            value
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };
                Ok(vec![Statement::Return { value, meta }])
            }
            "if_statement" => {
                let cond_node = node
                    .child_by_field_name("condition")
                    .unwrap()
                    .child(1)
                    .unwrap(); // inside parens
                let condition = c_cond(self.visit_expression(cond_node)?);
                let cons_node = node.child_by_field_name("consequence").unwrap();
                let then_body = self.visit_block_or_statement(cons_node)?;

                let mut else_body = None;
                if let Some(alt_node) = node.child_by_field_name("alternative") {
                    // tree-sitter-c wraps the else branch in `else_clause`; it
                    // used to fall into the catch-all and be dropped, so every
                    // `else` body was silently skipped (CRUSH-201).
                    let alt_node = if alt_node.kind() == "else_clause" {
                        alt_node
                            .named_child(0)
                            .ok_or_else(|| anyhow::anyhow!("empty else clause"))?
                    } else {
                        alt_node
                    };
                    else_body = Some(self.visit_block_or_statement(alt_node)?);
                }
                Ok(vec![Statement::If {
                    condition,
                    then_body,
                    else_body,
                    meta,
                }])
            }
            "while_statement" => {
                let cond_node = node
                    .child_by_field_name("condition")
                    .unwrap()
                    .child(1)
                    .unwrap(); // inside parens
                let condition = c_cond(self.visit_expression(cond_node)?);
                let body_node = node.child_by_field_name("body").unwrap();
                let body = self.visit_block_or_statement(body_node)?;
                Ok(vec![Statement::While {
                    condition: Box::new(condition),
                    body,
                    meta,
                }])
            }
            "for_statement" => {
                let mut for_statements = Vec::new();

                // 1. Initializer
                if let Some(init_node) = node.child_by_field_name("initializer") {
                    if init_node.kind() == "declaration" {
                        for_statements.extend(self.visit_statement(init_node)?);
                    } else {
                        // `for (i = 0; …)`
                        for_statements.push(Statement::ExprStmt {
                            expr: self.visit_effect(init_node)?,
                            meta: self.base.create_meta(init_node, "c", self.file_name),
                        });
                    }
                }

                // 2. Condition
                let condition = if let Some(cond_node) = node.child_by_field_name("condition") {
                    c_cond(self.visit_expression(cond_node)?)
                } else {
                    Expression::BoolLiteral {
                        value: true,
                        meta: meta.clone(),
                    }
                };

                // 3. Update — runs after the body and before every `continue`
                // (appending it only to the body made `continue` skip it: an
                // infinite loop).
                let mut update = Vec::new();
                if let Some(update_node) = node.child_by_field_name("update") {
                    let update_expr = self.visit_effect(update_node)?;
                    update.push(Statement::ExprStmt {
                        expr: update_expr,
                        meta: self.base.create_meta(update_node, "c", self.file_name),
                    });
                }

                // 4. Body
                let body_node = node.child_by_field_name("body").unwrap();
                let mut while_body =
                    rewrite_continue(self.visit_block_or_statement(body_node)?, &update);
                while_body.extend(update);

                for_statements.push(Statement::While {
                    condition: Box::new(condition),
                    body: while_body,
                    meta,
                });

                Ok(for_statements)
            }
            "break_statement" => Ok(vec![Statement::Break { meta }]),
            "continue_statement" => Ok(vec![Statement::Continue { meta }]),
            "do_statement" => {
                // do { body } while (condition);
                let body_node = node.child_by_field_name("body").unwrap();
                let body = self.visit_block_or_statement(body_node)?;
                let cond_node = node
                    .child_by_field_name("condition")
                    .unwrap()
                    .child(1)
                    .unwrap(); // inside parens
                let condition = self.visit_expression(cond_node)?;
                // `while (1) { body; if (!cond) break; }` — a `continue` checks the
                // condition too (the old `body; while (cond) body` copy made
                // `continue` in the first copy a compile error).
                let exit_check = Statement::If {
                    condition: c_cond(c_not(condition, &meta)),
                    then_body: vec![Statement::Break { meta: meta.clone() }],
                    else_body: None,
                    meta: meta.clone(),
                };
                let mut body = rewrite_continue(body, std::slice::from_ref(&exit_check));
                body.push(exit_check);
                Ok(vec![Statement::While {
                    condition: Box::new(Expression::BoolLiteral {
                        value: true,
                        meta: meta.clone(),
                    }),
                    body,
                    meta,
                }])
            }
            "switch_statement" => {
                // switch (expr) { case val1: ... case val2: ... default: ... }
                // Desugar to if-else chain (no fallthrough support)
                let cond_node = node
                    .child_by_field_name("condition")
                    .unwrap()
                    .child(1)
                    .unwrap(); // inside parens
                let switch_cond = self.visit_expression(cond_node)?;
                let body_node = node.child_by_field_name("body").unwrap();

                // Collect cases from body. Label grouping (`case 1: case 2:
                // body`) parses as an empty case_statement followed by the
                // real one: the empty label's value joins the next case's
                // condition instead of matching nothing. A case with no
                // values is the default.
                let mut cases: Vec<(Vec<Expression>, Vec<Statement>)> = Vec::new();
                let mut grouped: Vec<Expression> = Vec::new();
                let mut grouped_default = false;

                for child in body_node.children(&mut body_node.walk()) {
                    match child.kind() {
                        // `case 1: …` and `default: …` — tree-sitter-c
                        // parses both as case_statement; a default has no
                        // `value` field.
                        "case_statement" => {
                            let mut case_body = Vec::new();
                            let val_node = child.child_by_field_name("value");
                            let own_val = if let Some(vn) = val_node {
                                Some(self.visit_expression(vn)?)
                            } else {
                                None
                            };
                            for case_child in child.children(&mut child.walk()) {
                                if matches!(case_child.kind(), "case" | "default" | ":" | "comment")
                                {
                                    continue;
                                }
                                // The case label's value was already consumed
                                // as the case's test; without the position
                                // check it would reach visit_statement and
                                // fail as a bare `number_literal`.
                                if let Some(vn) = val_node
                                    && vn.start_position() == case_child.start_position()
                                {
                                    continue;
                                }
                                // A case-body statement that cannot be
                                // lowered fails the whole program: the old
                                // `let Ok(...)` silently dropped everything
                                // that refused — the label's value node,
                                // assignments with unsupported values
                                // (`x = (1, 2)` printed 0 where gcc prints
                                // 2), … (crush-ast#606).
                                case_body.extend(self.visit_statement(case_child)?);
                            }
                            if case_body.is_empty() {
                                // A grouped label with no body of its own.
                                // An empty trailing case matches nothing,
                                // like gcc.
                                match own_val {
                                    Some(v) => grouped.push(v),
                                    None => grouped_default = true,
                                }
                            } else {
                                let mut values = std::mem::take(&mut grouped);
                                match own_val {
                                    Some(v) => values.push(v),
                                    None => grouped_default = true,
                                }
                                // `case 1: default: body` — the default
                                // already covers every grouped value.
                                if std::mem::take(&mut grouped_default) {
                                    values.clear();
                                }
                                cases.push((values, case_body));
                            }
                        }
                        "{" | "}" | "comment" | ";" => {} // carry nothing
                        // CRUSH-201: anything else directly inside a switch
                        // body (a label, a declaration, a parse error) used
                        // to be dropped silently.
                        other => anyhow::bail!(
                            "C statement `{other}` directly inside a switch body is not supported yet (line {})",
                            child.start_position().row + 1
                        ),
                    }
                }

                if cases.is_empty() {
                    return Ok(vec![]);
                }

                // Fallthrough: the desugar gives every case its own body, so
                // a case that can reach the next one would compute a
                // different answer (`case 1: x += 1; case 2: x += 10; break;`
                // prints 11 under gcc, 1 here — crush-ast#606 review).
                // Every non-last case must end in `break`, `continue` or
                // `return`.
                let last = cases.len().saturating_sub(1);
                for (idx, (_, body)) in cases.iter_mut().enumerate() {
                    if idx < last {
                        anyhow::ensure!(
                            matches!(
                                body.last(),
                                Some(
                                    Statement::Break { .. }
                                        | Statement::Continue { .. }
                                        | Statement::Return { .. }
                                )
                            ),
                            "C switch fallthrough is not supported yet (line {}): every case but the last must end in break, return or continue",
                            meta.get("line").and_then(|v| v.as_u64()).unwrap_or(0)
                        );
                    }
                    if body_has_continue(body) {
                        // A body containing a `continue` for the enclosing
                        // loop stays flat (a wrapper would capture the
                        // continue); a `break` nested inside an `if` would
                        // then target the loop, so it is refused.
                        anyhow::ensure!(
                            !nested_break(body),
                            "C `break` nested inside an if within a case that also contains `continue` is not supported yet (line {})",
                            meta.get("line").and_then(|v| v.as_u64()).unwrap_or(0)
                        );
                        if let Some(pos) = body
                            .iter()
                            .position(|s| matches!(s, Statement::Break { .. }))
                        {
                            // The break ends this case; code after it is
                            // unreachable and dropped.
                            body.truncate(pos);
                            body.retain(|s| !matches!(s, Statement::Break { .. }));
                        }
                    } else {
                        // One-shot loop wrapper: every Break in the body —
                        // top-level or nested in an if — exits the case, and
                        // code after a break stays unreachable, exactly as
                        // gcc sees it.
                        let mut inner = std::mem::take(body);
                        inner.push(Statement::Break { meta: meta.clone() });
                        *body = vec![Statement::While {
                            condition: Box::new(Expression::BoolLiteral {
                                value: true,
                                meta: meta.clone(),
                            }),
                            body: inner,
                            meta: meta.clone(),
                        }];
                    }
                }

                // One if / else-if chain over the labelled cases in source
                // order. `default` is the final `else` wherever it is
                // written: C tests every label before taking it. The value
                // goes into a temporary, so `switch (i++)` runs once.
                let subject = format!(
                    "__crush_switch_{}_{}",
                    node.start_position().row + 1,
                    node.start_position().column + 1
                );
                let mut chain: Option<Vec<Statement>> = None;
                if let Some(i) = cases.iter().position(|(values, _)| values.is_empty()) {
                    chain = Some(cases.remove(i).1);
                }
                for (values, body) in cases.into_iter().rev() {
                    let condition = values
                        .into_iter()
                        .map(|value| Expression::BinaryOp {
                            operator: "==".to_string(),
                            left: Box::new(Expression::Var {
                                name: subject.clone(),
                                meta: meta.clone(),
                            }),
                            right: Box::new(value),
                            meta: meta.clone(),
                        })
                        .reduce(|left, right| Expression::BinaryOp {
                            operator: "||".to_string(),
                            left: Box::new(left),
                            right: Box::new(right),
                            meta: meta.clone(),
                        })
                        .expect("a case without values is the default, removed above");
                    chain = Some(vec![Statement::If {
                        condition,
                        then_body: body,
                        else_body: chain.take(),
                        meta: meta.clone(),
                    }]);
                }
                let mut out = vec![Statement::VarDecl {
                    name: subject,
                    value: switch_cond,
                    type_hint: CastType::Any,
                    meta: meta.clone(),
                }];
                out.extend(chain.unwrap_or_default());
                Ok(out)
            }
            "compound_statement" => self.visit_block(node),
            // Nothing to run: comments, `#include`, empty statements, and type
            // definitions (`struct P { ... };` — struct values are maps).
            "comment" | "preproc_include" | ";" | "struct_specifier" | "type_definition" => {
                Ok(vec![])
            }
            "ERROR" => anyhow::bail!(
                "C parse error at line {}: `{}`",
                node.start_position().row + 1,
                self.base
                    .text(node)
                    .unwrap_or("")
                    .chars()
                    .take(60)
                    .collect::<String>()
            ),
            // CRUSH-201: unknown statements used to be dropped silently.
            other => anyhow::bail!(
                "C statement `{other}` is not supported yet (line {})",
                node.start_position().row + 1
            ),
        }
    }

    /// Does `decl` declare `name` as a plain variable or an array, not as a
    /// pointer or a function?
    fn declares_value(&self, decl: Node, name: &str) -> bool {
        decl.children(&mut decl.walk())
            .map(|c| match c.kind() {
                "init_declarator" => c.child_by_field_name("declarator").unwrap_or(c),
                _ => c,
            })
            .any(|c| {
                matches!(c.kind(), "identifier" | "array_declarator")
                    && self
                        .extract_name_from_declarator(c)
                        .is_ok_and(|n| n == name)
            })
    }

    fn is_float_var(&self, target: &Expression) -> bool {
        matches!(target, Expression::Var { name, .. } if self.floats.contains(name))
    }

    fn visit_block_or_statement(&mut self, node: Node) -> Result<Vec<Statement>> {
        if node.kind() == "compound_statement" {
            self.visit_block(node)
        } else {
            self.visit_statement(node)
        }
    }

    fn visit_block(&mut self, node: Node) -> Result<Vec<Statement>> {
        let mut body = Vec::new();
        for child in node.children(&mut node.walk()) {
            if child.kind() != "{" && child.kind() != "}" {
                body.extend(self.visit_statement(child)?);
            }
        }
        Ok(body)
    }

    /// An expression run for its effect; an assignment's value is dropped.
    fn visit_effect(&mut self, node: Node) -> Result<Expression> {
        let node = self.base.unwrap_parens(node);
        if node.kind() == "assignment_expression" {
            self.visit_assignment(node)
        } else {
            self.visit_expression(node)
        }
    }

    /// `a[i++] += 1` reads and writes the element, and the target is lowered
    /// into both, so a side effect in it would run twice.
    fn refuse_target_run_twice(&self, target: Node, op: &str) -> Result<()> {
        if op != "=" && has_side_effect(target) {
            anyhow::bail!(
                "`{op}` on `{}` is not supported yet (line {}): its side effect would run twice; put the index in a variable first",
                self.base.text(target)?,
                target.start_position().row + 1
            );
        }
        Ok(())
    }

    /// `x = v`, `x += v`, `a[i] = v`: the store alone, which yields null.
    fn visit_assignment(&mut self, node: Node) -> Result<Expression> {
        let meta = self.base.create_meta(node, "c", self.file_name);
        let left_node = self
            .base
            .unwrap_parens(node.child_by_field_name("left").unwrap());
        let right_node = node.child_by_field_name("right").unwrap();
        let right_expr = self.visit_expression(right_node)?;
        let op_owned = self
            .base
            .text(node.child_by_field_name("operator").unwrap())?
            .to_string();
        let op_str = op_owned.as_str();
        // `a[i] = v` / `a[i] += v`
        if left_node.kind() == "subscript_expression" {
            self.refuse_target_run_twice(left_node, op_str)?;
            let target =
                self.visit_expression(left_node.child_by_field_name("argument").unwrap())?;
            let index =
                self.visit_expression(left_node.child_by_field_name("index").unwrap())?;
            let value = match op_str {
                "=" if self.is_float_var(&target) => to_float(right_expr),
                "=" => right_expr,
                _ => Expression::BinaryOp {
                    operator: op_str.trim_end_matches('=').to_string(),
                    left: Box::new(Expression::Call {
                        function: "__crush_subscript__".to_string(),
                        args: vec![target.clone(), index.clone()],
                        meta: meta.clone(),
                    }),
                    right: Box::new(right_expr),
                    meta: meta.clone(),
                },
            };
            let value = match &target {
                Expression::Var { name, .. } if self.ints.contains(name) => {
                    self.to_int(value, node)?
                }
                _ => value,
            };
            return Ok(Expression::Call {
                function: "__crush_setindex__".to_string(),
                args: vec![target, index, value],
                meta,
            });
        }
        if left_node.kind() != "identifier" {
            anyhow::bail!(
                "assignment to `{}` is not supported yet (line {})",
                self.base.text(left_node)?,
                node.start_position().row + 1
            );
        }
        let name = self.base.text(left_node)?.to_string();

        let value = match op_str {
            "=" if self.floats.contains(&name) => to_float(right_expr),
            "=" => right_expr,
            _ => Expression::BinaryOp {
                operator: op_str.trim_end_matches('=').to_string(),
                left: Box::new(Expression::Var {
                    name: name.clone(),
                    meta: meta.clone(),
                }),
                right: Box::new(right_expr),
                meta: meta.clone(),
            },
        };

        let value = if self.ints.contains(&name) {
            self.to_int(value, node)?
        } else {
            value
        };

        Ok(Expression::Call {
            function: "__crush_assign__".to_string(),
            args: vec![
                Expression::Var {
                    name,
                    meta: meta.clone(),
                },
                value,
            ],
            meta,
        })
    }

    fn visit_expression(&mut self, node: Node) -> Result<Expression> {
        let node = self.base.unwrap_parens(node);
        let meta = self.base.create_meta(node, "c", self.file_name);

        match node.kind() {
            "identifier" => Ok(Expression::Var {
                name: self.base.text(node)?.to_string(),
                meta,
            }),
            "field_expression" => {
                let target_node = node.child_by_field_name("argument").unwrap();
                let target = self.visit_expression(target_node)?;
                let field = self
                    .base
                    .text(node.child_by_field_name("field").unwrap())?
                    .to_string();
                Ok(Expression::GetField {
                    target: Box::new(target),
                    field,
                    meta,
                })
            }
            "number_literal" => {
                let text = self.base.text(node)?;
                if text.contains('.') {
                    Ok(Expression::FloatLiteral {
                        value: self.base.extract_float_literal(node)?,
                        meta,
                    })
                } else {
                    // `5L` is the same number; `u` changes the arithmetic
                    // and stays refused.
                    let digits = text.trim_end_matches(['l', 'L']);
                    Ok(Expression::IntLiteral {
                        value: BaseWalker::parse_prefixed_int(digits)?,
                        meta,
                    })
                }
            }
            "string_literal" => Ok(Expression::StringLiteral {
                value: decode_c_escapes(&self.base.extract_string_literal(node)?)?,
                meta,
            }),
            // `"ab" "cd"` — adjacent literals are one string.
            "concatenated_string" => {
                let mut value = String::new();
                for part in node.children(&mut node.walk()) {
                    if part.kind() == "string_literal" {
                        value
                            .push_str(&decode_c_escapes(&self.base.extract_string_literal(part)?)?);
                    }
                }
                Ok(Expression::StringLiteral { value, meta })
            }
            // A `char` is an int in C: 'A' == 65.
            "char_literal" => {
                let decoded = decode_c_escapes(&self.base.extract_string_literal(node)?)?;
                let mut chars = decoded.chars();
                match (chars.next(), chars.next()) {
                    (Some(c), None) => Ok(Expression::IntLiteral {
                        value: c as i64,
                        meta,
                    }),
                    _ => anyhow::bail!(
                        "multi-character char literal not supported: {}",
                        self.base.text(node)?
                    ),
                }
            }
            "initializer_list" => self.initializer_list(node),
            // `(int) x` — C conversions change values (truncation, sign
            // interpretation) and the walker is untyped: erasing the cast
            // ran float math where C truncates (`(int)7.9 / 2` printed 3.95
            // where gcc prints 3 — crush-ast#606). Refuse until conversions
            // are modeled.
            "cast_expression" => anyhow::bail!(
                "C cast expression is not supported yet (line {}): `{}`",
                node.start_position().row + 1,
                self.base.text(node)?.chars().take(60).collect::<String>()
            ),
            "true" => Ok(Expression::BoolLiteral { value: true, meta }),
            "false" => Ok(Expression::BoolLiteral { value: false, meta }),
            "null" => Ok(Expression::NullLiteral { meta }),
            "binary_expression" => {
                let mut left = self.visit_expression(node.child(0).unwrap())?;
                let operator = self.base.text(node.child(1).unwrap())?.to_string();
                let mut right = self.visit_expression(node.child(2).unwrap())?;
                if matches!(operator.as_str(), "&&" | "||") {
                    (left, right) = (c_cond(left), c_cond(right));
                }
                let is_bool = matches!(
                    operator.as_str(),
                    "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||"
                );
                let expr = Expression::BinaryOp {
                    operator,
                    left: Box::new(left),
                    right: Box::new(right),
                    meta: meta.clone(),
                };
                // C comparisons and logic yield the ints 1 / 0, not booleans
                // (`printf("%d", a < b)` prints 1).
                Ok(if is_bool {
                    bool_to_int(expr, &meta)
                } else {
                    expr
                })
            }
            // `a = b = 4`, `if ((x = f()) > 3)`: C uses the value that was
            // stored. The assignment intrinsic yields null, so read the
            // variable back after it: `[x = v, x][1]`.
            "assignment_expression" => {
                let assign = self.visit_assignment(node)?;
                let target = match &assign {
                    Expression::Call { function, args, .. } if function == "__crush_assign__" => {
                        args[0].clone()
                    }
                    _ => anyhow::bail!(
                        "using the value of an assignment to an element is not supported yet (line {}): `{}`",
                        node.start_position().row + 1,
                        self.base.text(node)?.chars().take(60).collect::<String>()
                    ),
                };
                Ok(Expression::Call {
                    function: "__crush_subscript__".to_string(),
                    args: vec![
                        Expression::ArrayLiteral {
                            elements: vec![assign, target],
                            meta: meta.clone(),
                        },
                        Expression::IntLiteral {
                            value: 1,
                            meta: meta.clone(),
                        },
                    ],
                    meta,
                })
            }
            "update_expression" => {
                let arg_node = self
                    .base
                    .unwrap_parens(node.child_by_field_name("argument").unwrap());
                if arg_node.kind() != "identifier" {
                    anyhow::bail!(
                        "`++`/`--` on `{}` is not supported yet (line {})",
                        self.base.text(arg_node)?,
                        node.start_position().row + 1
                    );
                }
                let name = self.base.text(arg_node)?.to_string();
                let op = self.base.text(node.child(0).unwrap())?;
                let is_prefix = op == "++" || op == "--";
                let op_str = if is_prefix {
                    op
                } else {
                    self.base.text(node.child(1).unwrap())?
                };

                let fname = match (op_str, is_prefix) {
                    ("++", true) => "__crush_pre_inc__",
                    ("--", true) => "__crush_pre_dec__",
                    ("++", false) => "__crush_post_inc__",
                    ("--", false) => "__crush_post_dec__",
                    _ => "__crush_post_inc__",
                };

                Ok(Expression::Call {
                    function: fname.to_string(),
                    args: vec![Expression::Var {
                        name,
                        meta: meta.clone(),
                    }],
                    meta,
                })
            }
            "call_expression" => {
                let func_node = node.child_by_field_name("function").unwrap();
                let args_node = node.child_by_field_name("arguments").unwrap();
                if self.base.text(func_node)? == "printf" {
                    return self.lower_printf(args_node, meta);
                }
                let mut args = Vec::new();
                for arg in args_node.children(&mut args_node.walk()) {
                    if arg.kind() != "(" && arg.kind() != ")" && arg.kind() != "," {
                        args.push(self.visit_expression(arg)?);
                    }
                }

                let func_name = self.base.text(func_node)?;

                // Use centralized capability mapping
                if let Some(cap_name) = crush_walker_core::map_to_capability("c", func_name) {
                    return Ok(Expression::CapabilityCall {
                        name: cap_name.to_string(),
                        args,
                        meta: {
                            let mut m = meta;
                            m.insert("capability".to_string(), json!(true));
                            if let Some((ns, method)) = cap_name.split_once('.') {
                                m.insert("namespace".to_string(), json!(ns));
                                m.insert("method".to_string(), json!(method));
                            }
                            m
                        },
                    });
                }

                match func_name {
                    "__crush_export__" | "__crush_ffi__" | "__crush_call__" => {
                        Ok(Expression::CapabilityCall {
                            name: func_name.to_string(),
                            args,
                            meta,
                        })
                    }
                    _ => Ok(Expression::Call {
                        function: func_name.to_string(),
                        args,
                        meta,
                    }),
                }
            }
            "pointer_expression" => {
                let operator = self.base.text(node.child(0).unwrap())?.to_string();
                let argument = self.visit_expression(node.child(1).unwrap())?;
                Ok(Expression::Call {
                    // C parser treats both deref '*' and address-of '&' as pointer or unary expression.
                    function: if operator == "*" {
                        "__crush_deref__".to_string()
                    } else {
                        "__crush_addr_of__".to_string()
                    },
                    args: vec![argument],
                    meta,
                })
            }
            "unary_expression" => {
                let operator = self.base.text(node.child(0).unwrap())?.to_string();
                let argument = self.visit_expression(node.child(1).unwrap())?;
                if operator == "!" {
                    return Ok(c_not(argument, &meta));
                }
                let func = match operator.as_str() {
                    "&" => "__crush_addr_of__",
                    "~" => "__crush_bit_not__",
                    "-" => "__crush_neg__",
                    "+" => "__crush_pos__",
                    _ => "__crush_unary__",
                };
                Ok(Expression::Call {
                    // Handle general unary operations safely
                    function: func.to_string(),
                    args: vec![argument],
                    meta,
                })
            }
            "subscript_expression" => {
                let argument =
                    self.visit_expression(node.child_by_field_name("argument").unwrap())?;
                let index = self.visit_expression(node.child_by_field_name("index").unwrap())?;
                Ok(Expression::Call {
                    function: "__crush_subscript__".to_string(),
                    args: vec![argument, index],
                    meta,
                })
            }
            "conditional_expression" => {
                let condition =
                    self.visit_expression(node.child_by_field_name("condition").unwrap())?;
                let consequence =
                    self.visit_expression(node.child_by_field_name("consequence").unwrap())?;
                let alternative =
                    self.visit_expression(node.child_by_field_name("alternative").unwrap())?;
                Ok(Expression::Call {
                    // Ternary expression (a ? b : c) mapped to a conditional functional helper
                    function: "__crush_ternary__".to_string(),
                    args: vec![condition, consequence, alternative],
                    meta,
                })
            }
            "parenthesized_expression" if node.named_child_count() == 1 => {
                self.visit_expression(node.named_child(0).unwrap())
            }
            // CRUSH-201: unknown expressions used to become null silently
            // (initializer lists, sizeof, comma expressions, ...).
            other => anyhow::bail!(
                "C expression `{other}` is not supported yet (line {}): `{}`",
                node.start_position().row + 1,
                self.base
                    .text(node)
                    .unwrap_or("")
                    .chars()
                    .take(60)
                    .collect::<String>()
            ),
        }
    }

    /// `{1, 2, 3}` → an array literal.
    fn initializer_list(&mut self, node: Node) -> Result<Expression> {
        let meta = self.base.create_meta(node, "c", self.file_name);
        let mut elements = Vec::new();
        for item in node.named_children(&mut node.walk()) {
            if item.kind() == "comment" {
                continue;
            }
            elements.push(self.visit_expression(item)?);
        }
        Ok(Expression::ArrayLiteral { elements, meta })
    }

    /// Value of a declared-but-uninitialised variable: `int a[3]` → three
    /// zeros, `struct P p` → an empty map, scalars → null.
    fn default_value(
        &mut self,
        decl: Node,
        declarator: Node,
        meta: &HashMap<String, serde_json::Value>,
    ) -> Result<Expression> {
        if declarator.kind() == "array_declarator" {
            let size = declarator.child_by_field_name("size").ok_or_else(|| {
                anyhow::anyhow!(
                    "array without a size is not supported (line {})",
                    declarator.start_position().row + 1
                )
            })?;
            let bad_size = || {
                anyhow::anyhow!(
                    "array size must be an integer literal (line {})",
                    size.start_position().row + 1
                )
            };
            let n = BaseWalker::parse_prefixed_int(self.base.text(size)?)
                .ok()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(bad_size)?;
            return Ok(Expression::ArrayLiteral {
                elements: vec![
                    Expression::IntLiteral {
                        value: 0,
                        meta: meta.clone()
                    };
                    n
                ],
                meta: meta.clone(),
            });
        }
        if decl
            .child_by_field_name("type")
            .is_some_and(|t| t.kind() == "struct_specifier")
        {
            return Ok(Expression::ObjectLiteral {
                properties: vec![],
                meta: meta.clone(),
            });
        }
        Ok(Expression::NullLiteral { meta: meta.clone() })
    }

    /// `printf("fmt", args...)` → `io.write("..." + arg + ...)` (CRUSH-201).
    /// Supports `%d %i %u %ld %lld %s %c %%`; anything else (floats, widths,
    /// hex) is rejected rather than printed wrong.
    fn lower_printf(
        &mut self,
        args_node: Node,
        meta: HashMap<String, serde_json::Value>,
    ) -> Result<Expression> {
        let arg_nodes: Vec<Node> = args_node
            .named_children(&mut args_node.walk())
            .filter(|n| n.kind() != "comment")
            .collect();
        let line = args_node.start_position().row + 1;
        let fmt_node = arg_nodes
            .first()
            .ok_or_else(|| anyhow::anyhow!("printf without a format (line {line})"))?;
        let fmt = match fmt_node.kind() {
            "string_literal" | "concatenated_string" => match self.visit_expression(*fmt_node)? {
                Expression::StringLiteral { value, .. } => value,
                _ => unreachable!(),
            },
            _ => anyhow::bail!("printf format must be a string literal (line {line})"),
        };
        let mut next = 1usize;
        let mut pieces: Vec<Expression> = Vec::new();
        let mut lit = String::new();
        let mut chars = fmt.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '%' {
                lit.push(c);
                continue;
            }
            let mut spec = String::new();
            while let Some(&ch) = chars.peek() {
                spec.push(ch);
                chars.next();
                if ch.is_ascii_alphabetic() && !matches!(ch, 'l' | 'h') || ch == '%' {
                    break;
                }
            }
            let conv = match spec.as_str() {
                "%" => {
                    lit.push('%');
                    continue;
                }
                "d" | "i" | "u" | "ld" | "lld" | "lu" | "llu" | "hd" => "int",
                "s" => "str",
                "c" => "char",
                other => {
                    anyhow::bail!("printf conversion `%{other}` is not supported yet (line {line})")
                }
            };
            let node = arg_nodes.get(next).ok_or_else(|| {
                anyhow::anyhow!("printf: more conversions than arguments (line {line})")
            })?;
            next += 1;
            let value = self.visit_expression(*node)?;
            if !lit.is_empty() {
                pieces.push(Expression::StringLiteral {
                    value: std::mem::take(&mut lit),
                    meta: meta.clone(),
                });
            }
            pieces.push(if conv == "char" {
                Expression::CapabilityCall {
                    name: "conv.chr".to_string(),
                    args: vec![value],
                    meta: meta.clone(),
                }
            } else {
                value
            });
        }
        if next != arg_nodes.len() {
            anyhow::bail!(
                "printf: {} argument(s) but {} conversion(s) (line {line})",
                arg_nodes.len() - 1,
                next - 1
            );
        }
        if !lit.is_empty() {
            pieces.push(Expression::StringLiteral {
                value: lit,
                meta: meta.clone(),
            });
        }
        let mut text = Expression::StringLiteral {
            value: String::new(),
            meta: meta.clone(),
        };
        for p in pieces {
            text = Expression::BinaryOp {
                operator: "+".to_string(),
                left: Box::new(text),
                right: Box::new(p),
                meta: meta.clone(),
            };
        }
        Ok(Expression::CapabilityCall {
            name: "io.write".to_string(),
            args: vec![text],
            meta,
        })
    }

    fn extract_name_from_declarator(&self, node: Node) -> Result<&str> {
        if node.kind() == "identifier" {
            self.base.text(node)
        } else if let Some(func_node) = node.child_by_field_name("declarator") {
            self.extract_name_from_declarator(func_node)
        } else {
            self.base.text(node)
        }
    }
}

fn inside_function(node: Node) -> bool {
    std::iter::successors(node.parent(), |n| n.parent()).any(|n| n.kind() == "function_definition")
}

/// `cond ? 1 : 0` — C truth values are ints.
fn bool_to_int(cond: Expression, meta: &HashMap<String, serde_json::Value>) -> Expression {
    Expression::Call {
        function: "__crush_ternary__".to_string(),
        args: vec![
            cond,
            Expression::IntLiteral {
                value: 1,
                meta: meta.clone(),
            },
            Expression::IntLiteral {
                value: 0,
                meta: meta.clone(),
            },
        ],
        meta: meta.clone(),
    }
}

/// A C value used as a condition. CAST wants a bool there (the checker
/// `crush-run` runs refuses an int, crush-ast#712), so a comparison sheds the
/// 1 / 0 wrapper it got as a value and any other value is tested for non-zero.
fn c_cond(x: Expression) -> Expression {
    let meta = match &x {
        Expression::BoolLiteral { .. } => return x,
        Expression::BinaryOp { operator, .. }
            if matches!(
                operator.as_str(),
                "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||"
            ) =>
        {
            return x;
        }
        Expression::Call { meta, .. } | Expression::Var { meta, .. } => meta.clone(),
        _ => HashMap::new(),
    };
    let (mut then, mut other) = (true, false);
    let x = match x {
        Expression::Call {
            function,
            mut args,
            meta,
        } if function == "__crush_ternary__" && args.len() == 3 => {
            match (&args[1], &args[2]) {
                // `x ? 1 : 0` is x's own truth; `x ? 0 : 1` (`!x`) its negation.
                (
                    Expression::IntLiteral { value: 1, .. },
                    Expression::IntLiteral { value: 0, .. },
                ) => return c_cond(args.swap_remove(0)),
                (
                    Expression::IntLiteral { value: 0, .. },
                    Expression::IntLiteral { value: 1, .. },
                ) => {
                    (then, other) = (false, true);
                    args.swap_remove(0)
                }
                _ => Expression::Call {
                    function,
                    args,
                    meta,
                },
            }
        }
        x => x,
    };
    Expression::Call {
        function: "__crush_ternary__".to_string(),
        args: vec![
            x,
            Expression::BoolLiteral {
                value: then,
                meta: meta.clone(),
            },
            Expression::BoolLiteral {
                value: other,
                meta: meta.clone(),
            },
        ],
        meta,
    }
}

/// Whether evaluating `node` can change something: a call, `++`/`--` or `=`.
fn has_side_effect(node: Node) -> bool {
    matches!(
        node.kind(),
        "call_expression" | "update_expression" | "assignment_expression"
    ) || node
        .named_children(&mut node.walk())
        .any(has_side_effect)
}

/// C `!x`: 1 when x is zero/false, else 0.
fn c_not(x: Expression, meta: &HashMap<String, serde_json::Value>) -> Expression {
    Expression::Call {
        function: "__crush_ternary__".to_string(),
        args: vec![
            x,
            Expression::IntLiteral {
                value: 0,
                meta: meta.clone(),
            },
            Expression::IntLiteral {
                value: 1,
                meta: meta.clone(),
            },
        ],
        meta: meta.clone(),
    }
}

/// The implicit conversion to `double`: `double x = 7;` holds 7.0, so `x / 2`
/// is 3.5. An int left as it is made that an int division.
fn to_float(value: Expression) -> Expression {
    match value {
        Expression::FloatLiteral { .. } => value,
        Expression::IntLiteral { value, meta } => Expression::FloatLiteral {
            value: value as f64,
            meta,
        },
        value => {
            let meta = HashMap::new();
            Expression::BinaryOp {
                operator: "*".to_string(),
                left: Box::new(value),
                right: Box::new(Expression::FloatLiteral {
                    value: 1.0,
                    meta: meta.clone(),
                }),
                meta,
            }
        }
    }
}

/// Decode C escapes in a literal's body (`\n`, `\t`, `\\`, `\"`, `\'`, `\0`, `\r`).
fn decode_c_escapes(raw: &str) -> Result<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some('a') => out.push('\u{7}'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('\'') => out.push('\''),
            Some(other) => anyhow::bail!("C escape `\\{other}` is not supported yet"),
            None => anyhow::bail!("dangling backslash in C literal"),
        }
    }
    Ok(out)
}

/// Make each `continue` that belongs to the enclosing loop run `prefix` first
/// (a `for` update, a `do-while` exit check). Nested loops keep their own.
fn rewrite_continue(stmts: Vec<Statement>, prefix: &[Statement]) -> Vec<Statement> {
    if prefix.is_empty() {
        return stmts;
    }
    let mut out = Vec::with_capacity(stmts.len());
    for s in stmts {
        match s {
            Statement::Continue { meta } => {
                out.extend(prefix.iter().cloned());
                out.push(Statement::Continue { meta });
            }
            Statement::If {
                condition,
                then_body,
                else_body,
                meta,
            } => out.push(Statement::If {
                condition,
                then_body: rewrite_continue(then_body, prefix),
                else_body: else_body.map(|e| rewrite_continue(e, prefix)),
                meta,
            }),
            other => out.push(other),
        }
    }
    out
}

/// Does this statement list contain a `continue` that belongs to the
/// enclosing loop? Descends through `if` only: a `continue` inside a
/// nested loop belongs to that loop.
fn body_has_continue(stmts: &[Statement]) -> bool {
    stmts.iter().any(|s| match s {
        Statement::Continue { .. } => true,
        Statement::If {
            then_body,
            else_body,
            ..
        } => {
            body_has_continue(then_body) || else_body.as_ref().is_some_and(|e| body_has_continue(e))
        }
        _ => false,
    })
}

/// Is there a `break` nested inside an `if` (at any `if` depth)? In C it
/// targets the switch, but in the flat desugar it would target the
/// enclosing loop. Descends through `if` only: a `break` inside a nested
/// loop belongs to that loop.
fn nested_break(stmts: &[Statement]) -> bool {
    stmts.iter().any(|s| match s {
        Statement::If {
            then_body,
            else_body,
            ..
        } => contains_break(then_body) || else_body.as_ref().is_some_and(|e| contains_break(e)),
        _ => false,
    })
}

fn contains_break(stmts: &[Statement]) -> bool {
    stmts.iter().any(|s| match s {
        Statement::Break { .. } => true,
        Statement::If {
            then_body,
            else_body,
            ..
        } => contains_break(then_body) || else_body.as_ref().is_some_and(|e| contains_break(e)),
        _ => false,
    })
}

// ── Adapter ──────────────────────────────────────────────────────────────────

use crush_walker_core::LanguageAdapter;

pub struct CAdapter;
impl LanguageAdapter for CAdapter {
    fn language_name(&self) -> &'static str {
        "c"
    }
    fn file_extensions(&self) -> &[&'static str] {
        &["c", "h", "cpp", "cc", "cxx", "c++", "hpp"]
    }
    fn walk(
        &self,
        source: &str,
        filename: &str,
    ) -> anyhow::Result<(crush_walker_core::FeatureReport, crush_cast::Program)> {
        let ext = std::path::Path::new(filename)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("c");
        let is_cpp = matches!(ext, "cpp" | "cc" | "cxx" | "c++" | "hpp");
        let mut parser = tree_sitter::Parser::new();
        if is_cpp {
            parser
                .set_language(&tree_sitter_cpp::LANGUAGE.into())
                .map_err(|e| anyhow::anyhow!("tree-sitter-cpp init: {e}"))?;
        } else {
            parser
                .set_language(&tree_sitter_c::LANGUAGE.into())
                .map_err(|e| anyhow::anyhow!("tree-sitter-c init: {e}"))?;
        }
        let tree = parser
            .parse(source, None)
            .ok_or_else(|| anyhow::anyhow!("C/C++ parse failed"))?;
        let walker = crate::CWalker {
            file_name: filename.to_string(),
        };
        let program = walker.walk(&tree, source.as_bytes())?;
        Ok((
            crush_walker_core::FeatureReport {
                lang: "c".to_string(),
                ..Default::default()
            },
            program,
        ))
    }
}

#[cfg(test)]
mod tests {
    use crate::*;
    use tree_sitter::Parser;

    fn parse_and_walk(source: &str) -> ast::Program {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_c::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(source, None).unwrap();
        let walker = CWalker {
            file_name: "test.c".to_string(),
        };
        walker.walk(&tree, source.as_bytes()).unwrap()
    }

    #[test]
    fn test_variable_declaration() {
        let program = parse_and_walk("void main() { int x = 42; }");
        let main_func = program.functions.get("main").unwrap();
        assert_eq!(main_func.body.len(), 1);
        if let Statement::VarDecl { name, value, .. } = &main_func.body[0] {
            assert_eq!(name, "x");
            if let Expression::IntLiteral { value: val, .. } = value {
                assert_eq!(*val, 42);
            } else {
                panic!("Expected IntLiteral");
            }
        } else {
            panic!("Expected VarDecl");
        }
    }

    #[test]
    fn test_while_loop() {
        let program = parse_and_walk("void main() { while (x > 0) { x = x - 1; } }");
        let main_func = program.functions.get("main").unwrap();
        assert_eq!(main_func.body.len(), 1);
        if let Statement::While {
            condition, body, ..
        } = &main_func.body[0]
        {
            // A condition is the bare comparison: no int wrapper (crush-ast#712).
            assert!(
                matches!(&**condition, Expression::BinaryOp { operator, .. } if operator == ">")
            );
            assert!(!body.is_empty());
        } else {
            panic!("Expected While statement");
        }
    }

    #[test]
    fn test_for_loop_desugaring() {
        let program =
            parse_and_walk("void main() { for (int i = 0; i < 10; i++) { printf(\"%d\", i); } }");
        let main_func = program.functions.get("main").unwrap();
        assert_eq!(main_func.body.len(), 2);

        if let Statement::VarDecl { name, .. } = &main_func.body[0] {
            assert_eq!(name, "i");
        } else {
            panic!("Expected VarDecl initializer");
        }

        if let Statement::While {
            condition, body, ..
        } = &main_func.body[1]
        {
            if let Expression::BinaryOp { operator, .. } = &**condition {
                assert_eq!(operator, "<");
            }
            assert_eq!(body.len(), 2);
            if let Statement::ExprStmt { expr, .. } = &body[1] {
                if let Expression::Call { function, .. } = expr {
                    assert_eq!(function, "__crush_post_inc__");
                } else {
                    panic!("Expected update call");
                }
            } else {
                panic!("Expected ExprStmt for update");
            }
        } else {
            panic!("Expected While statement");
        }
    }

    #[test]
    fn test_member_assignment() {
        let program = parse_and_walk("void main() { obj.x = 10; }");
        let main_func = program.functions.get("main").unwrap();
        assert_eq!(main_func.body.len(), 1);
        if let Statement::SetField {
            target,
            field,
            value,
            ..
        } = &main_func.body[0]
        {
            assert_eq!(field, "x");
            if let Expression::Var { name, .. } = target {
                assert_eq!(name, "obj");
            }
            if let Expression::IntLiteral { value: val, .. } = value {
                assert_eq!(*val, 10);
            }
        } else {
            panic!("Expected SetField statement");
        }
    }

    #[test]
    fn test_capability_call_mapping() {
        let program = parse_and_walk("void main() { printf(\"hello\"); }");
        let main_func = program.functions.get("main").unwrap();
        assert_eq!(main_func.body.len(), 1);
        if let Statement::ExprStmt { expr, .. } = &main_func.body[0] {
            if let Expression::CapabilityCall { name, .. } = expr {
                // printf → io.write (no implicit newline; CRUSH-201).
                assert_eq!(name, "io.write");
            } else {
                panic!("Expected CapabilityCall");
            }
        } else {
            panic!("Expected ExprStmt");
        }
    }

    #[test]
    fn test_advanced_expressions() {
        let program = parse_and_walk("void main() { *ptr; &var; -num; !flag; arr[5]; a ? b : c; }");
        let main_func = program.functions.get("main").unwrap();
        assert_eq!(main_func.body.len(), 6);

        // 1. *ptr -> Call __crush_deref__
        if let Statement::ExprStmt {
            expr: Expression::Call { function, .. },
            ..
        } = &main_func.body[0]
        {
            assert_eq!(function, "__crush_deref__");
        } else {
            panic!("Expected __crush_deref__");
        }

        // 2. &var -> Call __crush_addr_of__
        if let Statement::ExprStmt {
            expr: Expression::Call { function, .. },
            ..
        } = &main_func.body[1]
        {
            assert_eq!(function, "__crush_addr_of__");
        } else {
            panic!("Expected __crush_addr_of__");
        }

        // 3. -num -> Call __crush_neg__
        if let Statement::ExprStmt {
            expr: Expression::Call { function, .. },
            ..
        } = &main_func.body[2]
        {
            assert_eq!(function, "__crush_neg__");
        } else {
            panic!("Expected __crush_neg__");
        }

        // 4. !flag -> `flag ? 0 : 1` (C truth values are ints; CRUSH-201)
        if let Statement::ExprStmt {
            expr: Expression::Call { function, .. },
            ..
        } = &main_func.body[3]
        {
            assert_eq!(function, "__crush_ternary__");
        } else {
            panic!("Expected __crush_ternary__ for !flag");
        }

        // 5. arr[5] -> Call __crush_subscript__
        if let Statement::ExprStmt {
            expr: Expression::Call { function, .. },
            ..
        } = &main_func.body[4]
        {
            assert_eq!(function, "__crush_subscript__");
        } else {
            panic!("Expected __crush_subscript__");
        }

        // 6. a ? b : c -> Call __crush_ternary__
        if let Statement::ExprStmt {
            expr: Expression::Call { function, .. },
            ..
        } = &main_func.body[5]
        {
            assert_eq!(function, "__crush_ternary__");
        } else {
            panic!("Expected __crush_ternary__");
        }
    }
}
