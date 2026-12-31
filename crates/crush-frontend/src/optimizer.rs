use crush_cast::*;
use std::collections::{HashMap, HashSet};

pub struct Optimizer;

impl Optimizer {
    pub fn optimize(program: &mut Program) {
        // Folding `if true { … }` moves a block's statements into the block
        // around it, so names must already say which binding they mean (#634).
        crate::scoping::resolve(program);
        for func in program.functions.values_mut() {
            Self::optimize_function(func);
        }
    }

    fn optimize_function(func: &mut Function) {
        let mut consts = HashMap::new();
        Self::optimize_block_with_consts(&mut func.body, &mut consts);
    }

    fn optimize_block_with_consts(
        stmts: &mut Vec<Statement>,
        consts: &mut HashMap<String, Expression>,
    ) {
        let mut out = Vec::new();
        let input = std::mem::take(stmts);

        for stmt in input {
            let optimized = Self::optimize_stmt_owned(stmt, consts);
            for s in optimized {
                let terminal = matches!(s, Statement::Return { .. } | Statement::Throw { .. });
                out.push(s);
                if terminal {
                    *stmts = out;
                    return;
                }
            }
        }

        *stmts = out;
    }

    fn optimize_stmt_owned(
        stmt: Statement,
        consts: &mut HashMap<String, Expression>,
    ) -> Vec<Statement> {
        // A match arm or lambda body inside this statement's expressions may
        // assign a variable; nothing known about it survives the statement.
        let mut expr_mutated = HashSet::new();
        Self::collect_mutated_in_stmt_exprs(&stmt, &mut expr_mutated);
        for var in expr_mutated {
            consts.remove(&var);
        }
        match stmt {
            Statement::VarDecl {
                name,
                mut value,
                type_hint,
                meta,
            } => {
                Self::replace_vars_expr(&mut value, consts);
                Self::optimize_expr(&mut value);
                if let Some(const_expr) = Self::as_constant_expr(&value) {
                    consts.insert(name.clone(), const_expr);
                } else {
                    consts.remove(&name);
                }

                vec![Statement::VarDecl {
                    name,
                    value,
                    type_hint,
                    meta,
                }]
            }
            Statement::Assign {
                target,
                mut value,
                meta,
            } => {
                // Invalidate the target before rewriting its RHS. Otherwise a
                // self-referential update such as `total = total + item`
                // observes the stale constant from the declaration instead of
                // the loop-carried runtime value.
                consts.remove(&target);
                Self::replace_vars_expr(&mut value, consts);
                Self::optimize_expr(&mut value);
                vec![Statement::Assign {
                    target,
                    value,
                    meta,
                }]
            }
            Statement::Export {
                name,
                mut value,
                meta,
            } => {
                Self::replace_vars_expr(&mut value, consts);
                Self::optimize_expr(&mut value);
                vec![Statement::Export { name, value, meta }]
            }
            Statement::ExprStmt { mut expr, meta } => {
                Self::replace_vars_expr(&mut expr, consts);
                Self::optimize_expr(&mut expr);
                vec![Statement::ExprStmt { expr, meta }]
            }
            Statement::Return { mut value, meta } => {
                if let Some(v) = &mut value {
                    Self::replace_vars_expr(v, consts);
                    Self::optimize_expr(v);
                }
                vec![Statement::Return { value, meta }]
            }
            Statement::Throw { mut value, meta } => {
                Self::replace_vars_expr(&mut value, consts);
                Self::optimize_expr(&mut value);
                vec![Statement::Throw { value, meta }]
            }
            Statement::If {
                mut condition,
                mut then_body,
                mut else_body,
                meta,
            } => {
                Self::replace_vars_expr(&mut condition, consts);
                Self::optimize_expr(&mut condition);

                let parent_consts = consts.clone();
                let mut then_consts = parent_consts.clone();
                Self::optimize_block_with_consts(&mut then_body, &mut then_consts);

                let mut else_consts = parent_consts.clone();
                if let Some(eb) = &mut else_body {
                    Self::optimize_block_with_consts(eb, &mut else_consts);
                }

                if let Expression::BoolLiteral { value, .. } = condition {
                    // Only one branch survives; what it established holds.
                    if value {
                        *consts = then_consts;
                        then_body
                    } else {
                        *consts = else_consts;
                        else_body.unwrap_or_default()
                    }
                } else {
                    // Either branch may have run: anything either one assigns
                    // is unknown afterwards. Restoring the pre-`if` constants
                    // unconditionally folded `let n = 0; if c { n = n + 1 };
                    // print(n)` to `print(0)` (CRUSH-143).
                    let mut mutated = HashSet::new();
                    Self::collect_mutated_vars(&then_body, &mut mutated);
                    if let Some(eb) = &else_body {
                        Self::collect_mutated_vars(eb, &mut mutated);
                    }
                    *consts = parent_consts;
                    for var in mutated {
                        consts.remove(&var);
                    }
                    vec![Statement::If {
                        condition,
                        then_body,
                        else_body,
                        meta,
                    }]
                }
            }
            Statement::While {
                mut condition,
                mut body,
                meta,
            } => {
                let mut mutated = HashSet::new();
                Self::collect_mutated_vars(&body, &mut mutated);
                for var in mutated {
                    consts.remove(&var);
                }

                Self::replace_vars_expr(&mut condition, consts);
                Self::optimize_expr(&mut condition);
                let mut loop_consts = consts.clone();
                Self::optimize_block_with_consts(&mut body, &mut loop_consts);
                consts.clear();

                vec![Statement::While {
                    condition,
                    body,
                    meta,
                }]
            }
            Statement::For {
                variable,
                mut iterable,
                mut body,
                meta,
            } => {
                Self::replace_vars_expr(&mut iterable, consts);
                Self::optimize_expr(&mut iterable);
                let mut for_consts = consts.clone();
                for_consts.remove(&variable);
                // A loop-carried assignment cannot use a value known only
                // before the first iteration (including walker intrinsics).
                let mut mutated = HashSet::new();
                Self::collect_mutated_vars(&body, &mut mutated);
                for name in mutated {
                    for_consts.remove(&name);
                }
                Self::optimize_block_with_consts(&mut body, &mut for_consts);
                consts.clear();

                vec![Statement::For {
                    variable,
                    iterable,
                    body,
                    meta,
                }]
            }
            Statement::SetField {
                mut target,
                field,
                mut value,
                meta,
            } => {
                Self::replace_vars_expr(&mut target, consts);
                Self::replace_vars_expr(&mut value, consts);
                Self::optimize_expr(&mut target);
                Self::optimize_expr(&mut value);
                vec![Statement::SetField {
                    target,
                    field,
                    value,
                    meta,
                }]
            }
            Statement::TryCatch {
                mut body,
                error_var,
                mut handler,
                meta,
            } => {
                let mut body_consts = consts.clone();
                Self::optimize_block_with_consts(&mut body, &mut body_consts);
                // The handler can run after any prefix of the body, so a
                // variable assigned anywhere in the body is unknown there.
                let mut handler_consts = consts.clone();
                let mut mutated = HashSet::new();
                Self::collect_mutated_vars(&body, &mut mutated);
                for var in mutated {
                    handler_consts.remove(&var);
                }
                handler_consts.remove(&error_var);
                Self::optimize_block_with_consts(&mut handler, &mut handler_consts);
                consts.clear();

                vec![Statement::TryCatch {
                    body,
                    error_var,
                    handler,
                    meta,
                }]
            }
            // A polyglot block can write any variable back (`polyglot_output`),
            // so nothing known before it is known after it. Without this, a
            // later read was folded to the pre-block constant (CRUSH-131).
            block @ Statement::LangBlock { .. } => {
                consts.clear();
                vec![block]
            }
            other => vec![other],
        }
    }

    fn as_constant_expr(expr: &Expression) -> Option<Expression> {
        match expr {
            Expression::IntLiteral { .. }
            | Expression::FloatLiteral { .. }
            | Expression::StringLiteral { .. }
            | Expression::BoolLiteral { .. }
            | Expression::NullLiteral { .. } => Some(expr.clone()),
            _ => None,
        }
    }

    fn replace_vars_expr(expr: &mut Expression, consts: &HashMap<String, Expression>) {
        match expr {
            Expression::Var { name, .. } => {
                if let Some(value) = consts.get(name) {
                    *expr = value.clone();
                }
            }
            Expression::BinaryOp { left, right, .. } => {
                Self::replace_vars_expr(left, consts);
                Self::replace_vars_expr(right, consts);
            }
            Expression::UnaryOp { operand, .. } => {
                Self::replace_vars_expr(operand, consts);
            }
            Expression::Call { function, args, .. } => {
                let skip = usize::from(
                    crate::walker_intrinsics::lookup(function)
                        .is_some_and(|intrinsic| intrinsic.variable_target),
                );
                for arg in args.iter_mut().skip(skip) {
                    Self::replace_vars_expr(arg, consts);
                }
            }
            Expression::CapabilityCall { args, .. } => {
                for arg in args {
                    Self::replace_vars_expr(arg, consts);
                }
            }
            Expression::MethodCall { target, args, .. } => {
                Self::replace_vars_expr(target, consts);
                for arg in args {
                    Self::replace_vars_expr(arg, consts);
                }
            }
            Expression::CallValue { callee, args, .. } => {
                Self::replace_vars_expr(callee, consts);
                for arg in args {
                    Self::replace_vars_expr(arg, consts);
                }
            }
            Expression::ArrayLiteral { elements, .. } => {
                for el in elements {
                    Self::replace_vars_expr(el, consts);
                }
            }
            Expression::ObjectLiteral { properties, .. } => {
                for (_, value) in properties {
                    Self::replace_vars_expr(value, consts);
                }
            }
            Expression::GetField { target, .. } => {
                Self::replace_vars_expr(target, consts);
            }
            Expression::Index { target, index, .. } => {
                Self::replace_vars_expr(target, consts);
                Self::replace_vars_expr(index, consts);
            }
            Expression::Await { expression, .. } => {
                Self::replace_vars_expr(expression, consts);
            }
            Expression::Scope { .. } => {
                // Scope bodies may mutate locals and spawn tasks; skip constant
                // propagation across the scope boundary.
            }
            _ => {}
        }
    }

    fn optimize_expr(expr: &mut Expression) {
        match expr {
            Expression::BinaryOp {
                operator,
                left,
                right,
                meta,
            } => {
                Self::optimize_expr(left);
                Self::optimize_expr(right);

                // No algebraic identities (`x*0`, `x*1`, `x+0`, `2*x` -> `x+x`):
                // without type or purity information they changed results —
                // `"a" + 0`, `0 * f()` dropping the call, `2 * f()` running `f`
                // twice (CRUSH-189, GitHub #92). Literal operands are covered by
                // the folding below.

                // Constant folding for Ints.
                if let (
                    Expression::IntLiteral { value: l_val, .. },
                    Expression::IntLiteral { value: r_val, .. },
                ) = (&**left, &**right)
                {
                    // Checked: on overflow (or `i64::MIN / -1`) leave the
                    // expression for the runtime to report, instead of
                    // panicking the compiler (CRUSH-189).
                    let folded = match operator.as_str() {
                        "+" => l_val.checked_add(*r_val),
                        "-" => l_val.checked_sub(*r_val),
                        "*" => l_val.checked_mul(*r_val),
                        "/" => l_val.checked_div(*r_val),
                        "%" => l_val.checked_rem(*r_val),
                        _ => None,
                    };

                    if let Some(val) = folded {
                        *expr = Expression::IntLiteral {
                            value: val,
                            meta: meta.clone(),
                        };
                        return;
                    }
                }

                // Constant folding for floats.
                if let (
                    Expression::FloatLiteral { value: l_val, .. },
                    Expression::FloatLiteral { value: r_val, .. },
                ) = (&**left, &**right)
                {
                    let folded = match operator.as_str() {
                        "+" => Some(l_val + r_val),
                        "-" => Some(l_val - r_val),
                        "*" => Some(l_val * r_val),
                        "/" if *r_val != 0.0 => Some(l_val / r_val),
                        _ => None,
                    };

                    // CAST/CASM JSON cannot encode NaN or infinity. Keep the
                    // operation at runtime, where Value::Float represents them.
                    if let Some(val) = folded.filter(|v| v.is_finite()) {
                        *expr = Expression::FloatLiteral {
                            value: val,
                            meta: meta.clone(),
                        };
                        return;
                    }
                }

                // Bool folding.
                if let (
                    Expression::BoolLiteral { value: l_val, .. },
                    Expression::BoolLiteral { value: r_val, .. },
                ) = (&**left, &**right)
                {
                    let folded = match operator.as_str() {
                        "&&" => Some(*l_val && *r_val),
                        "||" => Some(*l_val || *r_val),
                        _ => None,
                    };
                    if let Some(val) = folded {
                        *expr = Expression::BoolLiteral {
                            value: val,
                            meta: meta.clone(),
                        };
                        return;
                    }
                }

                // String concat folding.
                if let (
                    Expression::StringLiteral { value: l_val, .. },
                    Expression::StringLiteral { value: r_val, .. },
                ) = (&**left, &**right)
                    && operator == "+"
                {
                    *expr = Expression::StringLiteral {
                        value: format!("{}{}", l_val, r_val),
                        meta: meta.clone(),
                    };
                }
            }
            Expression::UnaryOp {
                operator,
                operand,
                meta,
            } => {
                Self::optimize_expr(operand);
                if let Expression::IntLiteral { value, .. } = &**operand
                    && operator == "-"
                    && let Some(negated) = value.checked_neg()
                {
                    *expr = Expression::IntLiteral {
                        value: negated,
                        meta: meta.clone(),
                    };
                    return;
                }
                if let Expression::BoolLiteral { value, .. } = &**operand
                    && operator == "!"
                {
                    *expr = Expression::BoolLiteral {
                        value: !value,
                        meta: meta.clone(),
                    };
                }
            }
            Expression::Call { args, .. } => {
                for arg in args {
                    Self::optimize_expr(arg);
                }
            }
            Expression::CapabilityCall { args, .. } => {
                for arg in args {
                    Self::optimize_expr(arg);
                }
            }
            Expression::MethodCall { target, args, .. } => {
                Self::optimize_expr(target);
                for arg in args {
                    Self::optimize_expr(arg);
                }
            }
            Expression::CallValue { callee, args, .. } => {
                Self::optimize_expr(callee);
                for arg in args {
                    Self::optimize_expr(arg);
                }
            }
            Expression::ArrayLiteral { elements, .. } => {
                for el in elements {
                    Self::optimize_expr(el);
                }
            }
            Expression::ObjectLiteral { properties, .. } => {
                for (_, value) in properties {
                    Self::optimize_expr(value);
                }
            }
            Expression::GetField { target, .. } => {
                Self::optimize_expr(target);
            }
            Expression::Index { target, index, .. } => {
                Self::optimize_expr(target);
                Self::optimize_expr(index);
            }
            _ => {}
        }
    }

    /// Variables a statement's *expressions* may assign: a `match` arm body
    /// or a lambda body is a statement list nested inside an expression, so
    /// an assignment there changes what a name holds after the enclosing
    /// statement. Without this, `let r = "a"; match x { 2 => { r = "b" } };
    /// print(r)` folded to `print("a")` (GitHub issue #147).
    fn collect_mutated_in_stmt_exprs(stmt: &Statement, out: &mut HashSet<String>) {
        match stmt {
            Statement::VarDecl { value: v, .. }
            | Statement::Assign { value: v, .. }
            | Statement::Export { value: v, .. }
            | Statement::ExprStmt { expr: v, .. }
            | Statement::Return { value: Some(v), .. }
            | Statement::Throw { value: v, .. } => Self::collect_mutated_in_expr(v, out),
            Statement::If { condition, .. } => Self::collect_mutated_in_expr(condition, out),
            Statement::While { condition, .. } => Self::collect_mutated_in_expr(condition, out),
            Statement::For { iterable, .. } => Self::collect_mutated_in_expr(iterable, out),
            Statement::SetField { target, value, .. } => {
                Self::collect_mutated_in_expr(target, out);
                Self::collect_mutated_in_expr(value, out);
            }
            _ => {}
        }
    }

    fn collect_mutated_in_expr(expr: &Expression, out: &mut HashSet<String>) {
        if let Expression::Call { function, args, .. } = expr
            && crate::walker_intrinsics::lookup(function)
                .is_some_and(|intrinsic| intrinsic.writes_binding)
            && let Some(Expression::Var { name, .. }) = args.first()
        {
            out.insert(name.clone());
        }
        match expr {
            Expression::Match {
                expression, arms, ..
            } => {
                Self::collect_mutated_in_expr(expression, out);
                for arm in arms {
                    Self::collect_mutated_vars(&arm.body, out);
                }
            }
            Expression::Lambda { body, .. } => Self::collect_mutated_vars(body, out),
            Expression::BinaryOp { left, right, .. } => {
                Self::collect_mutated_in_expr(left, out);
                Self::collect_mutated_in_expr(right, out);
            }
            Expression::Range { start, end, .. } => {
                Self::collect_mutated_in_expr(start, out);
                Self::collect_mutated_in_expr(end, out);
            }
            Expression::UnaryOp { operand: e, .. }
            | Expression::GetField { target: e, .. }
            | Expression::Await { expression: e, .. }
            | Expression::DomQuery { selector: e, .. } => Self::collect_mutated_in_expr(e, out),
            Expression::Index { target, index, .. } => {
                Self::collect_mutated_in_expr(target, out);
                Self::collect_mutated_in_expr(index, out);
            }
            Expression::MethodCall { target, args, .. } => {
                Self::collect_mutated_in_expr(target, out);
                for a in args {
                    Self::collect_mutated_in_expr(a, out);
                }
            }
            Expression::CallValue { callee, args, .. } => {
                Self::collect_mutated_in_expr(callee, out);
                for a in args {
                    Self::collect_mutated_in_expr(a, out);
                }
            }
            Expression::Call { args: es, .. }
            | Expression::CapabilityCall { args: es, .. }
            | Expression::Construct { args: es, .. }
            | Expression::VectorMath { args: es, .. }
            | Expression::Spawn { args: es, .. }
            | Expression::Pipeline { segments: es, .. }
            | Expression::ArrayLiteral { elements: es, .. }
            | Expression::TupleLiteral { elements: es, .. }
            | Expression::ListLiteral { elements: es, .. }
            | Expression::VectorLiteral { elements: es, .. }
            | Expression::SetLiteral { elements: es, .. } => {
                for e in es {
                    Self::collect_mutated_in_expr(e, out);
                }
            }
            Expression::ObjectLiteral { properties, .. } => {
                for (_, v) in properties {
                    Self::collect_mutated_in_expr(v, out);
                }
            }
            Expression::Scope { body, .. } => {
                Self::collect_mutated_vars(body, out);
            }
            _ => {}
        }
    }

    fn collect_mutated_vars(stmts: &[Statement], out: &mut HashSet<String>) {
        for stmt in stmts {
            Self::collect_mutated_in_stmt_exprs(stmt, out);
            match stmt {
                Statement::Assign { target, .. } => {
                    out.insert(target.clone());
                }
                // A `let` in a nested block, and a `@lang` block's write-back
                // variable, can also change what a name holds afterwards.
                Statement::VarDecl { name, .. } => {
                    out.insert(name.clone());
                }
                Statement::LangBlock { meta, .. } => {
                    for var in crate::semantics::polyglot_outputs(meta) {
                        out.insert(var);
                    }
                }
                Statement::If {
                    then_body,
                    else_body,
                    ..
                } => {
                    Self::collect_mutated_vars(then_body, out);
                    if let Some(eb) = else_body {
                        Self::collect_mutated_vars(eb, out);
                    }
                }
                Statement::While { body, .. } => {
                    Self::collect_mutated_vars(body, out);
                }
                Statement::For { variable, body, .. } => {
                    out.insert(variable.clone());
                    Self::collect_mutated_vars(body, out);
                }
                Statement::TryCatch {
                    body,
                    error_var,
                    handler,
                    ..
                } => {
                    Self::collect_mutated_vars(body, out);
                    out.insert(error_var.clone());
                    Self::collect_mutated_vars(handler, out);
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod rust_method_float_tests {
    use super::*;
    #[test]
    fn nonfinite_results_stay_runtime_operations() {
        for (op, a, b) in [
            ("*", 1e308, 1e308),
            ("+", 1e308, 1e308),
            ("-", -1e308, 1e308),
        ] {
            let mut e = Expression::BinaryOp {
                operator: op.into(),
                left: Box::new(Expression::FloatLiteral {
                    value: a,
                    meta: Default::default(),
                }),
                right: Box::new(Expression::FloatLiteral {
                    value: b,
                    meta: Default::default(),
                }),
                meta: Default::default(),
            };
            Optimizer::optimize_expr(&mut e);
            assert!(matches!(e, Expression::BinaryOp { .. }));
        }
    }

    #[test]
    fn collect_mutated_vars_tracks_for_and_catch_bindings() {
        let stmts = vec![
            Statement::For {
                variable: "i".into(),
                iterable: Box::new(Expression::ArrayLiteral {
                    elements: vec![],
                    meta: Default::default(),
                }),
                body: vec![],
                meta: Default::default(),
            },
            Statement::TryCatch {
                body: vec![],
                error_var: "e".into(),
                handler: vec![],
                meta: Default::default(),
            },
        ];
        let mut mutated = HashSet::new();
        Optimizer::collect_mutated_vars(&stmts, &mut mutated);
        assert!(mutated.contains("i"));
        assert!(mutated.contains("e"));
    }
}
