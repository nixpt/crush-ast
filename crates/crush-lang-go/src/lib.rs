mod scope;

use anyhow::Result;
use crush_cast::{self as ast, CastType, Expression, Statement};
use crush_walker_core::{BaseWalker, Walker};
use serde_json::json;
use std::collections::HashMap;
use tree_sitter::{Node, Tree};

pub struct GoWalker {
    pub file_name: String,
}

impl Walker for GoWalker {
    fn language(&self) -> tree_sitter::Language {
        tree_sitter_go::LANGUAGE.into()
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
            named_results: Vec::new(),
        };

        for child in root_node.children(&mut root_node.walk()) {
            main_body.extend(visitor.visit_statements(child)?);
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
            lang: Some("go".to_string()),
            functions,
            ai_meta: None,
            ..Default::default()
        })
    }
}

/// The escapes of a Go interpreted string. `\xHH` and `\NNN` name bytes, so
/// the result is built as bytes; one that is not UTF-8 has no Crush string
/// and is refused.
fn decode_go_escapes(raw: &str) -> Result<String> {
    fn code(chars: &mut std::str::Chars, digits: usize, radix: u32, first: u32) -> Result<u32> {
        let mut value = first;
        for _ in 0..digits {
            let digit = chars
                .next()
                .and_then(|c| c.to_digit(radix))
                .ok_or_else(|| anyhow::anyhow!("go: malformed escape in a string literal"))?;
            value = value * radix + digit;
        }
        Ok(value)
    }

    let mut out: Vec<u8> = Vec::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        let mut push = |c: char| out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
        if c != '\\' {
            push(c);
            continue;
        }
        match chars.next() {
            Some('n') => push('\n'),
            Some('t') => push('\t'),
            Some('r') => push('\r'),
            Some('a') => push('\x07'),
            Some('b') => push('\x08'),
            Some('f') => push('\x0c'),
            Some('v') => push('\x0b'),
            Some('\\') => push('\\'),
            Some('"') => push('"'),
            Some('x') => out.push(code(&mut chars, 2, 16, 0)? as u8),
            Some(d @ '0'..='7') => {
                let value = code(&mut chars, 2, 8, d as u32 - '0' as u32)?;
                out.push(
                    u8::try_from(value)
                        .map_err(|_| anyhow::anyhow!("go: octal escape over \\377"))?,
                );
            }
            Some(u @ ('u' | 'U')) => {
                let value = code(&mut chars, if u == 'u' { 4 } else { 8 }, 16, 0)?;
                push(
                    char::from_u32(value)
                        .ok_or_else(|| anyhow::anyhow!("go: `\\{u}` escape is not a character"))?,
                );
            }
            Some(other) => anyhow::bail!("go: unknown escape `\\{other}`"),
            None => anyhow::bail!("go: dangling backslash in a string literal"),
        }
    }
    String::from_utf8(out)
        .map_err(|_| anyhow::anyhow!("go: a string literal that is not UTF-8 is not supported"))
}

struct Visitor<'a> {
    base: BaseWalker<'a>,
    functions: &'a mut HashMap<String, ast::Function>,
    file_name: &'a str,
    /// The current function's named results: what a bare `return` returns.
    named_results: Vec<String>,
}

impl<'a> Visitor<'a> {
    /// The statements a node lowers to.
    ///
    /// `function_declaration` hoists into `functions` and yields none; a bare
    /// `block` yields its inner statements; a C-style `for` yields its
    /// initializer plus a `while`; `if`/`for` with an initializer yield it
    /// first. Every statement kind this walker does not support is a loud
    /// error — never a silent drop (CRUSH-198).
    fn visit_statements(&mut self, node: Node) -> Result<Vec<Statement>> {
        let meta = self.base.create_meta(node, "go", self.file_name);
        match node.kind() {
            "function_declaration" => {
                let name = self.base.child_text(node, "name")?.to_string();
                let params_node = node.child_by_field_name("parameters").unwrap();
                let mut params: Vec<(String, CastType)> = Vec::new();
                for (names, _) in self.parameter_groups(params_node)? {
                    for name in names {
                        // `_` and an unnamed parameter still take an argument.
                        let name = name.unwrap_or_else(|| format!("__go_unused_{}", params.len()));
                        params.push((name, CastType::Any));
                    }
                }
                // `func f() (n int)`: `n` starts at its zero value, and a bare
                // `return` returns it.
                let mut body = Vec::new();
                self.named_results.clear();
                let result = node
                    .child_by_field_name("result")
                    .filter(|r| r.kind() == "parameter_list");
                if let Some(result) = result {
                    for (names, ty) in self.parameter_groups(result)? {
                        for name in names.into_iter().flatten() {
                            body.push(Statement::VarDecl {
                                name: name.clone(),
                                value: self.zero_value(ty, &meta)?,
                                type_hint: CastType::Any,
                                meta: meta.clone(),
                            });
                            self.named_results.push(name);
                        }
                    }
                }
                let body_node = node.child_by_field_name("body").unwrap();
                body.extend(self.visit_block(body_node)?);
                self.functions.insert(
                    name,
                    ast::Function { params, body, meta, ..Default::default() },
                );
                Ok(vec![])
            }
            "short_var_declaration" => {
                // tree-sitter-go calls this `short_var_declaration`; the walker
                // matched `short_variable_declaration`, so `a := 7` was dropped
                // and `a` then read as uninitialised (CRUSH-198).
                let left = node.child_by_field_name("left").unwrap();
                let right = node.child_by_field_name("right").unwrap();
                let names = self.names_in(left)?;
                let values = self.values_in(right)?;
                if names.len() != values.len() {
                    anyhow::bail!(
                        "go: `:=` with {} name(s) and {} value(s) is not supported",
                        names.len(),
                        values.len()
                    );
                }
                let (mut out, values) = evaluate_first(values, node, &meta);
                out.extend(names.into_iter().zip(values).map(|(name, value)| {
                    Statement::VarDecl {
                        name,
                        value,
                        type_hint: CastType::Any,
                        meta: meta.clone(),
                    }
                }));
                Ok(out)
            }
            "var_declaration" => {
                let mut out = Vec::new();
                for spec in node.children(&mut node.walk()) {
                    if spec.kind() != "var_spec" {
                        continue;
                    }
                    // `var a, b = 1, 2` declared `a` alone.
                    let names: Vec<String> = spec
                        .children_by_field_name("name", &mut spec.walk())
                        .filter(|n| n.kind() == "identifier")
                        .map(|n| self.base.text(n).map(str::to_string))
                        .collect::<Result<_>>()?;
                    let values = match spec.child_by_field_name("value") {
                        Some(list) => self.values_in(list)?,
                        None => {
                            let ty = spec
                                .child_by_field_name("type")
                                .ok_or_else(|| anyhow::anyhow!("go: `var` with no type or value"))?;
                            vec![self.zero_value(ty, &meta)?; names.len()]
                        }
                    };
                    if names.len() != values.len() {
                        anyhow::bail!(
                            "go: `var` with {} name(s) and {} value(s) is not supported",
                            names.len(),
                            values.len()
                        );
                    }
                    out.extend(names.into_iter().zip(values).map(|(name, value)| {
                        Statement::VarDecl {
                            name,
                            value,
                            type_hint: CastType::Any,
                            meta: meta.clone(),
                        }
                    }));
                }
                Ok(out)
            }
            "assignment_statement" => {
                let left = node.child_by_field_name("left").unwrap();
                let right = node.child_by_field_name("right").unwrap();
                let names = self.names_in(left)?;
                let values = self.values_in(right)?;
                if names.len() != values.len() {
                    anyhow::bail!(
                        "go: assignment with {} target(s) and {} value(s) is not supported",
                        names.len(),
                        values.len()
                    );
                }
                // `x += e`: the operator was dropped, so `x += 2` stored 2.
                let operator = self.base.child_text(node, "operator")?;
                if operator != "=" {
                    let binary = operator.trim_end_matches('=').to_string();
                    let (Some(target), Some(right), 1) =
                        (names.first(), values.into_iter().next(), names.len())
                    else {
                        anyhow::bail!("go: malformed `{operator}` assignment");
                    };
                    if binary == "&^" {
                        anyhow::bail!("go: `&^=` is not supported by the Crush Go walker");
                    }
                    let value = Expression::BinaryOp {
                        operator: binary,
                        left: Box::new(Expression::Var {
                            name: target.clone(),
                            meta: meta.clone(),
                        }),
                        right: Box::new(right),
                        meta: meta.clone(),
                    };
                    return Ok(vec![Statement::Assign {
                        target: target.clone(),
                        value,
                        meta,
                    }]);
                }
                let (mut out, values) = evaluate_first(values, node, &meta);
                out.extend(names.into_iter().zip(values).map(|(target, value)| {
                    Statement::Assign {
                        target,
                        value,
                        meta: meta.clone(),
                    }
                }));
                Ok(out)
            }
            "inc_statement" | "dec_statement" => {
                let target = self
                    .base
                    .text(node.named_child(0).ok_or_else(|| {
                        anyhow::anyhow!("go: malformed `{}`", node.kind())
                    })?)?
                    .to_string();
                let operator = if node.kind() == "inc_statement" { "+" } else { "-" };
                let value = Expression::BinaryOp {
                    operator: operator.to_string(),
                    left: Box::new(Expression::Var { name: target.clone(), meta: meta.clone() }),
                    right: Box::new(Expression::IntLiteral { value: 1, meta: meta.clone() }),
                    meta: meta.clone(),
                };
                Ok(vec![Statement::Assign { target, value, meta }])
            }
            "expression_statement" => {
                let expr_node = node.child(0).unwrap();
                let expr = self.visit_expression(expr_node)?;
                if let Expression::Call { ref function, ref args, .. } = expr {
                    if function == "__crush_export__" && args.len() == 2 {
                        if let Expression::StringLiteral { value: export_name, .. } = &args[0] {
                            return Ok(vec![Statement::Export {
                                name: export_name.clone(),
                                value: args[1].clone(),
                                meta,
                            }]);
                        }
                    }
                }
                Ok(vec![Statement::ExprStmt { expr, meta }])
            }
            "return_statement" => {
                let value = match node.named_child(0) {
                    Some(child) if child.kind() == "expression_list" => {
                        let exprs = self.values_in(child)?;
                        if exprs.len() != 1 {
                            anyhow::bail!(
                                "go: `return` of {} values is not supported",
                                exprs.len()
                            );
                        }
                        exprs.into_iter().next()
                    }
                    Some(child) => Some(self.visit_expression(child)?),
                    None => match self.named_results.as_slice() {
                        [] => None,
                        [name] => Some(Expression::Var {
                            name: name.clone(),
                            meta: meta.clone(),
                        }),
                        names => anyhow::bail!(
                            "go: `return` of {} values is not supported",
                            names.len()
                        ),
                    },
                };
                Ok(vec![Statement::Return { value, meta }])
            }
            "if_statement" => {
                let mut out = Vec::new();
                if let Some(init) = node.child_by_field_name("initializer") {
                    out.extend(self.visit_statements(init)?);
                }
                let cond_node = node.child_by_field_name("condition").unwrap();
                let condition = self.visit_expression(cond_node)?;
                let cons_node = node.child_by_field_name("consequence").unwrap();
                let then_body = self.visit_block(cons_node)?;
                let else_body = match node.child_by_field_name("alternative") {
                    Some(alt) => Some(self.visit_block(alt)?),
                    None => None,
                };
                out.push(Statement::If { condition, then_body, else_body, meta });
                Ok(out)
            }
            "for_statement" => self.visit_for(node, meta),
            "block" => self.visit_block(node),
            // Structural / trivia nodes that produce no Crush statement.
            "package_clause" | "import_declaration" | "comment" | ";" | "{" | "}" => Ok(vec![]),
            other => anyhow::bail!(
                "go: `{other}` is not supported by the Crush Go walker (it would otherwise be silently dropped)"
            ),
        }
    }

    /// A parameter list as (names, type) groups: `a, b int` is one group of
    /// two. A name is `None` when it is `_` or missing.
    fn parameter_groups<'t>(&self, list: Node<'t>) -> Result<Vec<(Vec<Option<String>>, Node<'t>)>> {
        let mut groups = Vec::new();
        for param in list.named_children(&mut list.walk()) {
            match param.kind() {
                "comment" => continue,
                "parameter_declaration" => {}
                _ => anyhow::bail!(
                    "go: parameter `{}` is not supported by the Crush Go walker",
                    self.base.text(param)?
                ),
            }
            let ty = param
                .child_by_field_name("type")
                .ok_or_else(|| anyhow::anyhow!("go: a parameter with no type"))?;
            let mut names = param
                .children_by_field_name("name", &mut param.walk())
                .filter(|n| n.kind() == "identifier")
                .map(|n| {
                    let name = self.base.text(n)?;
                    Ok((name != "_").then(|| name.to_string()))
                })
                .collect::<Result<Vec<_>>>()?;
            if names.is_empty() {
                names.push(None);
            }
            groups.push((names, ty));
        }
        Ok(groups)
    }

    /// What `var x T` holds before anything is stored in it.
    fn zero_value(
        &self,
        ty: Node,
        meta: &HashMap<String, serde_json::Value>,
    ) -> Result<Expression> {
        let meta = meta.clone();
        Ok(match (ty.kind(), self.base.text(ty)?) {
            (
                "type_identifier",
                "int" | "int8" | "int16" | "int32" | "int64" | "uint" | "uint8" | "uint16"
                | "uint32" | "uint64" | "uintptr" | "byte" | "rune",
            ) => Expression::IntLiteral { value: 0, meta },
            ("type_identifier", "float32" | "float64") => {
                Expression::FloatLiteral { value: 0.0, meta }
            }
            ("type_identifier", "string") => Expression::StringLiteral {
                value: String::new(),
                meta,
            },
            ("type_identifier", "bool") => Expression::BoolLiteral { value: false, meta },
            ("type_identifier", "error" | "any")
            | (
                "slice_type" | "map_type" | "pointer_type" | "function_type" | "channel_type"
                | "interface_type",
                _,
            ) => Expression::NullLiteral { meta },
            (_, other) => {
                anyhow::bail!("go: `var` of type `{other}` without a value is not supported")
            }
        })
    }

    /// `for` in all its Go shapes: `for {}`, `for cond {}`, the C-style
    /// `for init; cond; update {}` (lowered to `init` then
    /// `while cond { …; update }`) and `for _ = range xs {}`.
    fn visit_for(
        &mut self,
        node: Node,
        meta: HashMap<String, serde_json::Value>,
    ) -> Result<Vec<Statement>> {
        let body_node = node
            .child_by_field_name("body")
            .ok_or_else(|| anyhow::anyhow!("go: `for` without a body"))?;
        let body = self.visit_block(body_node)?;

        if let Some(range) = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "range_clause")
        {
            let left = range
                .child_by_field_name("left")
                .ok_or_else(|| anyhow::anyhow!("go: `range` without a target"))?;
            let names = self.names_in(left)?;
            if names.len() != 1 {
                anyhow::bail!(
                    "go: `for {} := range` (more than one variable) is not supported",
                    names.join(", ")
                );
            }
            let right = range
                .child_by_field_name("right")
                .ok_or_else(|| anyhow::anyhow!("go: `range` without an operand"))?;
            // One variable is the index in Go (the key of a map), but `For`
            // gives the elements. `_` takes neither, so only it is lowered.
            if names[0] != "_" {
                let (name, over) = (&names[0], self.base.text(right)?);
                let assigns = range.children(&mut range.walk()).any(|c| c.kind() == "=");
                let op = if assigns { "=" } else { ":=" };
                anyhow::bail!(
                    "go: `for {name} {op} range {over}` is not supported: `{name}` is the index in Go, \
                     and Crush's loop would give the element; write \
                     `for {name} {op} 0; {name} < len({over}); {name}++` \
                     (for an integer, `{name} < {over}`)"
                );
            }
            let iterable = self.visit_expression(right)?;
            return Ok(vec![Statement::For {
                variable: names.into_iter().next().unwrap(),
                iterable: Box::new(iterable),
                body,
                meta,
            }]);
        }

        if let Some(clause) = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "for_clause")
        {
            let mut out = Vec::new();
            if let Some(init) = clause.child_by_field_name("initializer") {
                out.extend(self.visit_statements(init)?);
            }
            let condition = match clause.child_by_field_name("condition") {
                Some(c) => self.visit_expression(c)?,
                None => Expression::BoolLiteral {
                    value: true,
                    meta: meta.clone(),
                },
            };
            let mut loop_body = body;
            if let Some(update) = clause.child_by_field_name("update") {
                loop_body.extend(self.visit_statements(update)?);
            }
            out.push(Statement::While {
                condition: Box::new(condition),
                body: loop_body,
                meta,
            });
            return Ok(out);
        }

        // `for cond {}` or `for {}`: the condition, if present, is the first
        // named child that is not the body block.
        let condition = match node.named_child(0) {
            Some(c) if c.kind() != "block" => self.visit_expression(c)?,
            _ => Expression::BoolLiteral {
                value: true,
                meta: meta.clone(),
            },
        };
        Ok(vec![Statement::While {
            condition: Box::new(condition),
            body,
            meta,
        }])
    }

    /// The identifier names in an `expression_list` (or a single identifier).
    fn names_in(&self, node: Node) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for c in node.children(&mut node.walk()) {
            match c.kind() {
                "identifier" => out.push(self.base.text(c)?.to_string()),
                "," | "expression_list" => {}
                other => anyhow::bail!("go: unsupported assignment target `{other}`"),
            }
        }
        Ok(out)
    }

    /// The expressions in an `expression_list` (or a single expression).
    fn values_in(&mut self, node: Node) -> Result<Vec<Expression>> {
        let mut out = Vec::new();
        for c in node.children(&mut node.walk()) {
            match c.kind() {
                "," | "expression_list" => {}
                _ => out.push(self.visit_expression(c)?),
            }
        }
        Ok(out)
    }

    fn visit_block(&mut self, node: Node) -> Result<Vec<Statement>> {
        let mut body = Vec::new();
        for child in node.children(&mut node.walk()) {
            body.extend(self.visit_statements(child)?);
        }
        Ok(body)
    }

    fn visit_expression(&mut self, node: Node) -> Result<Expression> {
        let node = self.base.unwrap_parens(node);
        let meta = self.base.create_meta(node, "go", self.file_name);

        match node.kind() {
            "identifier" | "selector_expression" => Ok(Expression::Var {
                name: self.base.text(node)?.to_string(),
                meta,
            }),
            "int_literal" => Ok(Expression::IntLiteral {
                // `1_000` is 1000; the grammar has checked the `_` placement.
                value: BaseWalker::parse_prefixed_int(&self.base.text(node)?.replace('_', ""))?,
                meta,
            }),
            "float_literal" => Ok(Expression::FloatLiteral {
                value: self.base.extract_float_literal(node)?,
                meta,
            }),
            "interpreted_string_literal" => Ok(Expression::StringLiteral {
                value: decode_go_escapes(&self.base.extract_string_literal(node)?)?,
                meta,
            }),
            // Backslashes mean nothing in `…`; Go drops carriage returns.
            "raw_string_literal" => Ok(Expression::StringLiteral {
                value: self.base.extract_string_literal(node)?.replace('\r', ""),
                meta,
            }),
            "true" => Ok(Expression::BoolLiteral { value: true, meta }),
            "false" => Ok(Expression::BoolLiteral { value: false, meta }),
            "nil" => Ok(Expression::NullLiteral { meta }),
            "binary_expression" => {
                let left =
                    Box::new(self.visit_expression(node.child_by_field_name("left").unwrap())?);
                let operator = self.base.child_text(node, "operator")?.to_string();
                let right =
                    Box::new(self.visit_expression(node.child_by_field_name("right").unwrap())?);
                Ok(Expression::BinaryOp {
                    operator,
                    left,
                    right,
                    meta,
                })
            }
            "call_expression" => {
                let func_node = node.child_by_field_name("function").unwrap();
                let args_node = node.child_by_field_name("arguments").unwrap();
                let mut args = Vec::new();
                for arg in args_node.children(&mut args_node.walk()) {
                    if arg.kind() != "(" && arg.kind() != ")" && arg.kind() != "," {
                        args.push(self.visit_expression(arg)?);
                    }
                }

                let func_name = self.base.text(func_node)?;

                match func_name {
                    "fmt.Println" | "println" => args = print::spaced(args, &meta),
                    "fmt.Print" => return print::print_operands(args, meta),
                    _ => {}
                }

                // Use centralized capability mapping
                if let Some(cap_name) = crush_walker_core::map_to_capability("go", func_name) {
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
            _ => {
                if node.child_count() == 1 {
                    self.visit_expression(node.child(0).unwrap())
                } else {
                    anyhow::bail!(
                        "go: `{}` expressions are not supported by the Crush Go walker",
                        node.kind()
                    )
                }
            }
        }
    }
}

/// Go evaluates every right-hand side before it stores any: `a, b = b, a`
/// swaps. With more than one value, each goes through a temporary first.
fn evaluate_first(
    values: Vec<Expression>,
    node: Node,
    meta: &HashMap<String, serde_json::Value>,
) -> (Vec<Statement>, Vec<Expression>) {
    if values.len() < 2 {
        return (Vec::new(), values);
    }
    let at = node.start_position();
    values
        .into_iter()
        .enumerate()
        .map(|(i, value)| {
            let name = format!("__crush_go_{}_{}_{i}", at.row + 1, at.column + 1);
            let store = Statement::VarDecl {
                name: name.clone(),
                value,
                type_hint: CastType::Any,
                meta: meta.clone(),
            };
            let load = Expression::Var {
                name,
                meta: meta.clone(),
            };
            (store, load)
        })
        .unzip()
}

#[cfg(test)]
mod tests {
    use crate::*;
    use crush_walker_core::{frontend_pipeline, TreeSitterFrontend};

    #[test]
    fn test_treesitter_frontend_adapter() {
        let walker = GoWalker {
            file_name: "test.go".to_string(),
        };
        let frontend = TreeSitterFrontend::new(walker, "go", &[".go"]);

        let source = r#"
package main

func main() {
    fmt.Println("hello")
}
"#;

        let (report, program) = frontend_pipeline(&frontend, source).unwrap();
        assert_eq!(report.lang, "go");
        assert_eq!(program.lang.unwrap(), "go");
        assert_eq!(program.entry, "main");
        assert!(program.functions.contains_key("main"));
    }

    // `"a\\nb"` kept its backslash and printed on one line.
    #[test]
    fn string_escapes_are_decoded() {
        let value = |literal: &str| {
            let src = format!("package main\nfunc main() {{\n a := {literal}\n}}\n");
            walk_go(&src).map(|p| match &p.functions["main"].body[0] {
                Statement::VarDecl {
                    value: Expression::StringLiteral { value, .. },
                    ..
                } => value.clone(),
                other => panic!("{literal}: {other:?}"),
            })
        };
        for (literal, want) in [
            (r#""a\nb\tc""#, "a\nb\tc"),
            (r#""\"q\" \\""#, "\"q\" \\"),
            (r#""\x41\101\u00e9\U0001F600""#, "AAé😀"),
            (r#""\xc3\xa9""#, "é"),
            (r#""\a\b\f\r\v""#, "\x07\x08\x0c\r\x0b"),
            (r#""é""#, "é"),
            (r"`a\nb`", r"a\nb"),
        ] {
            assert_eq!(value(literal).unwrap(), want, "{literal}");
        }
        assert!(value(r#""\xff""#).is_err());
    }

    #[test]
    fn test_treesitter_frontend_parse_errors() {
        let walker = GoWalker {
            file_name: "bad.go".to_string(),
        };
        let frontend = TreeSitterFrontend::new(walker, "go", &[".go"]);

        // Invalid Go fails loudly now: it used to lower to `null` silently.
        assert!(frontend_pipeline(&frontend, "this is not go").is_err());
    }

    // Expected values are what `go run` prints.
    #[test]
    fn var_without_a_value_holds_the_zero_value() {
        let run =
            |body: &str| crate::sdk::run_go(&format!("package main\nfunc main() {{\n{body}\n}}\n"));
        assert_eq!(
            run("var n int\nfmt.Println(n)\nn = n + 1\nfmt.Println(n)").unwrap(),
            "0\n1"
        );
        assert_eq!(
            run("var s string\nvar b bool\nfmt.Println(s + \"x\")\nfmt.Println(b)").unwrap(),
            "x\nfalse"
        );
        assert_eq!(
            run("var a, b int\nfmt.Println(a + b)\nvar c, d = 3, 4\nfmt.Println(c * d)").unwrap(),
            "0\n12"
        );
        assert_eq!(run("var p []int\nfmt.Println(p == nil)").unwrap(), "true");
        let err = run("var a [3]int").unwrap_err().to_string();
        assert!(err.contains("`[3]int`"), "{err}");
    }

    // Expected values are what `go run` prints.
    #[test]
    fn function_signatures() {
        let run = |src: &str| crate::sdk::run_go(&format!("package main\n{src}\n"));
        // `a, b int` declared `a` alone.
        assert_eq!(
            run("func f(a, b int, s string) int { return a - b + len(s) }\nfunc main() { fmt.Println(f(9, 2, \"xy\")) }")
                .unwrap(),
            "9"
        );
        assert_eq!(
            run("func f(_ int, _, b int) int { return b }\nfunc g(int, string) int { return 1 }\nfunc main() { fmt.Println(f(1, 2, 3) + g(4, \"\")) }")
                .unwrap(),
            "4"
        );
        // A bare `return` returned null.
        assert_eq!(
            run("func f(x int) (r int) {\n r = x + 1\n return\n}\nfunc g(x int) (r int, ) {\n if x > 0 { return 5 }\n return\n}\nfunc h() { return }\nfunc main() { h(); fmt.Println(f(1) * 100 + g(1) * 10 + g(0)) }")
                .unwrap(),
            "250"
        );
        for (src, message) in [
            ("func f(xs ...int) int { return 1 }", "`xs ...int`"),
            ("func f() (a, b int) { return }", "`return` of 2 values"),
        ] {
            let err = run(&format!("{src}\nfunc main() {{}}"))
                .unwrap_err()
                .to_string();
            assert!(err.contains(message), "{err}");
        }
    }

    /// Parse `src` as Go and run the walker.
    fn walk_go(src: &str) -> anyhow::Result<crush_cast::Program> {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_go::LANGUAGE.into())
            .unwrap();
        let tree = parser.parse(src, None).unwrap();
        GoWalker {
            file_name: "t.go".to_string(),
        }
        .walk(&tree, src.as_bytes())
    }

    fn main_body(src: &str) -> Vec<Statement> {
        walk_go(src)
            .unwrap()
            .functions
            .get("main")
            .unwrap()
            .body
            .clone()
    }

    // CRUSH-198: `a := 7` was dropped (the walker matched the wrong node name),
    // so `a` read as uninitialised. It must lower to a `VarDecl` now.
    #[test]
    fn short_var_declaration_is_not_dropped() {
        let body = main_body("package main\nfunc main() {\n a := 7\n fmt.Println(a)\n}\n");
        assert!(
            matches!(body.first(), Some(Statement::VarDecl { name, .. }) if name == "a"),
            "got {body:?}"
        );
    }

    // CRUSH-198: `var`, assignment and C-style `for` must lower, not drop.
    #[test]
    fn var_assignment_and_for_lower() {
        let body = main_body(
            "package main\nfunc main() {\n var b = 3\n b = b + 1\n for i := 0; i < 3; i++ {\n  b = b + i\n }\n}\n",
        );
        assert!(
            matches!(body[0], Statement::VarDecl { .. }),
            "var: {body:?}"
        );
        assert!(
            matches!(body[1], Statement::Assign { .. }),
            "assign: {body:?}"
        );
        // `for i := 0; i < 3; i++` lowers to the initializer then a `while`.
        assert!(
            matches!(body[2], Statement::VarDecl { .. }),
            "for init: {body:?}"
        );
        assert!(
            matches!(body[3], Statement::While { .. }),
            "for body: {body:?}"
        );
    }

    // CRUSH-198: unsupported statements are a loud error, never a silent drop.
    #[test]
    fn unsupported_statements_are_loud() {
        for src in [
            "package main\nfunc main() {\n switch 1 {\n case 1:\n }\n}\n",
            "package main\nfunc main() {\n defer f()\n}\n",
            "package main\nfunc main() {\n for i, v := range xs {\n }\n}\n",
            "package main\nfunc main() {\n for i := range xs {\n }\n}\n",
        ] {
            let err = walk_go(src).unwrap_err().to_string();
            assert!(
                err.contains("not supported"),
                "expected a loud error, got: {err}"
            );
        }
    }

    // CRUSH-198: unknown expressions are a loud error, not `NullLiteral`.
    #[test]
    fn unsupported_expressions_are_loud() {
        let err = walk_go("package main\nfunc main() {\n a := []int{1}\n}\n")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("not supported"),
            "expected a loud error, got: {err}"
        );
    }

    // `010` is octal in Go: it lowered as 10.
    #[test]
    fn int_literal_prefixes() {
        for (text, want) in [
            ("0", 0),
            ("42", 42),
            ("010", 8),
            ("0o755", 493),
            ("0x1F", 31),
            ("0b101", 5),
            ("1_000", 1000),
        ] {
            let body = main_body(&format!("package main\nfunc main() {{\n a := {text}\n}}\n"));
            assert!(
                matches!(&body[0], Statement::VarDecl { value: Expression::IntLiteral { value, .. }, .. } if *value == want),
                "{text}: {body:?}"
            );
        }
        assert!(walk_go("package main\nfunc main() {\n a := 0x8000000000000000\n}\n").is_err());
    }

    // CRUSH-198: `return a, b` used to keep only `a` silently.
    #[test]
    fn multiple_return_values_are_loud() {
        let err = walk_go("package main\nfunc f() (int, int) {\n return 1, 2\n}\n")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("not supported"),
            "expected a loud error, got: {err}"
        );
    }
}

// ── Adapter ──────────────────────────────────────────────────────────────────

use crush_walker_core::LanguageAdapter;

pub struct GoAdapter;
impl LanguageAdapter for GoAdapter {
    fn language_name(&self) -> &'static str {
        "go"
    }
    fn file_extensions(&self) -> &[&'static str] {
        &["go"]
    }
    fn walk(
        &self,
        source: &str,
        filename: &str,
    ) -> anyhow::Result<(crush_walker_core::FeatureReport, crush_cast::Program)> {
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&tree_sitter_go::LANGUAGE.into())
            .map_err(|e| anyhow::anyhow!("tree-sitter-go init: {e}"))?;
        let tree = parser
            .parse(source, None)
            .ok_or_else(|| anyhow::anyhow!("Go parse failed"))?;
        let walker = crate::GoWalker {
            file_name: filename.to_string(),
        };
        let program = walker.walk(&tree, source.as_bytes())?;
        Ok((
            crush_walker_core::FeatureReport {
                lang: "go".to_string(),
                ..Default::default()
            },
            program,
        ))
    }
}
mod print;
pub mod sdk;
