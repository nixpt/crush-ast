//! Python AST expression → CAST expression lowering.

use crush_walker_core::LowerCtx;
use py_ast::Ranged;

use std::collections::HashMap;
use std::convert::TryInto;
use std::sync::atomic::{AtomicUsize, Ordering};

use crush_cast::{CastType, Expression, Statement};
use rustpython_ast as py_ast;

/// Monotonic counter for comprehension temp-array names (`__comp_0`, `__comp_1`, ...).
/// Crush's VM has no lexical block scoping — variables live in one flat
/// per-function namespace (see the `__arr_N`/`__i_N` temps the compiler
/// already generates for desugared `for` loops in `crush-frontend/compiler.rs`)
/// — so uniqueness only needs to hold within one lowering pass, not
/// structurally nest.
static COMP_TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn fresh_comp_temp() -> String {
    let n = COMP_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("__comp_{n}")
}

thread_local! {
    /// Set while an inline `@python` block is lowered (CRUSH-272): a tuple
    /// lowers to an array, which prints as `[1, 2]` and equals the list
    /// `[1, 2]`, so there it is refused instead of silently changing meaning;
    /// so is reading a module attribute (`math.pi`).
    static STRICT_TUPLES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

thread_local! {
    /// The names the enclosing `except … as name` clauses bind, innermost
    /// last, and whether `print` shows that exception by `repr`.
    static CAUGHT: std::cell::RefCell<Vec<(String, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Run `f`, the lowering of a handler that binds its exception to `name`.
pub(crate) fn with_caught<T>(name: Option<&str>, shows_repr: bool, f: impl FnOnce() -> T) -> T {
    let Some(name) = name else { return f() };
    CAUGHT.with(|c| c.borrow_mut().push((name.to_string(), shows_repr)));
    let out = f();
    CAUGHT.with(|c| c.borrow_mut().pop());
    out
}

/// A `print` argument: a caught exception prints its message, not the map
/// that carries it.
fn print_arg(arg: Expression) -> anyhow::Result<Expression> {
    let Expression::Var { name, meta } = &arg else {
        return Ok(arg);
    };
    let caught = CAUGHT.with(|c| c.borrow().iter().rev().find(|(n, _)| n == name).cloned());
    match caught {
        None => Ok(arg),
        Some((_, true)) => anyhow::bail!(
            "`print({name})` of a KeyError is not supported yet (Python shows its `repr`)"
        ),
        // A subscript, because unlike a field read it fails on a missing key.
        Some((_, false)) => {
            let meta = meta.clone();
            let key = Expression::StringLiteral {
                value: "message".to_string(),
                meta: meta.clone(),
            };
            Ok(Expression::Call {
                function: "__crush_subscript__".to_string(),
                args: vec![arg, key],
                meta,
            })
        }
    }
}

/// Run `f` with tuples refused (see `STRICT_TUPLES`).
pub(crate) fn with_strict_tuples<T>(f: impl FnOnce() -> T) -> T {
    let before = STRICT_TUPLES.with(|s| s.replace(true));
    let out = f();
    STRICT_TUPLES.with(|s| s.set(before));
    out
}

fn refuse_tuple_if_strict() -> anyhow::Result<()> {
    if STRICT_TUPLES.with(|s| s.get()) {
        anyhow::bail!(
            "tuples are not supported yet: the walker makes them lists, which print as `[...]` \
             and compare equal to lists"
        );
    }
    Ok(())
}

/// One `left op right` link of a comparison.
fn lower_compare_link(
    op: &py_ast::CmpOp,
    left: Expression,
    right: Expression,
    meta: HashMap<String, serde_json::Value>,
) -> Expression {
    match op {
        py_ast::CmpOp::Eq => Expression::BinaryOp {
            operator: "==".to_string(),
            left: Box::new(left),
            right: Box::new(right),
            meta,
        },
        py_ast::CmpOp::NotEq => Expression::BinaryOp {
            operator: "!=".to_string(),
            left: Box::new(left),
            right: Box::new(right),
            meta,
        },
        py_ast::CmpOp::Lt => Expression::BinaryOp {
            operator: "<".to_string(),
            left: Box::new(left),
            right: Box::new(right),
            meta,
        },
        py_ast::CmpOp::LtE => Expression::BinaryOp {
            operator: "<=".to_string(),
            left: Box::new(left),
            right: Box::new(right),
            meta,
        },
        py_ast::CmpOp::Gt => Expression::BinaryOp {
            operator: ">".to_string(),
            left: Box::new(left),
            right: Box::new(right),
            meta,
        },
        py_ast::CmpOp::GtE => Expression::BinaryOp {
            operator: ">=".to_string(),
            left: Box::new(left),
            right: Box::new(right),
            meta,
        },
        py_ast::CmpOp::In => Expression::Call {
            function: "__crush_contains__".to_string(),
            args: vec![right, left],
            meta,
        },
        py_ast::CmpOp::NotIn => Expression::UnaryOp {
            operator: "not".to_string(),
            operand: Box::new(Expression::Call {
                function: "__crush_contains__".to_string(),
                args: vec![right, left],
                meta: meta.clone(),
            }),
            meta,
        },
        py_ast::CmpOp::Is => Expression::Call {
            function: "__crush_is__".to_string(),
            args: vec![left, right],
            meta,
        },
        py_ast::CmpOp::IsNot => Expression::UnaryOp {
            operator: "not".to_string(),
            operand: Box::new(Expression::Call {
                function: "__crush_is__".to_string(),
                args: vec![left, right],
                meta: meta.clone(),
            }),
            meta,
        },
    }
}

/// True when evaluating `expr` twice can't be told apart from evaluating it
/// once. Lowered Python has no operator overloading or properties, so only a
/// call-like form can run code; those stay out of this list.
pub(crate) fn is_repeatable(expr: &py_ast::Expr) -> bool {
    match expr {
        py_ast::Expr::Name(_) | py_ast::Expr::Constant(_) => true,
        py_ast::Expr::UnaryOp(u) => is_repeatable(&u.operand),
        py_ast::Expr::BinOp(b) => is_repeatable(&b.left) && is_repeatable(&b.right),
        py_ast::Expr::Attribute(a) => is_repeatable(&a.value),
        py_ast::Expr::Subscript(i) => is_repeatable(&i.value) && is_repeatable(&i.slice),
        _ => false,
    }
}

/// Whether an expression is a bool whatever its operands hold.
fn is_bool(expr: &py_ast::Expr) -> bool {
    match expr {
        py_ast::Expr::Compare(_) => true,
        py_ast::Expr::UnaryOp(e) => matches!(e.op, py_ast::UnaryOp::Not),
        py_ast::Expr::BoolOp(e) => e.values.iter().all(is_bool),
        py_ast::Expr::Constant(e) => matches!(e.value, py_ast::Constant::Bool(_)),
        _ => false,
    }
}

/// Store `value` in `name`, then evaluate `then`: `x := v` is `store_then(x, v, x)`.
fn store_then(
    name: String,
    value: Expression,
    then: Expression,
    meta: HashMap<String, serde_json::Value>,
) -> Expression {
    let target = Expression::Var {
        name,
        meta: meta.clone(),
    };
    let store = Expression::Call {
        function: "__crush_assign__".to_string(),
        args: vec![target.clone(), value],
        meta: meta.clone(),
    };
    // The store yields null, so the ternary always takes its last operand.
    // The other one is there for the checker: a null would make the result
    // an optional.
    Expression::Call {
        function: "__crush_ternary__".to_string(),
        args: vec![store, target, then],
        meta,
    }
}

/// Lower a Python AST expression to a CAST expression.
pub fn lower_expr(expr: &py_ast::Expr, ctx: &LowerCtx<'_>) -> anyhow::Result<Expression> {
    let offset = u32::from(expr.start()) as usize;
    let meta = ctx.meta_at(offset);
    match expr {
        py_ast::Expr::BoolOp(py_ast::ExprBoolOp { op, values, .. }) => {
            let is_and = matches!(op, py_ast::BoolOp::And);
            if values.iter().all(is_bool) {
                let operator = if is_and { "and" } else { "or" };
                let mut operands = values.iter().map(|value| lower_expr(value, ctx));
                let first = operands
                    .next()
                    .ok_or_else(|| anyhow::anyhow!("empty bool op"))??;
                return operands.try_fold(first, |left, right| {
                    Ok(Expression::BinaryOp {
                        operator: operator.to_string(),
                        left: Box::new(left),
                        right: Box::new(right?),
                        meta: meta.clone(),
                    })
                });
            }
            // `a or b` is `t if (t := a) else b`, and `a and b` is
            // `b if (t := a) else t`: the value is an operand, not a bool.
            let (last, rest) = values
                .split_last()
                .ok_or_else(|| anyhow::anyhow!("empty bool op"))?;
            let mut result = lower_expr(last, ctx)?;
            // `t` is read before anything else can run, so one name does for
            // the whole expression.
            let name = format!("__crush_py_operand_{offset}");
            for value in rest.iter().rev() {
                let operand = || Expression::Var {
                    name: name.clone(),
                    meta: meta.clone(),
                };
                let (then, otherwise) = if is_and {
                    (result, operand())
                } else {
                    (operand(), result)
                };
                let choose = Expression::Call {
                    function: "__crush_ternary__".to_string(),
                    args: vec![operand(), then, otherwise],
                    meta: meta.clone(),
                };
                result = store_then(name.clone(), lower_expr(value, ctx)?, choose, meta.clone());
            }
            Ok(result)
        }
        py_ast::Expr::NamedExpr(py_ast::ExprNamedExpr { target, value, .. }) => {
            let value_expr = lower_expr(value, ctx)?;
            let name = name_from_expr(target)?;
            let read = Expression::Var {
                name: name.clone(),
                meta: meta.clone(),
            };
            Ok(store_then(name, value_expr, read, meta))
        }
        py_ast::Expr::BinOp(py_ast::ExprBinOp {
            left, op, right, ..
        }) => {
            let left = lower_expr(left, ctx)?;
            let right = lower_expr(right, ctx)?;
            Ok(lower_binop(op, left, right, meta))
        }
        py_ast::Expr::UnaryOp(py_ast::ExprUnaryOp { op, operand, .. }) => {
            let operand = lower_expr(operand, ctx)?;
            let operator = match op {
                py_ast::UnaryOp::USub => "-",
                py_ast::UnaryOp::UAdd => "+",
                py_ast::UnaryOp::Not => "not",
                py_ast::UnaryOp::Invert => "~",
            };
            Ok(Expression::UnaryOp {
                operator: operator.to_string(),
                operand: Box::new(operand),
                meta,
            })
        }
        py_ast::Expr::Lambda(py_ast::ExprLambda { args, body, .. }) => {
            if args.defaults().next().is_some()
                || args.vararg.is_some()
                || args.kwarg.is_some()
                || !args.kwonlyargs.is_empty()
                || !args.posonlyargs.is_empty()
            {
                anyhow::bail!(
                    "lambda with default, keyword-only, positional-only or */** parameters \
                     is not supported yet"
                );
            }
            let params: Vec<(String, CastType)> = args
                .args
                .iter()
                .map(|a| (a.def.arg.to_string(), CastType::Any))
                .collect();
            let (mut stmts, value) = lower_expr_hoist(body, ctx)?;
            stmts.push(Statement::Return {
                value: Some(value),
                meta: meta.clone(),
            });
            Ok(Expression::Lambda {
                params,
                body: stmts,
                meta: crate::lower_stmt::python_lambda_meta(&meta, Vec::new()),
            })
        }
        py_ast::Expr::IfExp(py_ast::ExprIfExp {
            test, body, orelse, ..
        }) => {
            let test = lower_expr(test, ctx)?;
            let body = lower_expr(body, ctx)?;
            let orelse = lower_expr(orelse, ctx)?;
            Ok(Expression::Call {
                function: "__crush_ternary__".to_string(), // lazy; `__crush_ifexpr__` was an unknown helper
                args: vec![test, body, orelse],
                meta,
            })
        }
        py_ast::Expr::Dict(py_ast::ExprDict { keys, values, .. }) => {
            let mut properties = Vec::new();
            for (k, v) in keys.iter().zip(values.iter()) {
                let key = match k {
                    Some(k) => constant_to_string(k)?,
                    None => anyhow::bail!("dict splat (**expr) not yet supported"),
                };
                let val = lower_expr(v, ctx)?;
                properties.push((key, val));
            }
            Ok(Expression::ObjectLiteral { properties, meta })
        }
        py_ast::Expr::Set { .. } => anyhow::bail!("set literals not yet supported"),
        py_ast::Expr::ListComp { .. } | py_ast::Expr::SetComp { .. } => {
            // These *are* lowerable (see `lower_expr_hoist` / `lower_list_or_set_comprehension`
            // below) — but only from a position that can absorb the hoisted
            // init+loop statements a comprehension needs. `lower_expr` itself
            // returns a bare `Expression` with nowhere to put those, so a
            // comprehension reached through plain `lower_expr` means it showed
            // up nested inside another expression (a binary op, an `if`
            // condition, another comprehension's `elt`, ...) that `lower_stmt`
            // doesn't hoist through. Bail loud rather than silently dropping it.
            anyhow::bail!(
                "comprehension used in a nested expression position not yet supported \
                 (only supported directly as an assignment RHS, a `return` value, or a \
                 call argument)"
            )
        }
        py_ast::Expr::DictComp { .. } => {
            // Confirmed VM gap, not just a missing lowering: crush-vm's SET_FIELD
            // opcode bakes the field name in as a compile-time constant
            // (`crush-vm/src/scheduler.rs` SET_FIELD reads it from `program.consts`
            // by a compile-time index) — there is no "insert at a runtime-computed
            // key" primitive for `Value::Map` anywhere in the VM today. A real
            // `{k: v for ...}` needs one. Filed via `dejavue plan`; not attempted
            // here per the "don't build new opcodes for this ticket" scope.
            anyhow::bail!(
                "dict comprehensions not yet supported — crush-vm has no dynamic-key \
                 map-insert primitive (SET_FIELD requires a compile-time-constant field \
                 name); needs a new opcode, out of scope for this ticket"
            )
        }
        py_ast::Expr::GeneratorExp { .. } => {
            anyhow::bail!(
                "generator expressions not yet supported — they desugar to a real \
                 generator function, which needs VM-level suspend/resume machinery \
                 (tracked separately in docs/design/python-lowering-coverage.md, not \
                 this ticket)"
            )
        }
        py_ast::Expr::Await(py_ast::ExprAwait { value, .. }) => {
            let expr = lower_expr(value, ctx)?;
            Ok(Expression::Await {
                expression: Box::new(expr),
                meta,
            })
        }
        py_ast::Expr::Yield { .. } | py_ast::Expr::YieldFrom { .. } => {
            anyhow::bail!("generators not yet supported")
        }
        py_ast::Expr::Compare(py_ast::ExprCompare {
            left,
            ops,
            comparators,
            ..
        }) => {
            // `a < b < c` is `a < b and b < c`. `lower_expr` has nowhere to hoist
            // a temp, so an intermediate operand is lowered twice; refuse any
            // that could observe that rather than evaluate it twice.
            for middle in &comparators[..comparators.len().saturating_sub(1)] {
                anyhow::ensure!(
                    is_repeatable(middle),
                    "chained comparison with a middle operand that may have side effects \
                     is not supported yet (bind it to a variable first)"
                );
            }
            let mut lhs: &py_ast::Expr = left;
            let mut chain: Option<Expression> = None;
            for (op, rhs) in ops.iter().zip(comparators) {
                let link = lower_compare_link(
                    op,
                    lower_expr(lhs, ctx)?,
                    lower_expr(rhs, ctx)?,
                    meta.clone(),
                );
                chain = Some(match chain {
                    None => link,
                    Some(prev) => Expression::BinaryOp {
                        operator: "and".to_string(),
                        left: Box::new(prev),
                        right: Box::new(link),
                        meta: meta.clone(),
                    },
                });
                lhs = rhs;
            }
            chain.ok_or_else(|| anyhow::anyhow!("comparison with no operators"))
        }
        py_ast::Expr::Call(py_ast::ExprCall {
            func,
            args,
            keywords,
            ..
        }) => {
            let lowered_args: Vec<Expression> = args
                .iter()
                .map(|a| lower_expr(a, ctx))
                .collect::<Result<Vec<_>, _>>()?;
            lower_call(func, lowered_args, keywords, meta, ctx)
        }
        py_ast::Expr::Constant(py_ast::ExprConstant { value, .. }) => lower_constant(value, meta),
        py_ast::Expr::Attribute(py_ast::ExprAttribute { value, attr, .. }) => {
            // `math.pi`: only module *calls* lower (to Crush builtins); the
            // module itself is no value, so reading it would hit an unset
            // local at run time.
            if let py_ast::Expr::Name(py_ast::ExprName { id, .. }) = value.as_ref()
                && MODULES.contains(&id.as_str())
                && STRICT_TUPLES.with(|s| s.get())
            {
                anyhow::bail!(
                    "module attribute `{id}.{attr}` is not supported yet (only calls like `{id}.f(...)`)"
                );
            }
            let target = lower_expr(value, ctx)?;
            Ok(Expression::GetField {
                target: Box::new(target),
                field: attr.to_string(),
                meta,
            })
        }
        py_ast::Expr::Subscript(py_ast::ExprSubscript { value, slice, .. }) => {
            let target = lower_expr(value, ctx)?;
            // If the subscript is a slice (arr[0:2]), emit __crush_slice__
            if let py_ast::Expr::Slice(py_ast::ExprSlice {
                lower, upper, step, ..
            }) = slice.as_ref()
            {
                let start = match lower {
                    Some(e) => lower_expr(e, ctx)?,
                    None => Expression::NullLiteral { meta: meta.clone() },
                };
                let end = match upper {
                    Some(e) => lower_expr(e, ctx)?,
                    None => Expression::NullLiteral { meta: meta.clone() },
                };
                let st = match step {
                    Some(e) => lower_expr(e, ctx)?,
                    None => Expression::NullLiteral { meta: meta.clone() },
                };
                Ok(Expression::Call {
                    function: "__crush_slice__".to_string(),
                    args: vec![target, start, end, st],
                    meta,
                })
            } else {
                let index = lower_expr(slice, ctx)?;
                Ok(Expression::Index {
                    target: Box::new(target),
                    index: Box::new(index),
                    meta,
                })
            }
        }
        py_ast::Expr::Starred { .. } => anyhow::bail!("starred expressions not yet supported"),
        py_ast::Expr::Name(py_ast::ExprName { id, .. }) => Ok(Expression::Var {
            name: id.to_string(),
            meta,
        }),
        py_ast::Expr::List(py_ast::ExprList { elts, .. }) => {
            let elements: Vec<Expression> = elts
                .iter()
                .map(|e| lower_expr(e, ctx))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Expression::ArrayLiteral { elements, meta })
        }
        py_ast::Expr::Tuple(py_ast::ExprTuple { elts, .. }) => {
            refuse_tuple_if_strict()?;
            let elements: Vec<Expression> = elts
                .iter()
                .map(|e| lower_expr(e, ctx))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Expression::ArrayLiteral { elements, meta })
        }
        py_ast::Expr::Slice(py_ast::ExprSlice {
            lower, upper, step, ..
        }) => {
            let start = match lower {
                Some(e) => lower_expr(e, ctx)?,
                None => Expression::NullLiteral { meta: meta.clone() },
            };
            let end = match upper {
                Some(e) => lower_expr(e, ctx)?,
                None => Expression::NullLiteral { meta: meta.clone() },
            };
            let step = match step {
                Some(e) => lower_expr(e, ctx)?,
                None => Expression::NullLiteral { meta: meta.clone() },
            };
            Ok(Expression::Call {
                function: "__crush_slice__".to_string(),
                args: vec![start, end, step],
                meta,
            })
        }
        py_ast::Expr::JoinedStr(py_ast::ExprJoinedStr { values, .. }) => {
            let mut parts: Vec<String> = Vec::new();
            for val in values {
                match val {
                    py_ast::Expr::Constant(py_ast::ExprConstant { value, .. }) => {
                        parts.push(match value {
                            py_ast::Constant::Str(s) => s.clone(),
                            _ => format!("{:?}", value),
                        });
                    }
                    py_ast::Expr::FormattedValue(..) => {
                        anyhow::bail!("f-string interpolation not yet supported")
                    }
                    _ => anyhow::bail!("unexpected f-string part"),
                }
            }
            Ok(Expression::StringLiteral {
                value: parts.concat(),
                meta,
            })
        }
        py_ast::Expr::FormattedValue(..) => {
            anyhow::bail!("formatted values not yet supported")
        }
    }
}

/// Modules whose functions are called as `module.fn(...)` (dotted builtins),
/// not as a method on a value.
pub(crate) const MODULES: &[&str] = &[
    "math", "random", "time", "os", "sys", "json", "re", "string", "py", "io",
];

/// A method call on a value → the crush builtin that implements it.
fn lower_method(
    receiver: Expression,
    method: &str,
    mut args: Vec<Expression>,
    meta: HashMap<String, serde_json::Value>,
) -> anyhow::Result<Expression> {
    let call = |function: &str, args: Vec<Expression>, meta| Expression::Call {
        function: function.to_string(),
        args,
        meta,
    };
    Ok(match (method, args.len()) {
        ("upper", 0) => call("str.to_upper", vec![receiver], meta),
        ("lower", 0) => call("str.to_lower", vec![receiver], meta),
        ("strip", 0) => call("str.trim", vec![receiver], meta),
        ("startswith", 1) => call("str.starts_with", vec![receiver, args.remove(0)], meta),
        ("endswith", 1) => call("str.ends_with", vec![receiver, args.remove(0)], meta),
        ("split", 1) => call("str.split", vec![receiver, args.remove(0)], meta),
        ("replace", 2) => {
            let (a, b) = (args.remove(0), args.remove(0));
            call("str.replace", vec![receiver, a, b], meta)
        }
        // `sep.join(items)`: crush's str.join takes the list first.
        ("join", 1) => call("str.join", vec![args.remove(0), receiver], meta),
        ("append", 1) => call("array.push", vec![receiver, args.remove(0)], meta),
        ("pop", 0) => call("array.pop", vec![receiver], meta),
        ("split", 0) => {
            anyhow::bail!("`.split()` without a separator (whitespace runs) is not supported yet")
        }
        (other, n) => {
            anyhow::bail!("method `.{other}()` with {n} argument(s) is not supported yet")
        }
    })
}

fn lower_call(
    func: &py_ast::Expr,
    lowered_args: Vec<Expression>,
    keywords: &[py_ast::Keyword],
    meta: HashMap<String, serde_json::Value>,
    ctx: &LowerCtx<'_>,
) -> anyhow::Result<Expression> {
    // CRUSH-zorro-38: no keyword argument may be dropped — they used to be
    // ignored, so `print('a', end='')` printed a newline. Each one is
    // supported or a walk-time error naming the callee and the keyword.
    let callee = match func {
        py_ast::Expr::Name(py_ast::ExprName { id, .. }) => id.to_string(),
        py_ast::Expr::Attribute(py_ast::ExprAttribute { attr, .. }) => format!(".{attr}()"),
        _ => "the called value".to_string(),
    };
    let lowered_args = if callee == "print" {
        lowered_args
            .into_iter()
            .map(print_arg)
            .collect::<anyhow::Result<Vec<_>>>()?
    } else {
        lowered_args
    };
    let mut print_sep = None;
    let mut print_end = None;
    for keyword in keywords {
        let Some(name) = &keyword.arg else {
            anyhow::bail!("`**` keyword arguments (in a call to `{callee}`) are not supported yet");
        };
        match (callee.as_str(), name.as_str()) {
            ("print", "sep") => print_sep = Some(lower_expr(&keyword.value, ctx)?),
            ("print", "end") => print_end = Some(lower_expr(&keyword.value, ctx)?),
            // crush writes output unbuffered and in order: flushing changes nothing.
            ("print", "flush") => {}
            (callee, name) => {
                anyhow::bail!("keyword argument `{name}=` to `{callee}` is not supported yet")
            }
        }
    }
    if callee == "print" && (print_sep.is_some() || print_end.is_some()) {
        let default = || Expression::NullLiteral { meta: meta.clone() };
        let mut args = vec![
            print_sep.unwrap_or_else(default),
            print_end.unwrap_or_else(default),
        ];
        args.extend(lowered_args);
        return Ok(Expression::CapabilityCall {
            name: "py.print_sep_end".to_string(),
            args,
            meta,
        });
    }
    let func_name = match func {
        py_ast::Expr::Name(py_ast::ExprName { id, .. }) => id.to_string(),
        py_ast::Expr::Attribute(py_ast::ExprAttribute { value, attr, .. }) => {
            match value.as_ref() {
                py_ast::Expr::Name(py_ast::ExprName { id, .. })
                    if MODULES.contains(&id.as_str()) =>
                {
                    format!("{}.{}", id, attr)
                }
                // A method on a value (`s.upper()`, `"a,b".split(",")`,
                // `items.append(x)`): used to be rejected unless the receiver
                // was a plain name, and then emitted a call to a function
                // literally named "s.upper".
                receiver => {
                    return lower_method(
                        lower_expr(receiver, ctx)?,
                        attr.as_str(),
                        lowered_args,
                        meta,
                    );
                }
            }
        }
        _ => return Err(anyhow::anyhow!("complex function calls not yet supported")),
    };

    match func_name.as_str() {
        // Crush's math.floor / math.ceil return a float; Python's return an
        // int, so `print(math.floor(2.5))` printed `2.0` (CRUSH-272). Loud
        // until they lower to an exact int.
        "math.floor" | "math.ceil" => anyhow::bail!(
            "`{func_name}()` is not supported yet: it would return a float, where Python returns an int"
        ),
        "print" => Ok(Expression::CapabilityCall {
            name: "py.print".to_string(),
            args: lowered_args,
            meta,
        }),
        "len" => Ok(Expression::Call {
            function: "len".to_string(),
            args: lowered_args,
            meta,
        }),
        "int" | "float" | "str" | "bool" | "list" | "dict" => Ok(Expression::Call {
            function: func_name,
            args: lowered_args,
            meta,
        }),
        "range" => Ok(Expression::Call {
            function: "make_range".to_string(),
            args: lowered_args,
            meta,
        }),
        _ => Ok(Expression::Call {
            function: func_name,
            args: lowered_args,
            meta,
        }),
    }
}

/// `pub(crate)`: also used by `lower_stmt.rs`'s `match`-statement pattern
/// lowering to turn a Python `MatchValue` literal into a CAST `Pattern::Literal`.
pub(crate) fn lower_constant(
    value: &py_ast::Constant,
    meta: HashMap<String, serde_json::Value>,
) -> anyhow::Result<Expression> {
    match value {
        py_ast::Constant::None => Ok(Expression::NullLiteral { meta }),
        py_ast::Constant::Bool(b) => Ok(Expression::BoolLiteral { value: *b, meta }),
        py_ast::Constant::Int(i) => {
            let val: i64 = match i.try_into() {
                Ok(v) => v,
                Err(_) => anyhow::bail!("integer overflow: {}", i),
            };
            Ok(Expression::IntLiteral { value: val, meta })
        }
        py_ast::Constant::Float(f) => Ok(Expression::FloatLiteral { value: *f, meta }),
        py_ast::Constant::Str(s) => Ok(Expression::StringLiteral {
            value: s.clone(),
            meta,
        }),
        py_ast::Constant::Bytes(_) => anyhow::bail!("bytes literals not yet supported"),
        py_ast::Constant::Complex { .. } => anyhow::bail!("complex numbers not yet supported"),
        py_ast::Constant::Ellipsis => anyhow::bail!("ellipsis literal not yet supported"),
        py_ast::Constant::Tuple(t) => {
            refuse_tuple_if_strict()?;
            let elements: Vec<Expression> = t
                .iter()
                .map(|e| match e {
                    py_ast::Constant::None => Ok(Expression::NullLiteral { meta: meta.clone() }),
                    py_ast::Constant::Bool(b) => Ok(Expression::BoolLiteral {
                        value: *b,
                        meta: meta.clone(),
                    }),
                    py_ast::Constant::Int(i) => {
                        let val: i64 = i.try_into().map_err(|_| anyhow::anyhow!("int overflow"))?;
                        Ok(Expression::IntLiteral {
                            value: val,
                            meta: meta.clone(),
                        })
                    }
                    py_ast::Constant::Float(f) => Ok(Expression::FloatLiteral {
                        value: *f,
                        meta: meta.clone(),
                    }),
                    py_ast::Constant::Str(s) => Ok(Expression::StringLiteral {
                        value: s.clone(),
                        meta: meta.clone(),
                    }),
                    _ => anyhow::bail!("nested constant tuples not yet supported"),
                })
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Expression::ArrayLiteral { elements, meta })
        }
    }
}

fn constant_to_string(expr: &py_ast::Expr) -> anyhow::Result<String> {
    match expr {
        py_ast::Expr::Constant(py_ast::ExprConstant { value, .. }) => match value {
            py_ast::Constant::Str(s) => Ok(s.clone()),
            py_ast::Constant::Int(i) => Ok(format!("{}", i)),
            py_ast::Constant::Bool(b) => Ok(if *b {
                "true".to_string()
            } else {
                "false".to_string()
            }),
            py_ast::Constant::None => Ok("null".to_string()),
            py_ast::Constant::Float(f) => Ok(format!("{}", f)),
            py_ast::Constant::Ellipsis => anyhow::bail!("ellipsis as dict key"),
            _ => anyhow::bail!("unsupported constant as dict key"),
        },
        _ => anyhow::bail!("dict keys must be constant expressions"),
    }
}

fn name_from_expr(expr: &py_ast::Expr) -> anyhow::Result<String> {
    match expr {
        py_ast::Expr::Name(py_ast::ExprName { id, .. }) => Ok(id.to_string()),
        _ => anyhow::bail!("expected identifier, got {:?}", expr),
    }
}

// ── Comprehensions ──────────────────────────────────────────────────────────
//
// `crush-cast` has no comprehension-specific node (and doesn't need one —
// see docs/design/python-lowering-coverage.md §3b: real Python compiles
// these to an ordinary `for` loop + append, no comprehension-specific
// bytecode exists anywhere). So a list/set comprehension desugars, right
// here in the lowerer, to:
//
//     let __comp_N = []
//     for <target> in <iter> {
//         if <ifs[0]> { if <ifs[1]> { ... __comp_N.append(<elt>) ... } }
//     }
//
// (nested `for`s for multiple `generators`, nested `if`s for multiple `ifs`
// on one generator) and the comprehension *expression* evaluates to
// `Var(__comp_N)`. `.append()` already works end-to-end — it's the exact
// path `arr.append(x)` compiles through (crush-frontend/compiler.rs's
// `Expression::Call` "obj.method(args)" split), proven by the existing
// `test_list_ops` in sdk.rs.

/// Lower `[elt for target in iter if cond ...]` / `{elt for ...}` (set — no
/// native Set type in this VM, so it desugars identically to a list; callers
/// lose Python's dedup-on-insert semantics, which is a known, accepted
/// narrowing rather than a silent one).
fn lower_list_or_set_comprehension(
    elt: &py_ast::Expr,
    generators: &[py_ast::Comprehension],
    ctx: &LowerCtx<'_>,
    meta: HashMap<String, serde_json::Value>,
) -> anyhow::Result<(Vec<Statement>, Expression)> {
    if generators.is_empty() {
        anyhow::bail!("comprehension with no `for` clause");
    }
    let tmp = fresh_comp_temp();
    let init = Statement::VarDecl {
        name: tmp.clone(),
        value: Expression::ArrayLiteral {
            elements: vec![],
            meta: meta.clone(),
        },
        type_hint: CastType::Any,
        meta: meta.clone(),
    };
    let elt_lowered = lower_expr(elt, ctx)?;
    let push_stmt = Statement::ExprStmt {
        expr: Expression::Call {
            function: format!("{tmp}.append"),
            args: vec![elt_lowered],
            meta: meta.clone(),
        },
        meta: meta.clone(),
    };
    let loop_stmt = build_comprehension_loop(generators, 0, vec![push_stmt], ctx, &meta)?;
    let loop_stmt = comprehension_scope(loop_stmt, generators)?;
    Ok((vec![init, loop_stmt], Expression::Var { name: tmp, meta }))
}

/// Python 3 gives a comprehension its own scope: its loop variables don't
/// overwrite a same-named variable of the enclosing function
/// (`n = 10; [n for n in range(3)]` leaves `n` at 10). The loop is lowered
/// inline, so rename every target to a fresh name throughout it — a
/// consistent rename to an unused name keeps the meaning (closures in the
/// comprehension still share the renamed variable: late binding holds). The
/// first `for`'s iterable is evaluated in the enclosing scope, so it keeps
/// the outer names.
fn comprehension_scope(
    loop_stmt: Statement,
    generators: &[py_ast::Comprehension],
) -> anyhow::Result<Statement> {
    use serde_json::Value as J;
    fn rename(v: &mut J, from: &str, to: &str) {
        match v {
            J::Array(items) => items.iter_mut().for_each(|i| rename(i, from, to)),
            J::Object(o) => {
                for key in ["name", "variable", "target"] {
                    if o.get(key).and_then(J::as_str) == Some(from) {
                        o.insert(key.to_string(), J::from(to));
                    }
                }
                if let Some(f) = o.get("function").and_then(J::as_str) {
                    let renamed = if f == from {
                        Some(to.to_string())
                    } else {
                        f.strip_prefix(from)
                            .filter(|rest| rest.starts_with('.'))
                            .map(|rest| format!("{to}{rest}"))
                    };
                    if let Some(r) = renamed {
                        o.insert("function".to_string(), J::from(r));
                    }
                }
                if let Some(J::Array(params)) = o.get_mut("params") {
                    for p in params.iter_mut() {
                        if p.get(0).and_then(J::as_str) == Some(from) {
                            p[0] = J::from(to);
                        }
                    }
                }
                o.values_mut().for_each(|c| rename(c, from, to));
            }
            _ => {}
        }
    }
    let mut json = serde_json::to_value(&loop_stmt)?;
    let first_iterable = json.get("iterable").cloned();
    for generator in generators {
        if let py_ast::Expr::Name(py_ast::ExprName { id, .. }) = &generator.target {
            let fresh = format!("{}_{}", fresh_comp_temp(), id);
            rename(&mut json, id.as_str(), &fresh);
        }
    }
    if let (Some(original), Some(obj)) = (first_iterable, json.as_object_mut()) {
        obj.insert("iterable".to_string(), original);
    }
    Ok(serde_json::from_value(json)?)
}

/// Recursively build the (possibly nested, for multiple `for` clauses)
/// `for`/`if` chain that ends in `innermost` (the append statement).
fn build_comprehension_loop(
    generators: &[py_ast::Comprehension],
    idx: usize,
    innermost: Vec<Statement>,
    ctx: &LowerCtx<'_>,
    meta: &HashMap<String, serde_json::Value>,
) -> anyhow::Result<Statement> {
    // `gen` is a reserved keyword as of the 2024 edition (reserved for a
    // future generator-block feature) — this crate is `edition = "2024"`,
    // so the obvious variable name doesn't compile. Named `generator` instead.
    let generator = &generators[idx];
    if generator.is_async {
        anyhow::bail!(
            "async comprehensions (`async for` inside a comprehension) not yet supported"
        );
    }
    let var = match &generator.target {
        py_ast::Expr::Name(py_ast::ExprName { id, .. }) => id.to_string(),
        _ => anyhow::bail!(
            "comprehension target must be a simple name — tuple-unpacking targets \
             (`for k, v in items`) not yet supported"
        ),
    };
    let iterable = lower_expr(&generator.iter, ctx)?;
    let mut body = if idx + 1 < generators.len() {
        vec![build_comprehension_loop(
            generators,
            idx + 1,
            innermost,
            ctx,
            meta,
        )?]
    } else {
        innermost
    };
    for cond in generator.ifs.iter().rev() {
        let c = lower_expr(cond, ctx)?;
        body = vec![Statement::If {
            condition: c,
            then_body: body,
            else_body: None,
            meta: meta.clone(),
        }];
    }
    Ok(Statement::For {
        variable: var,
        iterable: Box::new(iterable),
        body,
        meta: meta.clone(),
    })
}

/// Lower an expression that might itself be a comprehension, or contain one
/// as a call argument. Comprehensions need to run a loop *before* they
/// produce a value — something a plain `lower_expr(...) -> Expression` has
/// no way to express, since CAST has no block-expression/IIFE construct
/// (unlike `NamedExpr`'s `__crush_assign__` trick, a single value swap can't
/// cover "run N statements, then use a value").
///
/// This is the "smuggle statements into expression position" mechanism:
/// it returns the statements that must run *before* the expression they're
/// paired with, and callers (`lower_stmt.rs`'s Assign/Expr/Return arms) are
/// responsible for splicing them back into the statement stream, ahead of the
/// statement that uses the value (`lower_stmt.rs`'s `wrap_hoisted` and
/// `lower_block`), in the same scope as that statement.
///
/// Recurses through `Call` arguments so comprehensions nested arbitrarily
/// deep inside call arguments still hoist (`foo(bar([x for x in y]))`).
/// Everything else falls back to plain `lower_expr`, so a comprehension
/// nested inside a binary op, an `if` condition, or another comprehension's
/// own `elt`/`iter` still bails loud there — deliberately: see the
/// `ListComp`/`SetComp` bail message in `lower_expr` above.
pub(crate) fn lower_expr_hoist(
    expr: &py_ast::Expr,
    ctx: &LowerCtx<'_>,
) -> anyhow::Result<(Vec<Statement>, Expression)> {
    let offset = u32::from(expr.start()) as usize;
    let meta = ctx.meta_at(offset);
    match expr {
        py_ast::Expr::ListComp(py_ast::ExprListComp {
            elt, generators, ..
        }) => lower_list_or_set_comprehension(elt, generators, ctx, meta),
        py_ast::Expr::SetComp(py_ast::ExprSetComp {
            elt, generators, ..
        }) => lower_list_or_set_comprehension(elt, generators, ctx, meta),
        py_ast::Expr::Call(py_ast::ExprCall {
            func,
            args,
            keywords,
            ..
        }) => {
            let mut hoisted = Vec::new();
            // Calling a value that isn't a name or a method (`make_adder(3)(4)`,
            // `fs[0]()`): evaluate the callee first — Python's order — into a
            // temporary and call that (a call through a variable is
            // `call_value`, CRUSH-251). Only where statements can be hoisted;
            // elsewhere it stays an error (CRUSH-zorro-24).
            let temp_callee;
            let func = if matches!(
                func.as_ref(),
                py_ast::Expr::Name(_) | py_ast::Expr::Attribute(_)
            ) {
                func.as_ref()
            } else {
                let (h, callee) = lower_expr_hoist(func, ctx)?;
                hoisted.extend(h);
                let temp = fresh_comp_temp();
                hoisted.push(Statement::VarDecl {
                    name: temp.clone(),
                    value: callee,
                    type_hint: CastType::Any,
                    meta: meta.clone(),
                });
                temp_callee = py_ast::Expr::Name(py_ast::ExprName {
                    range: func.range(),
                    id: temp.as_str().into(),
                    ctx: py_ast::ExprContext::Load,
                });
                &temp_callee
            };
            let mut lowered_args = Vec::new();
            for a in args {
                let (h, e) = lower_expr_hoist(a, ctx)?;
                hoisted.extend(h);
                lowered_args.push(e);
            }
            let call_expr = lower_call(func, lowered_args, keywords, meta, ctx)?;
            Ok((hoisted, call_expr))
        }
        _ => Ok((Vec::new(), lower_expr(expr, ctx)?)),
    }
}

/// `left op right`, shared by `x op y` and `x op= y` so the two can't drift.
/// Python `/`, `//` and `%` differ from Crush's truncating DIV/MOD, so they go
/// through shared VM helpers (CRUSH-200).
pub(crate) fn lower_binop(
    op: &py_ast::Operator,
    left: Expression,
    right: Expression,
    meta: HashMap<String, serde_json::Value>,
) -> Expression {
    let helper = match op {
        py_ast::Operator::Div => Some("math.truediv"),
        py_ast::Operator::FloorDiv => Some("math.floordiv"),
        py_ast::Operator::Mod => Some("math.floormod"),
        _ => None,
    };
    if let Some(name) = helper {
        return Expression::CapabilityCall {
            name: name.to_string(),
            args: vec![left, right],
            meta,
        };
    }
    let operator = match op {
        py_ast::Operator::Add => "+",
        py_ast::Operator::Sub => "-",
        py_ast::Operator::Mult => "*",
        py_ast::Operator::Pow => "**",
        py_ast::Operator::LShift => "<<",
        py_ast::Operator::RShift => ">>",
        py_ast::Operator::BitOr => "|",
        py_ast::Operator::BitXor => "^",
        py_ast::Operator::BitAnd => "&",
        py_ast::Operator::MatMult => "@",
        py_ast::Operator::Div | py_ast::Operator::FloorDiv | py_ast::Operator::Mod => {
            unreachable!("handled above")
        }
    };
    Expression::BinaryOp {
        operator: operator.to_string(),
        left: Box::new(left),
        right: Box::new(right),
        meta,
    }
}

#[cfg(test)]
mod comprehension_lowering_tests {
    use super::*;

    fn ctx() -> LowerCtx<'static> {
        LowerCtx::new("", "<test>", "python")
    }

    #[test]
    fn chained_compare_keeps_every_link() {
        let expr = crate::parser::parse_expression("0 <= x < 3").unwrap();
        let lowered = lower_expr(&expr, &ctx()).expect("chain should lower");
        match lowered {
            Expression::BinaryOp {
                operator,
                left,
                right,
                ..
            } => {
                assert_eq!(operator, "and");
                let op_of = |e: &Expression| match e {
                    Expression::BinaryOp { operator, .. } => operator.clone(),
                    other => panic!("expected a comparison, got {other:?}"),
                };
                assert_eq!(op_of(&left), "<=");
                assert_eq!(op_of(&right), "<");
            }
            other => panic!("expected `and` of both links, got {other:?}"),
        }
    }

    #[test]
    fn chained_compare_refuses_a_call_it_would_evaluate_twice() {
        let expr = crate::parser::parse_expression("0 < f() < 3").unwrap();
        let err = lower_expr(&expr, &ctx()).expect_err("middle call must be refused");
        assert!(err.to_string().contains("chained comparison"), "{err}");
    }

    #[test]
    fn chained_compare_allows_a_call_as_the_last_operand() {
        let expr = crate::parser::parse_expression("0 < x < f()").unwrap();
        lower_expr(&expr, &ctx()).expect("the last operand is evaluated once");
    }

    #[test]
    fn list_comp_desugars_to_init_plus_for_loop() {
        let src = "[i * i for i in range(5)]";
        let expr = crate::parser::parse_expression(src).unwrap();
        let c = ctx();
        let (hoisted, result) = lower_expr_hoist(&expr, &c).expect("comprehension should lower");

        assert_eq!(
            hoisted.len(),
            2,
            "expected [init, for-loop], got {hoisted:?}"
        );
        match &hoisted[0] {
            Statement::VarDecl {
                value: Expression::ArrayLiteral { elements, .. },
                ..
            } => {
                assert!(elements.is_empty());
            }
            other => panic!("expected VarDecl(empty array) init, got {other:?}"),
        }
        match &hoisted[1] {
            Statement::For { variable, body, .. } => {
                // Renamed to the comprehension's own scope (`__comp_N_i`).
                assert!(
                    variable.starts_with("__comp_") && variable.ends_with("_i"),
                    "{variable}"
                );
                assert_eq!(body.len(), 1);
                match &body[0] {
                    Statement::ExprStmt {
                        expr: Expression::Call { function, args, .. },
                        ..
                    } => {
                        assert!(function.ends_with(".append"));
                        assert_eq!(args.len(), 1);
                    }
                    other => panic!("expected append call, got {other:?}"),
                }
            }
            other => panic!("expected For loop, got {other:?}"),
        }
        match result {
            Expression::Var { name, .. } => assert!(name.starts_with("__comp_")),
            other => panic!("expected comprehension to evaluate to the temp var, got {other:?}"),
        }
    }

    #[test]
    fn list_comp_with_if_clause_wraps_append_in_if() {
        let src = "[i for i in range(10) if i % 2 == 0]";
        let expr = crate::parser::parse_expression(src).unwrap();
        let c = ctx();
        let (hoisted, _) = lower_expr_hoist(&expr, &c).expect("comprehension should lower");
        match &hoisted[1] {
            Statement::For { body, .. } => match &body[0] {
                Statement::If {
                    then_body,
                    else_body,
                    ..
                } => {
                    assert!(else_body.is_none());
                    assert_eq!(then_body.len(), 1);
                }
                other => panic!("expected `if` wrapping the append, got {other:?}"),
            },
            other => panic!("expected For loop, got {other:?}"),
        }
    }

    #[test]
    fn dict_comp_bails_loud_with_vm_gap_explanation() {
        let src = "{k: k for k in range(3)}";
        let expr = crate::parser::parse_expression(src).unwrap();
        let c = ctx();
        let err = lower_expr(&expr, &c).unwrap_err();
        assert!(
            err.to_string().contains("dynamic-key"),
            "expected the dict-comp bail to explain the SET_FIELD gap, got: {err}"
        );
    }

    #[test]
    fn generator_expression_bails_loud() {
        let src = "(i for i in range(3))";
        let expr = crate::parser::parse_expression(src).unwrap();
        let c = ctx();
        let err = lower_expr(&expr, &c).unwrap_err();
        assert!(err.to_string().contains("generator"));
    }
}
