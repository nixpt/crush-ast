//! Python AST statement → CAST statement lowering.

use crush_walker_core::LowerCtx;
use py_ast::Ranged;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};

use crush_cast::{CastType, Expression, ImportStatement, Statement};
use rustpython_ast as py_ast;

use crate::lower_expr::{lower_binop, lower_constant, lower_expr, lower_expr_hoist};

/// Monotonic counter for `try`/`except` synthetic exception-variable names
/// (`__exc_0`, `__exc_1`, ...). Independent of `lower_expr.rs`'s comprehension
/// counter — different prefix, so no collision risk in the flat per-function
/// variable namespace crush-vm uses.
static TRY_TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

/// Counter for `a[i] += v` temps (`__aug_obj_N`, `__aug_idx_N`).
static AUG_TEMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn fresh_exc_temp() -> String {
    let n = TRY_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("__exc_{n}")
}

/// Meta key marking the group `wrap_hoisted` builds, so `lower_block` can
/// tell it from an `if True:` the user wrote.
const HOISTED_META: &str = "py_hoisted";

/// Group statements that a comprehension's expression-position lowering
/// hoisted (see `lower_expr_hoist`) with the "real" statement they were
/// hoisted out of, so one Python statement still lowers to one `Statement`.
/// When nothing was hoisted, returns `actual` unchanged.
///
/// CAST has no block-statement node, so the group is carried as a marked
/// `Statement::If(true)`. It never reaches the CAST program: every statement
/// list is built by `lower_block`/`push_lowered`, which splice it back. That
/// matters because the semantic checker `crush-run` uses scopes an `if` body,
/// so a target assigned inside one would be undefined after it (#713).
fn wrap_hoisted(
    hoisted: Vec<Statement>,
    actual: Statement,
    meta: &HashMap<String, serde_json::Value>,
) -> Statement {
    if hoisted.is_empty() {
        return actual;
    }
    let mut then_body = hoisted;
    then_body.push(actual);
    let mut group_meta = meta.clone();
    group_meta.insert(HOISTED_META.to_string(), serde_json::json!(true));
    Statement::If {
        condition: Expression::BoolLiteral {
            value: true,
            meta: meta.clone(),
        },
        then_body,
        else_body: None,
        meta: group_meta,
    }
}

/// Append one lowered statement to a statement list, splicing a
/// `wrap_hoisted` group into the list itself.
pub(crate) fn push_lowered(out: &mut Vec<Statement>, stmt: Statement) {
    match stmt {
        Statement::If {
            then_body, meta, ..
        } if meta.contains_key(HOISTED_META) => out.extend(then_body),
        other => out.push(other),
    }
}

/// Lower a Python statement list to a CAST statement list.
pub(crate) fn lower_block(
    body: &[py_ast::Stmt],
    ctx: &LowerCtx<'_>,
) -> anyhow::Result<Vec<Statement>> {
    let mut out = Vec::with_capacity(body.len());
    for stmt in body {
        push_lowered(&mut out, lower_stmt(stmt, ctx)?);
    }
    Ok(out)
}

thread_local! {
    /// How many `def`s enclose the statement being lowered (CRUSH-251): a
    /// nested `def` is a closure over its enclosing function, not a
    /// program-wide function (which two `def helper()`s in different
    /// functions would overwrite).
    static DEF_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The names a function body declares `nonlocal`, not counting nested
/// functions or classes (their own scopes).
fn nonlocal_names(stmts: &[py_ast::Stmt], out: &mut Vec<String>) {
    for stmt in stmts {
        match stmt {
            py_ast::Stmt::Nonlocal(n) => out.extend(n.names.iter().map(|i| i.to_string())),
            py_ast::Stmt::If(s) => {
                nonlocal_names(&s.body, out);
                nonlocal_names(&s.orelse, out);
            }
            py_ast::Stmt::While(s) => {
                nonlocal_names(&s.body, out);
                nonlocal_names(&s.orelse, out);
            }
            py_ast::Stmt::For(s) => {
                nonlocal_names(&s.body, out);
                nonlocal_names(&s.orelse, out);
            }
            py_ast::Stmt::With(s) => nonlocal_names(&s.body, out),
            py_ast::Stmt::Try(s) => {
                nonlocal_names(&s.body, out);
                for py_ast::ExceptHandler::ExceptHandler(h) in &s.handlers {
                    nonlocal_names(&h.body, out);
                }
                nonlocal_names(&s.orelse, out);
                nonlocal_names(&s.finalbody, out);
            }
            _ => {}
        }
    }
}

/// Meta for a lambda lowered from Python (CRUSH-251 step 4): the compiler
/// applies Python scoping to it — an assignment makes a name local unless it
/// is declared `nonlocal`.
pub(crate) fn python_lambda_meta(
    meta: &HashMap<String, serde_json::Value>,
    nonlocals: Vec<String>,
) -> HashMap<String, serde_json::Value> {
    let mut meta = meta.clone();
    meta.insert("scope".to_string(), serde_json::json!("python"));
    meta.insert("nonlocal".to_string(), serde_json::json!(nonlocals));
    meta
}

// ── Function scope (#719) ───────────────────────────────────────────────────
//
// Python scopes a name to the function (or module), not to the block that
// assigns it. The semantic checker `crush-run` uses scopes `if` / `for` /
// `while` / `try` bodies, so a name first assigned in one is declared in the
// enclosing scope just before that statement.

/// The names `stmt` assigns inside its blocks (and a `for`'s own target), in
/// source order. A nested `def` or `class` is its own scope. An `except ...
/// as e` name is unbound after its handler, and `y += 1` alone binds nothing
/// Python could read, so neither counts.
fn block_bound_names(stmt: &py_ast::Stmt, out: &mut Vec<String>) {
    let blocks = |bodies: &[&[py_ast::Stmt]], out: &mut Vec<String>| {
        for inner in bodies.iter().copied().flatten() {
            if let py_ast::Stmt::Assign(a) = inner {
                out.extend(a.targets.iter().filter_map(target_name));
            }
            block_bound_names(inner, out);
        }
    };
    match stmt {
        py_ast::Stmt::If(s) => blocks(&[&s.body, &s.orelse], out),
        py_ast::Stmt::While(s) => blocks(&[&s.body, &s.orelse], out),
        py_ast::Stmt::For(s) => {
            out.extend(target_name(&s.target));
            blocks(&[&s.body, &s.orelse], out);
        }
        py_ast::Stmt::Try(s) => {
            blocks(&[&s.body], out);
            for py_ast::ExceptHandler::ExceptHandler(h) in &s.handlers {
                blocks(&[&h.body], out);
            }
            blocks(&[&s.orelse, &s.finalbody], out);
        }
        _ => {}
    }
}

fn target_name(target: &py_ast::Expr) -> Option<String> {
    match target {
        py_ast::Expr::Name(n) => Some(n.id.to_string()),
        _ => None,
    }
}

/// The declaration of a hoisted name. Its `decl_only` meta makes it a name for
/// the checker only: the compiler stores nothing, so reading it before an
/// assignment has run still fails, as in Python. `[null][0]` is what a consumer
/// that ignores the key would store.
fn hoisted_decl(name: String, mut meta: HashMap<String, serde_json::Value>) -> Statement {
    meta.insert("decl_only".to_string(), serde_json::json!(true));
    let null = Expression::NullLiteral { meta: meta.clone() };
    Statement::VarDecl {
        name,
        value: Expression::Index {
            target: Box::new(Expression::ArrayLiteral {
                elements: vec![null],
                meta: meta.clone(),
            }),
            index: Box::new(Expression::IntLiteral {
                value: 0,
                meta: meta.clone(),
            }),
            meta: meta.clone(),
        },
        type_hint: CastType::Any,
        meta,
    }
}

/// Lower one statement of a function or module body itself (not of a block in
/// it) onto `out`, first declaring the names its blocks bind that `bound` (the
/// scope's parameters, `nonlocal`s and names bound so far) doesn't have.
pub(crate) fn push_scope_stmt(
    out: &mut Vec<Statement>,
    bound: &mut HashSet<String>,
    stmt: &py_ast::Stmt,
    ctx: &LowerCtx<'_>,
) -> anyhow::Result<()> {
    let lowered = lower_stmt(stmt, ctx)?;
    let mut names = Vec::new();
    block_bound_names(stmt, &mut names);
    for name in names {
        if bound.insert(name.clone()) {
            let meta = ctx.meta_at(u32::from(stmt.start()) as usize);
            out.push(hoisted_decl(name, meta));
        }
    }
    match stmt {
        py_ast::Stmt::Assign(a) => bound.extend(a.targets.iter().filter_map(target_name)),
        py_ast::Stmt::FunctionDef(f) => {
            bound.insert(f.name.to_string());
        }
        _ => {}
    }
    push_lowered(out, lowered);
    Ok(())
}

/// Lower the body of a `def`: one `def` level deeper, so a `def` in it is a
/// closure over the body's locals (CRUSH-251), not a program-wide function.
/// Also how an inline-lowered `@python` block's body is lowered (CRUSH-272).
/// `params` are the names already bound on entry.
pub fn lower_def_body(
    body: &[py_ast::Stmt],
    params: &[String],
    ctx: &LowerCtx<'_>,
) -> anyhow::Result<Vec<Statement>> {
    let mut bound: HashSet<String> = params.iter().cloned().collect();
    let mut nonlocals = Vec::new();
    nonlocal_names(body, &mut nonlocals);
    bound.extend(nonlocals);
    let depth = DEF_DEPTH.with(|d| d.get());
    DEF_DEPTH.with(|d| d.set(depth + 1));
    let mut out = Vec::with_capacity(body.len());
    let lowered = body
        .iter()
        .try_for_each(|stmt| push_scope_stmt(&mut out, &mut bound, stmt, ctx));
    DEF_DEPTH.with(|d| d.set(depth));
    lowered.map(|()| out)
}

/// Lower a Python AST statement to a CAST statement.
pub fn lower_stmt(stmt: &py_ast::Stmt, ctx: &LowerCtx<'_>) -> anyhow::Result<Statement> {
    let offset = u32::from(stmt.start()) as usize;
    let meta = ctx.meta_at(offset);
    match stmt {
        py_ast::Stmt::FunctionDef(py_ast::StmtFunctionDef {
            name,
            args,
            body,
            decorator_list,
            ..
        }) => {
            if !decorator_list.is_empty() {
                anyhow::bail!(
                    "decorators are not yet supported — refuse to silently ignore @{}",
                    match &decorator_list[0] {
                        py_ast::Expr::Name(n) => n.id.to_string(),
                        py_ast::Expr::Call(c) => match c.func.as_ref() {
                            py_ast::Expr::Name(n) => n.id.to_string(),
                            _ => "decorator".to_string(),
                        },
                        _ => "decorator".to_string(),
                    }
                );
            }
            validate_def_args(args)?;
            let params: Vec<(String, CastType)> = args
                .args
                .iter()
                .map(|a| (a.def.arg.to_string(), CastType::Any))
                .collect();
            let depth = DEF_DEPTH.with(|d| d.get());
            let names: Vec<String> = params.iter().map(|(n, _)| n.clone()).collect();
            let lowered_body = lower_def_body(body, &names, ctx)?;
            if depth == 0 {
                return Ok(Statement::FunctionDef {
                    name: name.to_string(),
                    params,
                    body: lowered_body,
                    meta,
                });
            }
            // A nested `def` binds a closure to its name in the enclosing
            // function (CRUSH-251 step 4).
            let mut nonlocals = Vec::new();
            nonlocal_names(body, &mut nonlocals);
            Ok(Statement::VarDecl {
                name: name.to_string(),
                value: Expression::Lambda {
                    params,
                    body: lowered_body,
                    meta: python_lambda_meta(&meta, nonlocals),
                },
                type_hint: CastType::Any,
                meta,
            })
        }
        py_ast::Stmt::Return(py_ast::StmtReturn { value, .. }) => match value {
            Some(v) => {
                let (hoisted, value) = lower_expr_hoist(v, ctx)?;
                let actual = Statement::Return {
                    value: Some(value),
                    meta: meta.clone(),
                };
                Ok(wrap_hoisted(hoisted, actual, &meta))
            }
            None => Ok(Statement::Return { value: None, meta }),
        },
        py_ast::Stmt::Assign(py_ast::StmtAssign { targets, value, .. }) => {
            let (hoisted, value) = lower_expr_hoist(value, ctx)?;
            if targets.len() != 1 {
                anyhow::bail!("multi-target assignment not yet supported");
            }
            let target = &targets[0];
            let actual = match target {
                py_ast::Expr::Name(py_ast::ExprName { id, .. }) => Statement::VarDecl {
                    name: id.to_string(),
                    value,
                    type_hint: CastType::Any,
                    meta: meta.clone(),
                },
                py_ast::Expr::Attribute(py_ast::ExprAttribute {
                    value: obj, attr, ..
                }) => {
                    let target = lower_expr(obj, ctx)?;
                    Statement::SetField {
                        target,
                        field: attr.to_string(),
                        value,
                        meta: meta.clone(),
                    }
                }
                py_ast::Expr::Subscript(py_ast::ExprSubscript {
                    value: obj, slice, ..
                }) => {
                    if matches!(slice.as_ref(), py_ast::Expr::Slice(_)) {
                        anyhow::bail!("slice assignment is not yet supported");
                    }
                    let target = lower_expr(obj, ctx)?;
                    let index = lower_expr(slice, ctx)?;
                    Statement::ExprStmt {
                        expr: Expression::Call {
                            function: "__crush_setindex__".to_string(),
                            args: vec![target, index, value],
                            meta: meta.clone(),
                        },
                        meta: meta.clone(),
                    }
                }
                _ => anyhow::bail!("unsupported assignment target: {:?}", target),
            };
            Ok(wrap_hoisted(hoisted, actual, &meta))
        }
        py_ast::Stmt::AugAssign(py_ast::StmtAugAssign {
            target, op, value, ..
        }) => {
            let target_name: String = match target.as_ref() {
                py_ast::Expr::Name(py_ast::ExprName { id, .. }) => id.to_string(),
                // `a[i] += v` (#425): evaluate `a` and `i` once into temps,
                // then read, combine and write back through them. Python's
                // order is the same: target parts, the read, then `v`.
                py_ast::Expr::Subscript(py_ast::ExprSubscript {
                    value: obj, slice, ..
                }) => {
                    if matches!(slice.as_ref(), py_ast::Expr::Slice(_)) {
                        anyhow::bail!("augmented assignment to a slice is not supported");
                    }
                    let n = AUG_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
                    let (obj_t, idx_t) = (format!("__aug_obj_{n}"), format!("__aug_idx_{n}"));
                    let var = |name: &str| Expression::Var {
                        name: name.to_string(),
                        meta: meta.clone(),
                    };
                    let decl = |name: &str, value: Expression| Statement::VarDecl {
                        name: name.to_string(),
                        value,
                        type_hint: CastType::Any,
                        meta: meta.clone(),
                    };
                    let current = Expression::Index {
                        target: Box::new(var(&obj_t)),
                        index: Box::new(var(&idx_t)),
                        meta: meta.clone(),
                    };
                    let hoisted = vec![
                        decl(&obj_t, lower_expr(obj, ctx)?),
                        decl(&idx_t, lower_expr(slice, ctx)?),
                    ];
                    let rhs = lower_binop(op, current, lower_expr(value, ctx)?, meta.clone());
                    let actual = Statement::ExprStmt {
                        expr: Expression::Call {
                            function: "__crush_setindex__".to_string(),
                            args: vec![var(&obj_t), var(&idx_t), rhs],
                            meta: meta.clone(),
                        },
                        meta: meta.clone(),
                    };
                    return Ok(wrap_hoisted(hoisted, actual, &meta));
                }
                _ => anyhow::bail!("augmented assignment target must be a name or a subscript"),
            };
            let val = lower_expr(value, ctx)?;
            let left = Expression::Var {
                name: target_name.to_string(),
                meta: meta.clone(),
            };
            let rhs = lower_binop(op, left, val, meta.clone());
            Ok(Statement::VarDecl {
                name: target_name.to_string(),
                value: rhs,
                type_hint: CastType::Any,
                meta,
            })
        }
        py_ast::Stmt::Expr(py_ast::StmtExpr { value, .. }) => {
            let (hoisted, expr) = lower_expr_hoist(value, ctx)?;
            let actual = Statement::ExprStmt {
                expr,
                meta: meta.clone(),
            };
            Ok(wrap_hoisted(hoisted, actual, &meta))
        }
        py_ast::Stmt::If(py_ast::StmtIf {
            test, body, orelse, ..
        }) => {
            let condition = lower_expr(test, ctx)?;
            let then_body: Vec<Statement> = lower_block(body, ctx)?;
            let else_body: Option<Vec<Statement>> = if orelse.is_empty() {
                None
            } else {
                Some(lower_block(orelse, ctx)?)
            };
            Ok(Statement::If {
                condition,
                then_body,
                else_body,
                meta,
            })
        }
        py_ast::Stmt::While(py_ast::StmtWhile {
            test, body, orelse, ..
        }) => {
            if !orelse.is_empty() {
                anyhow::bail!("while ... else is not yet supported");
            }
            let condition = lower_expr(test, ctx)?;
            let body: Vec<Statement> = lower_block(body, ctx)?;
            Ok(Statement::While {
                condition: Box::new(condition),
                body,
                meta,
            })
        }
        py_ast::Stmt::For(py_ast::StmtFor {
            target,
            iter,
            body,
            orelse,
            ..
        }) => {
            if !orelse.is_empty() {
                anyhow::bail!("for ... else is not yet supported");
            }
            let variable: String = match target.as_ref() {
                py_ast::Expr::Name(py_ast::ExprName { id, .. }) => id.to_string(),
                _ => anyhow::bail!("for loop target must be a name"),
            };
            let iterable = lower_expr(iter, ctx)?;
            let body: Vec<Statement> = lower_block(body, ctx)?;
            Ok(Statement::For {
                variable,
                iterable: Box::new(iterable),
                body,
                meta,
            })
        }
        py_ast::Stmt::Break { .. } => Ok(Statement::Break { meta }),
        py_ast::Stmt::Continue { .. } => Ok(Statement::Continue { meta }),
        py_ast::Stmt::Raise(py_ast::StmtRaise { exc, cause, .. }) => {
            if cause.is_some() {
                anyhow::bail!("`raise ... from ...` (exception chaining) not yet supported");
            }
            match exc {
                None => anyhow::bail!(
                    "bare `raise` (re-raising the currently-handled exception) not yet \
                     supported — needs current-exception tracking through nested try blocks"
                ),
                Some(exc_expr) => {
                    let value = lower_raise_value(exc_expr, ctx)?;
                    Ok(Statement::Throw { value, meta })
                }
            }
        }
        py_ast::Stmt::Try(py_ast::StmtTry {
            body,
            handlers,
            orelse,
            finalbody,
            ..
        }) => lower_try(body, handlers, orelse, finalbody, ctx, meta),
        py_ast::Stmt::Import(py_ast::StmtImport { names, .. }) => {
            if names.is_empty() {
                anyhow::bail!("empty import");
            }
            if names.len() > 1 {
                anyhow::bail!(
                    "multi-module `import a, b` is not yet supported — use separate `import` statements"
                );
            }
            let name = &names[0];
            Ok(Statement::Import {
                import: ImportStatement::CrushModule {
                    module_path: name.name.to_string(),
                    alias: name.asname.as_ref().map(|s| s.to_string()),
                    selective: vec![],
                },
                meta,
            })
        }
        py_ast::Stmt::ImportFrom(py_ast::StmtImportFrom {
            module,
            names,
            level,
            ..
        }) => {
            if level.is_some_and(|l| l.to_u32() > 0) {
                anyhow::bail!("relative `from .module import ...` is not yet supported");
            }
            if names.iter().any(|n| n.asname.is_some()) {
                anyhow::bail!("aliased `from module import x as y` is not yet supported");
            }
            let module_path = module.as_ref().map(|s| s.to_string()).unwrap_or_default();
            let selective: Vec<String> = names.iter().map(|n| n.name.to_string()).collect();
            Ok(Statement::Import {
                import: ImportStatement::CrushModule {
                    module_path,
                    alias: None,
                    selective,
                },
                meta,
            })
        }
        py_ast::Stmt::Pass { .. } => Ok(Statement::ExprStmt {
            expr: Expression::NullLiteral { meta: meta.clone() },
            meta,
        }),
        py_ast::Stmt::Global { .. } => anyhow::bail!("global keyword not yet supported"),
        // The enclosing `def`'s lambda lists these names (`nonlocal_names`);
        // the statement itself does nothing at run time.
        py_ast::Stmt::Nonlocal { .. } => Ok(Statement::ExprStmt {
            expr: Expression::NullLiteral { meta: meta.clone() },
            meta,
        }),
        py_ast::Stmt::Delete { .. } => anyhow::bail!("del not yet supported"),
        py_ast::Stmt::Assert { .. } => anyhow::bail!("assert not yet supported"),
        py_ast::Stmt::ClassDef { .. } => anyhow::bail!("class definitions not yet supported"),
        py_ast::Stmt::With { .. } => anyhow::bail!("with statements not yet supported"),
        py_ast::Stmt::Match(py_ast::StmtMatch { subject, cases, .. }) => {
            lower_match(subject, cases, ctx, meta)
        }
        py_ast::Stmt::TypeAlias { .. } => anyhow::bail!("type aliases not yet supported"),
        py_ast::Stmt::AsyncFunctionDef(py_ast::StmtAsyncFunctionDef {
            name,
            args,
            body,
            decorator_list,
            ..
        }) => {
            if !decorator_list.is_empty() {
                anyhow::bail!("decorators are not yet supported on async def");
            }
            if DEF_DEPTH.with(|d| d.get()) > 0 {
                anyhow::bail!("nested `async def` is not yet supported");
            }
            validate_def_args(args)?;
            let params: Vec<(String, CastType)> = args
                .args
                .iter()
                .map(|a| (a.def.arg.to_string(), CastType::Any))
                .collect();
            let names: Vec<String> = params.iter().map(|(n, _)| n.clone()).collect();
            let lowered_body = lower_def_body(body, &names, ctx)?;
            Ok(Statement::FunctionDef {
                name: name.to_string(),
                params,
                body: lowered_body,
                meta,
            })
        }
        py_ast::Stmt::AsyncFor { .. } => anyhow::bail!("async for not yet supported"),
        py_ast::Stmt::AsyncWith { .. } => anyhow::bail!("async with not yet supported"),
        py_ast::Stmt::AnnAssign { .. } => anyhow::bail!("annotated assignment not yet supported"),
        py_ast::Stmt::TryStar { .. } => anyhow::bail!("try* not yet supported"),
    }
}

/// Reject parameter forms (`*args`, `**kwargs`, positional-only, keyword-only,
/// defaults) that CAST `FunctionDef` cannot represent, rather than silently
/// dropping them from the parameter list (issue #605).
fn validate_def_args(args: &py_ast::Arguments) -> anyhow::Result<()> {
    if args.vararg.is_some() {
        anyhow::bail!("`*args` vararg parameters are not yet supported");
    }
    if args.kwarg.is_some() {
        anyhow::bail!("`**kwargs` keyword vararg parameters are not yet supported");
    }
    if !args.posonlyargs.is_empty() {
        anyhow::bail!("positional-only parameters (`/`) are not yet supported");
    }
    if !args.kwonlyargs.is_empty() {
        anyhow::bail!("keyword-only parameters (`*`) are not yet supported");
    }
    if args.defaults().next().is_some() {
        anyhow::bail!(
            "default argument values are not yet supported — calling a def with \
             defaults currently underflows the stack at runtime"
        );
    }
    Ok(())
}

// ── try / except / finally ──────────────────────────────────────────────────
//
// crush-cast's `Statement::TryCatch { body, error_var, handler, meta }` +
// `Statement::Throw` are already wired to real ENTER_TRY/EXIT_TRY/THROW
// opcodes (crush-vm/src/scheduler.rs's `try_stack`) — this is purely a
// mapping job from Python's richer `Try` AST (multiple typed handlers,
// `as name` binding, `finally`) onto Crush's single body/handler pair.
//
// Design, since `TryCatch` only has ONE handler:
//   - `raise SomeError("msg")` lowers to `Throw(ObjectLiteral{__exc_type__,
//     message, args})` — a self-consistent tag scheme (own choice, not a
//     Python builtin hierarchy: NOT `isinstance`-aware, flat nominal string
//     match only. `except Exception:` will NOT catch a `raise ValueError(...)`
//     under this scheme unless the raiser literally used "Exception" as the
//     tag.  That's a deliberate, documented narrowing, not a hidden bug).
//   - Multiple `except` handlers compile to a single nested if/elif chain
//     inside the one CAST handler, testing `error_var.__exc_type__` against
//     each handler's type name(s); a bare `except:`/`except Exception:` is
//     only accepted as the *last* handler (anything declared after it would
//     be unreachable Python — bailing loud there rather than silently
//     dropping the unreachable handlers).
//   - `except X as name:` binds `name` via a `VarDecl` at the top of that
//     handler's branch, aliasing the shared `error_var`.
//   - `finally` has no CAST node, so `try A except B finally C` lowers to
//         try { try { A } catch { B } } catch (e) { C; throw e }  C
//     The outer catch covers an error from `A` or from `B`, and running the
//     normal-path `C` after it keeps `C` outside the protection of `B`, so `C`
//     runs once and its own errors reach the caller.
//   - A `return`/`break`/`continue` that jumps out of that shape would skip
//     `C`, so it is refused (`jumps_out`) rather than silently wrong.
//   - `try ... except ... else:` (the rarely-used `orelse` clause) bails
//     loud — no clean desugar attempted for this ticket.

fn lower_raise_value(expr: &py_ast::Expr, ctx: &LowerCtx<'_>) -> anyhow::Result<Expression> {
    if let py_ast::Expr::Call(py_ast::ExprCall { func, args, .. }) = expr {
        let type_name = exception_type_name(func)?;
        let offset = u32::from(expr.start()) as usize;
        let meta = ctx.meta_at(offset);
        let lowered_args: Vec<Expression> = args
            .iter()
            .map(|a| lower_expr(a, ctx))
            .collect::<Result<Vec<_>, _>>()?;
        let message = lowered_args
            .first()
            .cloned()
            .unwrap_or_else(|| Expression::NullLiteral { meta: meta.clone() });
        return Ok(Expression::ObjectLiteral {
            properties: vec![
                (
                    "__exc_type__".to_string(),
                    Expression::StringLiteral {
                        value: type_name,
                        meta: meta.clone(),
                    },
                ),
                ("message".to_string(), message),
                (
                    "args".to_string(),
                    Expression::ArrayLiteral {
                        elements: lowered_args,
                        meta: meta.clone(),
                    },
                ),
            ],
            meta,
        });
    }
    // Not a constructor call — re-raising a value already in hand (`raise e`
    // inside an except block) or a bare class reference (`raise ValueError`,
    // no parens). Thrown as-is; a bare class reference loses its would-be
    // tag, which is an accepted narrowing (rare in real code — almost always
    // written with parens).
    lower_expr(expr, ctx)
}

fn exception_type_name(func: &py_ast::Expr) -> anyhow::Result<String> {
    match func {
        py_ast::Expr::Name(py_ast::ExprName { id, .. }) => Ok(id.to_string()),
        py_ast::Expr::Attribute(py_ast::ExprAttribute { attr, .. }) => Ok(attr.to_string()),
        _ => anyhow::bail!("unsupported exception constructor expression: {:?}", func),
    }
}

fn lower_try(
    body: &[py_ast::Stmt],
    handlers: &[py_ast::ExceptHandler],
    orelse: &[py_ast::Stmt],
    finalbody: &[py_ast::Stmt],
    ctx: &LowerCtx<'_>,
    meta: HashMap<String, serde_json::Value>,
) -> anyhow::Result<Statement> {
    if !orelse.is_empty() {
        anyhow::bail!("`try ... except ... else:` not yet supported");
    }

    let mut protected = [body, finalbody]
        .into_iter()
        .chain(handlers.iter().map(|h| {
            let py_ast::ExceptHandler::ExceptHandler(h) = h;
            h.body.as_slice()
        }));
    if !finalbody.is_empty() && protected.any(|b| jumps_out(b, false)) {
        anyhow::bail!(
            "`return`, `break` or `continue` that leaves a `try` with a `finally` is not \
             supported yet: it would skip the `finally`"
        );
    }

    let lowered_body: Vec<Statement> = lower_block(body, ctx)?;

    let mut guarded = if handlers.is_empty() {
        lowered_body
    } else {
        let error_var = fresh_exc_temp();
        let handler = lower_except_chain(handlers, 0, &error_var, ctx, &meta)?;
        vec![Statement::TryCatch {
            body: lowered_body,
            error_var,
            handler,
            meta: meta.clone(),
        }]
    };
    if finalbody.is_empty() {
        anyhow::ensure!(
            !handlers.is_empty(),
            "`try` needs an `except` or a `finally`"
        );
        return Ok(guarded.remove(0));
    }

    let finally_stmts: Vec<Statement> = lower_block(finalbody, ctx)?;
    let error_var = fresh_exc_temp();
    let mut on_error = finally_stmts.clone();
    on_error.push(Statement::Throw {
        value: Expression::Var {
            name: error_var.clone(),
            meta: meta.clone(),
        },
        meta: meta.clone(),
    });
    let mut block = vec![Statement::TryCatch {
        body: guarded,
        error_var,
        handler: on_error,
        meta: meta.clone(),
    }];
    block.extend(finally_stmts);
    Ok(Statement::If {
        condition: Expression::BoolLiteral {
            value: true,
            meta: meta.clone(),
        },
        then_body: block,
        else_body: None,
        meta,
    })
}

/// Would a statement in `stmts` jump out of the block holding them? `in_loop`
/// says a `break`/`continue` here still lands inside it. A nested `def` or
/// `class` has its own control flow, so it's skipped.
fn jumps_out(stmts: &[py_ast::Stmt], in_loop: bool) -> bool {
    stmts.iter().any(|stmt| match stmt {
        py_ast::Stmt::Return(_) => true,
        py_ast::Stmt::Break(_) | py_ast::Stmt::Continue(_) => !in_loop,
        py_ast::Stmt::If(s) => jumps_out(&s.body, in_loop) || jumps_out(&s.orelse, in_loop),
        py_ast::Stmt::For(s) => jumps_out(&s.body, true) || jumps_out(&s.orelse, in_loop),
        py_ast::Stmt::AsyncFor(s) => jumps_out(&s.body, true) || jumps_out(&s.orelse, in_loop),
        py_ast::Stmt::While(s) => jumps_out(&s.body, true) || jumps_out(&s.orelse, in_loop),
        py_ast::Stmt::With(s) => jumps_out(&s.body, in_loop),
        py_ast::Stmt::AsyncWith(s) => jumps_out(&s.body, in_loop),
        py_ast::Stmt::Match(s) => s.cases.iter().any(|c| jumps_out(&c.body, in_loop)),
        py_ast::Stmt::Try(s) => {
            jumps_out(&s.body, in_loop)
                || jumps_out(&s.orelse, in_loop)
                || jumps_out(&s.finalbody, in_loop)
                || s.handlers.iter().any(|h| {
                    let py_ast::ExceptHandler::ExceptHandler(h) = h;
                    jumps_out(&h.body, in_loop)
                })
        }
        _ => false,
    })
}

/// Build the (possibly nested-if) handler body starting at `handlers[idx]`,
/// ending in a re-throw when no handler matches.
fn lower_except_chain(
    handlers: &[py_ast::ExceptHandler],
    idx: usize,
    error_var: &str,
    ctx: &LowerCtx<'_>,
    meta: &HashMap<String, serde_json::Value>,
) -> anyhow::Result<Vec<Statement>> {
    if idx >= handlers.len() {
        // None of the typed handlers matched: keep the exception propagating.
        return Ok(vec![Statement::Throw {
            value: Expression::Var {
                name: error_var.to_string(),
                meta: meta.clone(),
            },
            meta: meta.clone(),
        }]);
    }

    let py_ast::ExceptHandler::ExceptHandler(py_ast::ExceptHandlerExceptHandler {
        type_,
        name,
        body,
        ..
    }) = &handlers[idx];

    let mut branch_body = Vec::new();
    if let Some(bind_name) = name {
        branch_body.push(Statement::VarDecl {
            name: bind_name.to_string(),
            value: Expression::Var {
                name: error_var.to_string(),
                meta: meta.clone(),
            },
            type_hint: CastType::Any,
            meta: meta.clone(),
        });
    }
    branch_body.extend(lower_block(body, ctx)?);

    match type_ {
        None => {
            // Bare `except:` (or `except Exception:`, treated the same way —
            // this scheme has no isinstance-style hierarchy) — catch-all.
            // Must be last: anything declared after it is unreachable Python;
            // rather than silently dropping those handlers, bail loud.
            if idx + 1 != handlers.len() {
                anyhow::bail!(
                    "a bare `except:` (or untyped catch-all) must be the last handler — \
                     handlers after it would be unreachable"
                );
            }
            Ok(branch_body)
        }
        Some(type_expr) => {
            let type_names = exception_type_names(type_expr)?;
            let cond = build_type_match_cond(&type_names, error_var, meta);
            let rest = lower_except_chain(handlers, idx + 1, error_var, ctx, meta)?;
            Ok(vec![Statement::If {
                condition: cond,
                then_body: branch_body,
                else_body: Some(rest),
                meta: meta.clone(),
            }])
        }
    }
}

/// `except Foo:` / `except mod.Foo:` / `except (Foo, Bar):` → the tag
/// name(s) to compare `error_var.__exc_type__` against.
fn exception_type_names(expr: &py_ast::Expr) -> anyhow::Result<Vec<String>> {
    match expr {
        py_ast::Expr::Name(py_ast::ExprName { id, .. }) => Ok(vec![id.to_string()]),
        py_ast::Expr::Attribute(py_ast::ExprAttribute { attr, .. }) => Ok(vec![attr.to_string()]),
        py_ast::Expr::Tuple(py_ast::ExprTuple { elts, .. }) => Ok(elts
            .iter()
            .map(exception_type_names)
            .collect::<anyhow::Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect()),
        _ => anyhow::bail!(
            "unsupported exception-type expression in `except`: {:?}",
            expr
        ),
    }
}

fn build_type_match_cond(
    type_names: &[String],
    error_var: &str,
    meta: &HashMap<String, serde_json::Value>,
) -> Expression {
    let tag = Expression::GetField {
        target: Box::new(Expression::Var {
            name: error_var.to_string(),
            meta: meta.clone(),
        }),
        field: "__exc_type__".to_string(),
        meta: meta.clone(),
    };
    let mut names = type_names.iter();
    let first = names
        .next()
        .expect("exception_type_names never returns empty");
    let mut cond = Expression::BinaryOp {
        operator: "==".to_string(),
        left: Box::new(tag.clone()),
        right: Box::new(Expression::StringLiteral {
            value: first.clone(),
            meta: meta.clone(),
        }),
        meta: meta.clone(),
    };
    for name in names {
        cond = Expression::BinaryOp {
            operator: "or".to_string(),
            left: Box::new(cond),
            right: Box::new(Expression::BinaryOp {
                operator: "==".to_string(),
                left: Box::new(tag.clone()),
                right: Box::new(Expression::StringLiteral {
                    value: name.clone(),
                    meta: meta.clone(),
                }),
                meta: meta.clone(),
            }),
            meta: meta.clone(),
        };
    }
    cond
}

#[cfg(test)]
mod try_lowering_tests {
    use super::*;
    use crate::parser::parse_source;

    fn ctx() -> LowerCtx<'static> {
        LowerCtx::new("", "<test>", "python")
    }

    fn lower_one(src: &str) -> Statement {
        let stmts = parse_source(src).expect("parse");
        assert_eq!(stmts.len(), 1, "expected exactly one top-level statement");
        let c = ctx();
        lower_stmt(&stmts[0], &c).expect("lower")
    }

    #[test]
    fn simple_try_except_produces_trycatch() {
        let stmt = lower_one("try:\n    x = 1\nexcept ValueError as e:\n    x = 2\n");
        match stmt {
            Statement::TryCatch {
                body,
                error_var,
                handler,
                ..
            } => {
                assert_eq!(body.len(), 1);
                assert!(!error_var.is_empty());
                // A *typed* handler (even the only one) still compiles to a
                // type-check `If` — `except:`/`except Exception:` (untyped)
                // is the only shape that skips the wrapper; see
                // `bare_except_produces_flat_handler_body` below.
                assert_eq!(handler.len(), 1);
                match &handler[0] {
                    Statement::If { then_body, .. } => {
                        // then_body = [VarDecl e = __exc, VarDecl x = 2]
                        assert_eq!(then_body.len(), 2);
                        match &then_body[0] {
                            Statement::VarDecl { name, .. } => assert_eq!(name, "e"),
                            other => panic!("expected `as e` binding VarDecl first, got {other:?}"),
                        }
                    }
                    other => panic!("expected a typed-handler If, got {other:?}"),
                }
            }
            other => panic!("expected Statement::TryCatch, got {other:?}"),
        }
    }

    #[test]
    fn bare_except_produces_flat_handler_body() {
        let stmt = lower_one("try:\n    x = 1\nexcept:\n    x = 2\n");
        match stmt {
            Statement::TryCatch { handler, .. } => {
                // No type to check — no If wrapper, just the handler body.
                assert_eq!(handler.len(), 1);
                match &handler[0] {
                    Statement::VarDecl { name, .. } => assert_eq!(name, "x"),
                    other => panic!("expected flat VarDecl handler body, got {other:?}"),
                }
            }
            other => panic!("expected Statement::TryCatch, got {other:?}"),
        }
    }

    #[test]
    fn multi_handler_try_builds_if_chain_by_exc_type() {
        let stmt = lower_one(
            "try:\n    f()\nexcept ValueError:\n    a = 1\nexcept TypeError:\n    a = 2\n",
        );
        match stmt {
            Statement::TryCatch { handler, .. } => {
                assert_eq!(handler.len(), 1);
                match &handler[0] {
                    Statement::If {
                        condition,
                        else_body,
                        ..
                    } => {
                        // condition should reference __exc_type__
                        let s = format!("{condition:?}");
                        assert!(s.contains("__exc_type__"));
                        assert!(s.contains("ValueError"));
                        assert!(else_body.is_some());
                    }
                    other => {
                        panic!("expected an If chain for multiple typed handlers, got {other:?}")
                    }
                }
            }
            other => panic!("expected Statement::TryCatch, got {other:?}"),
        }
    }

    #[test]
    fn bare_except_before_typed_handler_bails() {
        // A bare `except:` that ISN'T last shadows everything after it in
        // real Python (unreachable code) — bail loud rather than silently
        // dropping the unreachable `except ValueError:` handler.
        let stmts =
            parse_source("try:\n    f()\nexcept:\n    a = 2\nexcept ValueError:\n    a = 1\n")
                .unwrap();
        let c = ctx();
        let err = lower_stmt(&stmts[0], &c).unwrap_err();
        assert!(err.to_string().contains("last handler"));
    }

    #[test]
    fn bare_except_as_last_of_several_handlers_is_fine() {
        // Bare `except:` *is* allowed as the terminal handler.
        let stmt = lower_one("try:\n    f()\nexcept ValueError:\n    a = 1\nexcept:\n    a = 2\n");
        assert!(matches!(stmt, Statement::TryCatch { .. }));
    }

    #[test]
    fn raise_call_lowers_to_throw_of_tagged_object() {
        let stmt = lower_one("raise ValueError(\"bad\")\n");
        match stmt {
            Statement::Throw {
                value: Expression::ObjectLiteral { properties, .. },
                ..
            } => {
                let tag = properties
                    .iter()
                    .find(|(k, _)| k == "__exc_type__")
                    .expect("should have __exc_type__ property");
                match &tag.1 {
                    Expression::StringLiteral { value, .. } => assert_eq!(value, "ValueError"),
                    other => panic!("expected tag to be a string literal, got {other:?}"),
                }
            }
            other => panic!("expected Statement::Throw(ObjectLiteral), got {other:?}"),
        }
    }

    #[test]
    fn bare_raise_bails_loud() {
        let stmts = parse_source("raise\n").unwrap();
        let c = ctx();
        let err = lower_stmt(&stmts[0], &c).unwrap_err();
        assert!(err.to_string().contains("bare"));
    }
}

// ── match ────────────────────────────────────────────────────────────────
//
// Python's `match` is a *statement*; Crush's `crush_cast::Expression::Match`
// is an *expression*. Wrapped as `Statement::ExprStmt { expr: Match{..} }`
// — the compiler already guarantees every `Match` arm leaves exactly one
// value on the stack (falls back to `push_null` for non-expression arm
// bodies — see `compiler.rs`'s `Expression::Match` compilation), so this
// composes cleanly with the ordinary `ExprStmt` compile-then-pop path with
// no special-casing needed.
//
// `crush_cast::Pattern` only has four shapes (`Literal`, `Identifier`,
// `Struct`, `Wildcard`) versus Python's much richer match-pattern grammar
// (`rustpython_ast::Pattern` has eight variants including sequence/mapping/
// or-patterns and guards) — mapped where there's a clean equivalent, bailing
// loud everywhere else per the ticket's explicit guidance (class patterns,
// guards, and or-patterns are a reasonable line to bail at).

fn lower_match(
    subject: &py_ast::Expr,
    cases: &[py_ast::MatchCase],
    ctx: &LowerCtx<'_>,
    meta: HashMap<String, serde_json::Value>,
) -> anyhow::Result<Statement> {
    if cases.is_empty() {
        anyhow::bail!("`match` statement with no `case` clauses");
    }
    let expression = Box::new(lower_expr(subject, ctx)?);
    let mut arms = Vec::with_capacity(cases.len());
    for case in cases {
        if case.guard.is_some() {
            anyhow::bail!(
                "`case ... if <guard>:` not yet supported — crush_cast::Pattern has no \
                 guard slot"
            );
        }
        let pattern = lower_match_pattern(&case.pattern)?;
        let mut body: Vec<Statement> = lower_block(&case.body, ctx)?;
        // `crush-frontend/compiler.rs`'s `Expression::Match` compilation
        // treats an arm's *last* statement specially: if it's an `ExprStmt`,
        // it compiles that expression directly (no `pop`) so its value
        // becomes the arm's result — assuming every expression leaves
        // exactly one value on the stack. That assumption doesn't hold for
        // capabilities that return nothing (`print(...)` → `io.print`
        // dispatches to `Ok(None)`, per `crush-vm/src/scheduler.rs`) — a
        // Python match arm ending in a bare `print(...)` (completely
        // ordinary Python) would leave the compiled Match's own stack
        // accounting short by one value; reproduced independently via
        // native `.crush` `match` syntax through `crushc`+`crush-run`,
        // filed via `dejavue plan` as a pre-existing compiler gap, not
        // fixed here (crush-frontend/src/parser/mod.rs's native match-arm
        // parsing is out of this ticket's scope). Rather than touch the
        // shared compiler, always end the lowered body with an explicit
        // known-to-produce-a-value statement, so whatever the Match
        // compiler inspects as "last statement" is always safe — a `return`
        // earlier in the arm still exits the function before this is ever
        // reached, so it's a no-op for arms that already return.
        body.push(Statement::ExprStmt {
            expr: Expression::NullLiteral { meta: meta.clone() },
            meta: meta.clone(),
        });
        arms.push(crush_cast::MatchArm { pattern, body });
    }
    Ok(Statement::ExprStmt {
        expr: Expression::Match {
            expression,
            arms,
            meta: meta.clone(),
        },
        meta,
    })
}

fn lower_match_pattern(pattern: &py_ast::Pattern) -> anyhow::Result<crush_cast::Pattern> {
    match pattern {
        py_ast::Pattern::MatchValue(py_ast::PatternMatchValue { value, .. }) => {
            let expr = lower_match_literal(value)?;
            Ok(crush_cast::Pattern::Literal { value: expr })
        }
        py_ast::Pattern::MatchSingleton(py_ast::PatternMatchSingleton { value, .. }) => {
            let expr = match value {
                py_ast::Constant::None => Expression::NullLiteral {
                    meta: HashMap::new(),
                },
                py_ast::Constant::Bool(b) => Expression::BoolLiteral {
                    value: *b,
                    meta: HashMap::new(),
                },
                _ => anyhow::bail!("unsupported singleton match pattern: {:?}", value),
            };
            Ok(crush_cast::Pattern::Literal { value: expr })
        }
        py_ast::Pattern::MatchAs(py_ast::PatternMatchAs {
            pattern: inner,
            name,
            ..
        }) => match (inner, name) {
            (None, None) => Ok(crush_cast::Pattern::Wildcard),
            (None, Some(id)) => Ok(crush_cast::Pattern::Identifier {
                name: id.to_string(),
            }),
            (Some(inner_pat), None) => lower_match_pattern(inner_pat),
            (Some(_), Some(_)) => anyhow::bail!(
                "`case <pattern> as <name>:` (binding a name to a sub-pattern match) not \
                 yet supported"
            ),
        },
        py_ast::Pattern::MatchClass(py_ast::PatternMatchClass {
            cls,
            patterns,
            kwd_attrs,
            kwd_patterns,
            ..
        }) => {
            if !patterns.is_empty() {
                anyhow::bail!(
                    "positional class patterns (`case Point(x, y):`) not yet supported — \
                     crush_cast::Pattern::Struct only has named fields; use the keyword \
                     form `case Point(x=x, y=y):`"
                );
            }
            let name = match cls.as_ref() {
                py_ast::Expr::Name(py_ast::ExprName { id, .. }) => id.to_string(),
                py_ast::Expr::Attribute(py_ast::ExprAttribute { attr, .. }) => attr.to_string(),
                _ => anyhow::bail!("unsupported class pattern head: {:?}", cls),
            };
            let mut fields = Vec::with_capacity(kwd_attrs.len());
            for (attr, sub) in kwd_attrs.iter().zip(kwd_patterns.iter()) {
                fields.push((attr.to_string(), lower_match_pattern(sub)?));
            }
            Ok(crush_cast::Pattern::Struct { name, fields })
        }
        py_ast::Pattern::MatchSequence(_) => anyhow::bail!(
            "sequence patterns (`case [a, b]:`) not yet supported — no crush_cast::Pattern \
             equivalent"
        ),
        py_ast::Pattern::MatchMapping(_) => anyhow::bail!(
            "mapping patterns (`case {{'k': v}}:`) not yet supported — no crush_cast::Pattern \
             equivalent"
        ),
        py_ast::Pattern::MatchStar(_) => {
            anyhow::bail!("star patterns (`*rest`) not yet supported")
        }
        py_ast::Pattern::MatchOr(_) => anyhow::bail!(
            "or-patterns (`case 1 | 2:`) not yet supported — no crush_cast::Pattern equivalent"
        ),
    }
}

/// `MatchValue`'s grammar restricts `value` to literals and dotted constant
/// names; we only accept plain literal constants (including negative
/// numbers, which parse as `UnaryOp(USub, Constant(..))`).
fn lower_match_literal(expr: &py_ast::Expr) -> anyhow::Result<Expression> {
    match expr {
        py_ast::Expr::Constant(py_ast::ExprConstant { value, .. }) => {
            lower_constant(value, HashMap::new())
        }
        py_ast::Expr::UnaryOp(py_ast::ExprUnaryOp {
            op: py_ast::UnaryOp::USub,
            operand,
            ..
        }) => match operand.as_ref() {
            py_ast::Expr::Constant(py_ast::ExprConstant {
                value: py_ast::Constant::Int(i),
                ..
            }) => {
                let v: i64 = i
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("integer overflow in match pattern"))?;
                Ok(Expression::IntLiteral {
                    value: -v,
                    meta: HashMap::new(),
                })
            }
            py_ast::Expr::Constant(py_ast::ExprConstant {
                value: py_ast::Constant::Float(f),
                ..
            }) => Ok(Expression::FloatLiteral {
                value: -f,
                meta: HashMap::new(),
            }),
            _ => anyhow::bail!(
                "unsupported negative literal in match pattern: {:?}",
                operand
            ),
        },
        _ => anyhow::bail!(
            "match-value pattern must be a literal constant, got: {:?}",
            expr
        ),
    }
}

#[cfg(test)]
mod match_lowering_tests {
    use super::*;
    use crate::parser::parse_source;

    fn ctx() -> LowerCtx<'static> {
        LowerCtx::new("", "<test>", "python")
    }

    fn lower_one(src: &str) -> Statement {
        let stmts = parse_source(src).expect("parse");
        assert_eq!(stmts.len(), 1, "expected exactly one top-level statement");
        let c = ctx();
        lower_stmt(&stmts[0], &c).expect("lower")
    }

    #[test]
    fn match_statement_wraps_expression_match_in_exprstmt() {
        let stmt = lower_one("match x:\n    case 1:\n        y = 10\n    case _:\n        y = 0\n");
        match stmt {
            Statement::ExprStmt {
                expr: Expression::Match { arms, .. },
                ..
            } => {
                assert_eq!(arms.len(), 2);
                match &arms[0].pattern {
                    crush_cast::Pattern::Literal {
                        value: Expression::IntLiteral { value, .. },
                    } => {
                        assert_eq!(*value, 1);
                    }
                    other => panic!("expected literal pattern `1`, got {other:?}"),
                }
                match &arms[1].pattern {
                    crush_cast::Pattern::Wildcard => {}
                    other => panic!("expected wildcard pattern `_`, got {other:?}"),
                }
                // Every arm body must end in a value-producing statement
                // (the NullLiteral safety net) regardless of what the
                // Python source wrote.
                for arm in &arms {
                    assert!(matches!(
                        arm.body.last(),
                        Some(Statement::ExprStmt {
                            expr: Expression::NullLiteral { .. },
                            ..
                        })
                    ));
                }
            }
            other => panic!("expected ExprStmt(Match), got {other:?}"),
        }
    }

    #[test]
    fn match_capture_pattern_binds_identifier() {
        let stmt = lower_one("match x:\n    case n:\n        y = n\n");
        match stmt {
            Statement::ExprStmt {
                expr: Expression::Match { arms, .. },
                ..
            } => match &arms[0].pattern {
                crush_cast::Pattern::Identifier { name } => assert_eq!(name, "n"),
                other => panic!("expected capture pattern, got {other:?}"),
            },
            other => panic!("expected ExprStmt(Match), got {other:?}"),
        }
    }

    #[test]
    fn match_guard_bails_loud() {
        let stmts = parse_source("match x:\n    case n if n > 0:\n        y = n\n").unwrap();
        let c = ctx();
        let err = lower_stmt(&stmts[0], &c).unwrap_err();
        assert!(err.to_string().contains("guard"));
    }

    #[test]
    fn match_or_pattern_bails_loud() {
        let stmts = parse_source("match x:\n    case 1 | 2:\n        y = 1\n").unwrap();
        let c = ctx();
        let err = lower_stmt(&stmts[0], &c).unwrap_err();
        assert!(err.to_string().contains("or-pattern"));
    }

    #[test]
    fn match_sequence_pattern_bails_loud() {
        let stmts = parse_source("match x:\n    case [a, b]:\n        y = 1\n").unwrap();
        let c = ctx();
        let err = lower_stmt(&stmts[0], &c).unwrap_err();
        assert!(err.to_string().contains("sequence"));
    }

    #[test]
    fn match_class_pattern_keyword_form_lowers_to_struct_pattern() {
        let stmt = lower_one("match p:\n    case Point(x=px, y=py):\n        z = px\n");
        match stmt {
            Statement::ExprStmt {
                expr: Expression::Match { arms, .. },
                ..
            } => match &arms[0].pattern {
                crush_cast::Pattern::Struct { name, fields } => {
                    assert_eq!(name, "Point");
                    assert_eq!(fields.len(), 2);
                    assert_eq!(fields[0].0, "x");
                    assert_eq!(fields[1].0, "y");
                }
                other => panic!("expected Struct pattern, got {other:?}"),
            },
            other => panic!("expected ExprStmt(Match), got {other:?}"),
        }
    }

    #[test]
    fn match_positional_class_pattern_bails_loud() {
        let stmts = parse_source("match p:\n    case Point(px, py):\n        z = 1\n").unwrap();
        let c = ctx();
        let err = lower_stmt(&stmts[0], &c).unwrap_err();
        assert!(err.to_string().contains("positional"));
    }

    #[test]
    fn def_vararg_kwarg_posonly_kwonly_bail_loud() {
        let c = ctx();
        for (src, needle) in [
            ("def f(*args):\n    return 1\n", "*args"),
            ("def f(**kwargs):\n    return 1\n", "**kwargs"),
            ("def f(a, /, b):\n    return a\n", "positional-only"),
            ("def f(*, a):\n    return a\n", "keyword-only"),
            ("async def f(*args):\n    return 1\n", "*args"),
        ] {
            let stmts = parse_source(src).unwrap();
            let err = lower_stmt(&stmts[0], &c).unwrap_err();
            assert!(
                err.to_string().contains(needle),
                "expected `{needle}` in error for `{src}`, got: {err}"
            );
        }
    }

    #[test]
    fn nested_async_def_bails_loud() {
        let stmts =
            parse_source("def outer():\n    async def inner():\n        return 1\n").unwrap();
        let c = ctx();
        let err = lower_stmt(&stmts[0], &c).unwrap_err();
        assert!(err.to_string().contains("nested `async def`"));
    }

    #[test]
    fn multi_import_relative_and_aliased_from_import_bail_loud() {
        let c = ctx();
        for (src, needle) in [
            ("import a, b\n", "multi-module"),
            ("from .m import x\n", "relative"),
            ("from m import x as y\n", "aliased"),
        ] {
            let stmts = parse_source(src).unwrap();
            let err = lower_stmt(&stmts[0], &c).unwrap_err();
            assert!(
                err.to_string().contains(needle),
                "expected `{needle}` in error for `{src}`, got: {err}"
            );
        }
    }

    #[test]
    fn slice_assignment_bails_loud() {
        let stmts = parse_source("a[1:3] = [4, 5]\n").unwrap();
        let c = ctx();
        let err = lower_stmt(&stmts[0], &c).unwrap_err();
        assert!(err.to_string().contains("slice assignment"));
    }

    #[test]
    fn supported_neighbours_and_def_inside_async_def() {
        let c = ctx();
        for src in [
            "def f(a, b):\n    return a + b\n",
            "async def f(a, b):\n    return a + b\n",
            "async def outer():\n    def inner(x):\n        return x + 1\n    return inner(1)\n",
            "import x as y\n",
            "from m import a, b\n",
            "from m import *\n",
        ] {
            let stmts = parse_source(src).unwrap();
            assert!(
                lower_stmt(&stmts[0], &c).is_ok(),
                "supported neighbour `{src}` should lower cleanly"
            );
        }
        // Nested `async def` inside `async def` must still bail loud.
        let nested_async =
            parse_source("async def outer():\n    async def inner():\n        return 1\n").unwrap();
        let err = lower_stmt(&nested_async[0], &c).unwrap_err();
        assert!(err.to_string().contains("nested `async def`"));
    }
}
