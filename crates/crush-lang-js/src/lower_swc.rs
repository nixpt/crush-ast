use std::collections::{HashMap, HashSet};

use crate::lower_common::{
    contains_loop_continue, for_in_guarded, js_cap, js_condition, js_div, js_length, length_of,
    rewrite_continue,
};
use crush_cast::{CastType, Expression, Function, ImportStatement, Program, Statement};
use crush_walker_core::LowerCtx;
use swc_ecma_ast::*;

fn meta(span: &swc_common::Span, ctx: &LowerCtx) -> HashMap<String, serde_json::Value> {
    let offset = span.lo.0 as usize;
    ctx.meta_at(if offset > 0 { offset } else { 0 })
}

fn wtf8_str(a: &swc_atoms::Wtf8Atom) -> &str {
    a.as_str().unwrap_or_default()
}

pub fn lower_module(module: &Module, ctx: &LowerCtx) -> anyhow::Result<Program> {
    let top_level: Vec<&Stmt> = module
        .body
        .iter()
        .filter_map(|item| match item {
            ModuleItem::Stmt(s) => Some(s),
            ModuleItem::ModuleDecl(_) => None,
        })
        .collect();
    check_shadowing_in(&top_level, std::iter::empty())?;

    let mut main_body: Vec<Statement> = Vec::new();
    let mut functions: HashMap<String, Function> = HashMap::new();

    for item in &module.body {
        match item {
            ModuleItem::Stmt(Stmt::Decl(Decl::Fn(fn_decl))) => {
                let (name, func) = fn_decl_to_function(fn_decl, ctx)?;
                functions.insert(name, func);
            }
            ModuleItem::Stmt(Stmt::Decl(Decl::Class(class_decl))) => {
                main_body.push(lower_class_decl(class_decl, ctx)?);
            }
            ModuleItem::Stmt(Stmt::Decl(Decl::Var(var_decl))) => {
                for decl in &var_decl.decls {
                    main_body.extend(lower_var_declarator(decl, var_decl.kind, ctx)?);
                }
            }
            ModuleItem::Stmt(stmt) => {
                if let Some(s) = lower_stmt(stmt, ctx)? {
                    main_body.push(s);
                }
            }
            ModuleItem::ModuleDecl(module_decl) => {
                // Vec, not Option: `export let a, b` / `export { a, b }` must emit
                // one Export per name. The old Option path returned after the first
                // declarator (clippy::never_loop), silently dropping the rest.
                // Exported `function` declarations additionally return a hoisted
                // `Function` (CRUSH-340), exactly like bare `function` decls.
                let (stmts, fns) = lower_module_decl(module_decl, ctx)?;
                main_body.extend(stmts);
                functions.extend(fns);
            }
        }
    }

    for f in functions.values() {
        check_nested_captures(&f.params, &f.body)?;
    }
    check_nested_captures(&[], &main_body)?;

    if !main_body.is_empty() {
        // A user `function main` is an ordinary function, not the module body (CRUSH-560).
        crush_walker_core::entry::reserve_main(&mut functions, &mut main_body)?;
        functions.insert(
            "main".to_string(),
            Function {
                params: vec![],
                body: main_body,
                meta: HashMap::new(),
                ..Default::default()
            },
        );
    }

    Ok(Program {
        cast_version: crush_cast::CAST_VERSION.to_string(),
        entry: "main".to_string(),
        lang: Some("javascript".to_string()),
        functions,
        ai_meta: None,
        ..Default::default()
    })
}

/// A nested `function` declaration is lowered to a `FunctionDef`, which the
/// compiler makes a crush function of its own: it can't see the enclosing
/// function's locals. Reading one was a loud error on the VM but `null` on AOT,
/// which printed a wrong result (CRUSH-250's `scope_nested_fn_decl`). Refuse a
/// nested function that uses a binding of an enclosing function; one that uses
/// only its own names and globals keeps working. (The boa lowering makes a
/// nested function a closure instead.)
fn check_nested_captures(params: &[(String, CastType)], body: &[Statement]) -> anyhow::Result<()> {
    let body = serde_json::to_value(body)?;
    let mut enclosing: HashSet<String> = params.iter().map(|(n, _)| n.clone()).collect();
    cast_bound(&body, &mut enclosing);
    check_nested_in(&body, &enclosing)
}

fn check_nested_in(v: &serde_json::Value, enclosing: &HashSet<String>) -> anyhow::Result<()> {
    match v {
        serde_json::Value::Object(o)
            if o.get("type").and_then(|t| t.as_str()) == Some("FunctionDef") =>
        {
            let body = o.get("body").cloned().unwrap_or_default();
            let mut own: HashSet<String> = o
                .get("params")
                .and_then(|p| p.as_array())
                .into_iter()
                .flatten()
                .filter_map(|p| p.get(0).and_then(|n| n.as_str()).map(str::to_string))
                .collect();
            cast_bound(&body, &mut own);
            let mut reads = HashSet::new();
            cast_reads(&body, &mut reads);
            let mut captured: Vec<&String> = reads
                .iter()
                .filter(|n| !own.contains(*n) && enclosing.contains(*n))
                .collect();
            captured.sort();
            if let Some(name) = captured.first() {
                let f = o.get("name").and_then(|n| n.as_str()).unwrap_or("?");
                return Err(unsupported(&format!(
                    "a nested `function {f}` that uses its enclosing function's `{name}`"
                )));
            }
            let inner: HashSet<String> = enclosing.union(&own).cloned().collect();
            check_nested_in(&body, &inner)
        }
        serde_json::Value::Object(o) => o.values().try_for_each(|v| check_nested_in(v, enclosing)),
        serde_json::Value::Array(a) => a.iter().try_for_each(|v| check_nested_in(v, enclosing)),
        _ => Ok(()),
    }
}

/// Names lowered CAST binds (declarations, loop and catch variables, lambda
/// parameters), not looking into nested `FunctionDef`s.
fn cast_bound(v: &serde_json::Value, out: &mut HashSet<String>) {
    match v {
        serde_json::Value::Object(o) => {
            let field = |k: &str| o.get(k).and_then(|n| n.as_str()).map(str::to_string);
            match o.get("type").and_then(|t| t.as_str()) {
                Some("FunctionDef") => return,
                Some("VarDecl") => out.extend(field("name")),
                Some("For") => out.extend(field("variable")),
                Some("TryCatch") => out.extend(field("error_var")),
                Some("Lambda") => out.extend(
                    o.get("params")
                        .and_then(|p| p.as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|p| p.get(0).and_then(|n| n.as_str()).map(str::to_string)),
                ),
                _ => {}
            }
            o.values().for_each(|v| cast_bound(v, out));
        }
        serde_json::Value::Array(a) => a.iter().for_each(|v| cast_bound(v, out)),
        _ => {}
    }
}

/// Names lowered CAST reads: variables, and the receiver or name of a call
/// (`f(…)`, `o.m(…)`), not looking into nested `FunctionDef`s.
fn cast_reads(v: &serde_json::Value, out: &mut HashSet<String>) {
    match v {
        serde_json::Value::Object(o) => {
            match o.get("type").and_then(|t| t.as_str()) {
                Some("FunctionDef") => return,
                Some("Var") => {
                    out.extend(o.get("name").and_then(|n| n.as_str()).map(str::to_string))
                }
                Some("Call") => out.extend(
                    o.get("function")
                        .and_then(|n| n.as_str())
                        .and_then(|f| f.split('.').next())
                        .map(str::to_string),
                ),
                _ => {}
            }
            o.values().for_each(|v| cast_reads(v, out));
        }
        serde_json::Value::Array(a) => a.iter().for_each(|v| cast_reads(v, out)),
        _ => {}
    }
}

/// The walker's name for an unsupported construct, as one error message.
/// CRUSH-zorro-23: every construct the swc lowering can't represent fails here,
/// at walk time, instead of being dropped or mis-lowered.
fn unsupported(construct: &str) -> anyhow::Error {
    anyhow::anyhow!("{construct} is not supported by the JS walker yet")
}

/// Lower a function's parameters, refusing the ones the walker would bind
/// wrongly (rest and destructuring parameters).
fn lower_params<'a>(
    pats: impl IntoIterator<Item = &'a Pat>,
) -> anyhow::Result<Vec<(String, CastType)>> {
    pats.into_iter()
        .map(|p| {
            if matches!(p, Pat::Rest(_)) {
                return Err(unsupported("a rest parameter (`...args`)"));
            }
            // The default was dropped: a call without the argument failed with
            // "stack underflow" on the VM and read `null` on AOT, which printed
            // a wrong result. The boa lowering supports defaults (CRUSH-zorro-18).
            if matches!(p, Pat::Assign(_)) {
                return Err(unsupported("a default parameter value (`x = …`)"));
            }
            Ok((pat_to_name(p)?, CastType::Any))
        })
        .collect()
}

/// The checks every `function` (declaration, expression, method) needs before
/// its body is lowered: generators aren't supported, and a nested `let`/`const`
/// may not shadow an outer binding (see [`check_lexical_shadowing`]).
fn check_function(function: &swc_ecma_ast::Function) -> anyhow::Result<()> {
    if function.is_generator {
        return Err(unsupported("a generator function (`function*`)"));
    }
    if let Some(body) = &function.body {
        check_lexical_shadowing(&body.stmts, function.params.iter().map(|p| &p.pat))?;
    }
    Ok(())
}

fn lower_fn_decl(fn_decl: &FnDecl, ctx: &LowerCtx) -> anyhow::Result<Statement> {
    check_function(&fn_decl.function)?;
    let params = lower_params(fn_decl.function.params.iter().map(|p| &p.pat))?;

    let mut body = Vec::new();
    if let Some(block) = &fn_decl.function.body {
        for s in &block.stmts {
            if let Some(stmt) = lower_stmt(s, ctx)? {
                body.push(stmt);
            }
        }
    }

    Ok(Statement::FunctionDef {
        name: fn_decl.ident.sym.to_string(),
        params,
        body,
        meta: meta(&fn_decl.function.span, ctx),
    })
}

/// Hoist a `function` declaration into a CAST `Function` (the
/// `Program.functions` entry), as `lower_module` does for bare declarations.
/// Shared by the bare and `export`ed paths so both keep the body (CRUSH-340).
fn fn_decl_to_function(fn_decl: &FnDecl, ctx: &LowerCtx) -> anyhow::Result<(String, Function)> {
    let name = fn_decl.ident.sym.to_string();
    let is_async = fn_decl.function.is_async;
    let lowered = lower_fn_decl(fn_decl, ctx)?;
    match lowered {
        Statement::FunctionDef { params, body, .. } => Ok((
            name,
            Function {
                params,
                body,
                meta: HashMap::new(),
                is_async,
                ..Default::default()
            },
        )),
        _ => unreachable!("lower_fn_decl always returns FunctionDef"),
    }
}

fn lower_class_decl(class: &ClassDecl, ctx: &LowerCtx) -> anyhow::Result<Statement> {
    Ok(Statement::VarDecl {
        name: class.ident.sym.to_string(),
        value: lower_class(&class.class, ctx)?,
        type_hint: CastType::Any,
        meta: meta(&class.class.span, ctx),
    })
}

/// A class becomes an object holding its methods and static fields. Every
/// member that shape can't represent is refused (CRUSH-zorro-23): they used to
/// be dropped (`constructor`, static blocks, private members) or stored as the
/// wrong thing (a getter as a plain method, an instance field on the class).
fn lower_class(class: &Class, ctx: &LowerCtx) -> anyhow::Result<Expression> {
    if class.super_class.is_some() {
        return Err(unsupported("class inheritance (`extends`)"));
    }
    let mut properties = Vec::new();
    for member in &class.body {
        match member {
            ClassMember::Method(method) => {
                if method.kind != MethodKind::Method {
                    return Err(unsupported(
                        "a class getter or setter (`get x()` / `set x(v)`)",
                    ));
                }
                if method.function.is_async {
                    return Err(unsupported("an `async` class method"));
                }
                let key = prop_name_to_string(&method.key)?;
                check_function(&method.function)?;
                let params = lower_params(method.function.params.iter().map(|p| &p.pat))?;
                let body = match &method.function.body {
                    Some(b) => stmts_to_vec(&b.stmts, ctx)?,
                    None => vec![],
                };
                properties.push((
                    key,
                    Expression::Lambda {
                        params,
                        body,
                        meta: meta(&method.function.span, ctx),
                    },
                ));
            }
            // `declare x: T` is a TS type-only field: no runtime effect.
            ClassMember::ClassProp(prop) if prop.declare => {}
            ClassMember::ClassProp(prop) if prop.is_static => {
                let key = prop_name_to_string(&prop.key)?;
                let val = match &prop.value {
                    Some(v) => lower_expr(v, ctx)?,
                    None => Expression::NullLiteral {
                        meta: meta(&prop.span, ctx),
                    },
                };
                properties.push((key, val));
            }
            ClassMember::ClassProp(_) => {
                return Err(unsupported(
                    "a class instance field (`x = …` in a class body)",
                ));
            }
            ClassMember::Constructor(_) => return Err(unsupported("a class `constructor`")),
            ClassMember::PrivateMethod(_) => {
                return Err(unsupported("a private class method (`#m()`)"));
            }
            ClassMember::PrivateProp(_) => return Err(unsupported("a private class field (`#x`)")),
            ClassMember::StaticBlock(_) => return Err(unsupported("a class `static { … }` block")),
            ClassMember::AutoAccessor(_) => return Err(unsupported("a class `accessor` field")),
            // A TS index signature is type-only; a stray `;` is a no-op.
            ClassMember::TsIndexSignature(_) | ClassMember::Empty(_) => {}
        }
    }
    Ok(Expression::ObjectLiteral {
        properties,
        meta: meta(&class.span, ctx),
    })
}

/// Lower a module declaration to `(statements, hoisted_functions)`.
///
/// The statements go into `main`'s body; hoisted functions (exported
/// `function` declarations) go into `Program.functions`, exactly like bare
/// `function` declarations in `lower_module`. Before CRUSH-340 the `export`
/// arms emitted only `Statement::Export { value: Var(name) }` and dropped
/// the declaration itself, so every exported function/class/variable was an
/// uninitialised slot at runtime.
/// What lowering a module declaration produces: its statements plus any
/// hoisted top-level functions.
type LoweredDecl = (Vec<Statement>, Vec<(String, Function)>);

fn lower_module_decl(decl: &ModuleDecl, ctx: &LowerCtx) -> anyhow::Result<LoweredDecl> {
    // Most arms hoist nothing; wrap their statement list.
    macro_rules! stmts {
        ($e:expr) => {
            Ok(($e, Vec::new()))
        };
    }
    match decl {
        ModuleDecl::Import(import) => {
            let mut selective = Vec::new();
            for specifier in &import.specifiers {
                match specifier {
                    ImportSpecifier::Named(named) => {
                        if named.imported.is_some() {
                            return Err(unsupported(
                                "an aliased named import (`import { x as y } from …`)",
                            ));
                        }
                        selective.push(named.local.sym.to_string());
                    }
                    ImportSpecifier::Default(default) => {
                        selective.push(default.local.sym.to_string());
                    }
                    ImportSpecifier::Namespace(ns) => {
                        selective.push(ns.local.sym.to_string());
                    }
                }
            }
            let src = wtf8_str(&import.src.value).to_string();
            stmts!(vec![Statement::Import {
                import: ImportStatement::CrushModule {
                    module_path: src,
                    alias: None,
                    selective,
                },
                meta: meta(&import.span, ctx),
            }])
        }
        ModuleDecl::ExportDecl(export) => match &export.decl {
            // CRUSH-340: emit the declaration itself, then the Export.
            // Previously only the Export was emitted and the body/initialiser
            // was silently dropped.
            Decl::Fn(fn_decl) => {
                let (name, func) = fn_decl_to_function(fn_decl, ctx)?;
                Ok((
                    vec![Statement::Export {
                        name: name.clone(),
                        value: Expression::Var {
                            name: name.clone(),
                            meta: meta(&fn_decl.function.span, ctx),
                        },
                        meta: meta(&export.span, ctx),
                    }],
                    vec![(name, func)],
                ))
            }
            Decl::Var(var_decl) => {
                // One VarDecl + one Export per declarator — `export let a, b`
                // must define and export both.
                let mut out = Vec::with_capacity(var_decl.decls.len() * 2);
                for d in &var_decl.decls {
                    out.extend(lower_var_declarator(d, var_decl.kind, ctx)?);
                    let name = pat_to_name(&d.name)?;
                    out.push(Statement::Export {
                        name: name.clone(),
                        value: Expression::Var {
                            name,
                            meta: meta(&d.span, ctx),
                        },
                        meta: meta(&export.span, ctx),
                    });
                }
                stmts!(out)
            }
            Decl::Class(class) => {
                let name = class.ident.sym.to_string();
                let mut out = vec![lower_class_decl(class, ctx)?];
                out.push(Statement::Export {
                    name: name.clone(),
                    value: Expression::Var {
                        name,
                        meta: meta(&class.class.span, ctx),
                    },
                    meta: meta(&export.span, ctx),
                });
                stmts!(out)
            }
            Decl::Using(_) => Err(unsupported("a `using` declaration")),
            // Type-only exports have no runtime effect. They used to become a
            // `// export — not lowered` polyglot block, which then failed for
            // want of the `polyglot.javascript` capability.
            Decl::TsInterface(_) | Decl::TsTypeAlias(_) => stmts!(vec![]),
            // `export enum` / `export namespace`: refused (or dropped when
            // `declare`d) exactly as the un-exported forms are.
            Decl::TsEnum(_) | Decl::TsModule(_) => {
                lower_stmt(&Stmt::Decl(export.decl.clone()), ctx)?;
                stmts!(vec![])
            }
        },
        ModuleDecl::ExportDefaultDecl(export_default) => match &export_default.decl {
            DefaultDecl::Fn(fn_expr) => {
                check_function(&fn_expr.function)?;
                let params = lower_params(fn_expr.function.params.iter().map(|p| &p.pat))?;
                let body = match &fn_expr.function.body {
                    Some(b) => stmts_to_vec(&b.stmts, ctx)?,
                    None => vec![],
                };
                // A named default function also binds its name locally in JS;
                // hoist it like a bare declaration so it stays callable.
                match &fn_expr.ident {
                    Some(ident) => {
                        let name = ident.sym.to_string();
                        Ok((
                            vec![Statement::Export {
                                name: "default".to_string(),
                                value: Expression::Var {
                                    name: name.clone(),
                                    meta: meta(&fn_expr.function.span, ctx),
                                },
                                meta: meta(&export_default.span, ctx),
                            }],
                            vec![(
                                name,
                                Function {
                                    params,
                                    body,
                                    meta: HashMap::new(),
                                    is_async: fn_expr.function.is_async,
                                    ..Default::default()
                                },
                            )],
                        ))
                    }
                    None => stmts!(vec![Statement::Export {
                        name: "default".to_string(),
                        value: Expression::Lambda {
                            params,
                            body,
                            meta: meta(&fn_expr.function.span, ctx),
                        },
                        meta: meta(&export_default.span, ctx),
                    }]),
                }
            }
            DefaultDecl::Class(class) => {
                // CRUSH-340: emit the class itself before exporting it. An
                // anonymous default class is bound as `default`.
                let name = class
                    .ident
                    .as_ref()
                    .map(|id| id.sym.to_string())
                    .unwrap_or_else(|| "default".to_string());
                let mut out = vec![Statement::VarDecl {
                    name: name.clone(),
                    value: lower_class(&class.class, ctx)?,
                    type_hint: CastType::Any,
                    meta: meta(&class.class.span, ctx),
                }];
                out.push(Statement::Export {
                    name: "default".to_string(),
                    value: Expression::Var {
                        name,
                        meta: meta(&class.class.span, ctx),
                    },
                    meta: meta(&export_default.span, ctx),
                });
                stmts!(out)
            }
            // `export default interface I {}` is type-only.
            DefaultDecl::TsInterfaceDecl(_) => stmts!(vec![]),
        },
        ModuleDecl::ExportDefaultExpr(expr) => {
            let val = lower_expr(&expr.expr, ctx)?;
            stmts!(vec![Statement::Export {
                name: "default".to_string(),
                value: val,
                meta: meta(&expr.span, ctx),
            }])
        }
        ModuleDecl::ExportNamed(named) => {
            if named.src.is_some() {
                for spec in &named.specifiers {
                    match spec {
                        ExportSpecifier::Namespace(_) => {
                            return Err(unsupported(
                                "a namespace re-export (`export * as ns from …`)",
                            ));
                        }
                        ExportSpecifier::Default(_) => {
                            return Err(unsupported("a default re-export (`export x from …`)"));
                        }
                        ExportSpecifier::Named(_) => {}
                    }
                }
                Err(unsupported("a module re-export (`export { … } from …`)"))
            } else {
                // One Export per named specifier — `export { a, b }` must export both.
                let mut out = Vec::new();
                for spec in &named.specifiers {
                    let ExportSpecifier::Named(ns) = spec else {
                        return Err(unsupported("this `export { … }` specifier"));
                    };
                    let name = ns
                        .exported
                        .as_ref()
                        .map(|m| m.atom().to_string())
                        .unwrap_or_else(|| ns.orig.atom().to_string());
                    let orig = ns.orig.atom().to_string();
                    out.push(Statement::Export {
                        name,
                        value: Expression::Var {
                            name: orig,
                            meta: meta(&named.span, ctx),
                        },
                        meta: meta(&named.span, ctx),
                    });
                }
                stmts!(out)
            }
        }
        ModuleDecl::ExportAll(_) => {
            Err(unsupported("a wildcard re-export (`export * from …`)"))
        }
        // `import type X = …` is type-only; a value `import x = require(…)` /
        // `import x = N.y` used to become a comment-only polyglot block.
        ModuleDecl::TsImportEquals(ts) if ts.is_type_only => stmts!(vec![]),
        ModuleDecl::TsImportEquals(_) => Err(unsupported("TypeScript `import x = …`")),
        ModuleDecl::TsExportAssignment(ts) => {
            let val = lower_expr(&ts.expr, ctx)?;
            stmts!(vec![Statement::Export {
                name: "default".to_string(),
                value: val,
                meta: meta(&ts.span, ctx),
            }])
        }
        // `export as namespace X` (UMD) only declares a global type name.
        ModuleDecl::TsNamespaceExport(_) => stmts!(vec![]),
    }
}

fn lower_stmt(stmt: &Stmt, ctx: &LowerCtx) -> anyhow::Result<Option<Statement>> {
    Ok(Some(match stmt {
        Stmt::Expr(ExprStmt { expr, span, .. }) => {
            let mut stmts = expr_to_stmts(expr, span, ctx)?;
            if stmts.len() == 1 {
                stmts.pop().unwrap()
            } else {
                Statement::If {
                    condition: Expression::BoolLiteral {
                        value: true,
                        meta: meta(span, ctx),
                    },
                    then_body: stmts,
                    else_body: None,
                    meta: meta(span, ctx),
                }
            }
        }
        Stmt::Decl(decl) => match decl {
            // A nested declaration becomes a crush function of its own, which
            // can't see the enclosing locals: `check_nested_captures` refuses
            // the ones that use them.
            Decl::Fn(fn_decl) => lower_fn_decl(fn_decl, ctx)?,
            Decl::Var(var_decl) => {
                let mut stmts = Vec::new();
                for d in &var_decl.decls {
                    stmts.extend(lower_var_declarator(d, var_decl.kind, ctx)?);
                }
                match stmts.len() {
                    0 => return Ok(None),
                    1 => stmts.into_iter().next().unwrap(),
                    // `var a = 1, b = 2;` — keep every declarator, not just the first.
                    _ => Statement::If {
                        condition: Expression::BoolLiteral {
                            value: true,
                            meta: meta(&var_decl.span, ctx),
                        },
                        then_body: stmts,
                        else_body: None,
                        meta: meta(&var_decl.span, ctx),
                    },
                }
            }
            Decl::Class(class_decl) => lower_class_decl(class_decl, ctx)?,
            // `using` disposes its value at scope exit, and only the first
            // declarator was kept.
            Decl::Using(_) => return Err(unsupported("a `using` declaration")),
            // Type-only declarations, and `declare`d (ambient) enums and
            // namespaces, have no runtime effect.
            Decl::TsInterface(_) | Decl::TsTypeAlias(_) => return Ok(None),
            Decl::TsEnum(e) if e.declare => return Ok(None),
            Decl::TsModule(m) if m.declare => return Ok(None),
            // These do create runtime values; dropping them left every later
            // use reading an uninitialised slot.
            Decl::TsEnum(_) => return Err(unsupported("a TypeScript `enum`")),
            Decl::TsModule(_) => return Err(unsupported("a TypeScript `namespace`")),
        },
        Stmt::Return(ReturnStmt { arg, span, .. }) => {
            let value = match arg {
                Some(expr) => Some(lower_expr(expr, ctx)?),
                None => None,
            };
            Statement::Return {
                value,
                meta: meta(span, ctx),
            }
        }
        Stmt::Throw(ThrowStmt { arg, span, .. }) => Statement::Throw {
            value: lower_expr(arg, ctx)?,
            meta: meta(span, ctx),
        },
        Stmt::If(IfStmt {
            test,
            cons,
            alt,
            span,
            ..
        }) => {
            let condition = lower_condition(test, ctx)?;
            let then_body = block_or_stmt_to_vec(cons, ctx)?;
            let else_body = match alt {
                Some(alt) => Some(block_or_stmt_to_vec(alt, ctx)?),
                None => None,
            };
            Statement::If {
                condition,
                then_body,
                else_body,
                meta: meta(span, ctx),
            }
        }
        Stmt::While(WhileStmt {
            test, body, span, ..
        }) => {
            let condition = lower_condition(test, ctx)?;
            let body = block_or_stmt_to_vec(body, ctx)?;
            Statement::While {
                condition: Box::new(condition),
                body,
                meta: meta(span, ctx),
            }
        }
        // `do { body } while (test)` runs the body first:
        // `while (true) { body; if (!test) break; }`, and a `continue` checks the test too.
        Stmt::DoWhile(DoWhileStmt {
            test, body, span, ..
        }) => {
            let exit_check = Statement::If {
                condition: Expression::UnaryOp {
                    operator: "!".to_string(),
                    operand: Box::new(lower_condition(test, ctx)?),
                    meta: meta(span, ctx),
                },
                then_body: vec![Statement::Break {
                    meta: meta(span, ctx),
                }],
                else_body: None,
                meta: meta(span, ctx),
            };
            let mut body = rewrite_continue(
                block_or_stmt_to_vec(body, ctx)?,
                std::slice::from_ref(&exit_check),
            );
            body.push(exit_check);
            Statement::While {
                condition: Box::new(Expression::BoolLiteral {
                    value: true,
                    meta: meta(span, ctx),
                }),
                body,
                meta: meta(span, ctx),
            }
        }
        // `for (init; test; update) body` → `init; while (test) { body; update }`.
        // It used to iterate a variable hard-coded as `i` over `make_range()`
        // (a 0..100 default), dropping `init`: loops stopped after 100
        // iterations, other names read an uninitialised slot, steps were ignored.
        Stmt::For(ForStmt {
            init,
            test,
            update,
            body,
            span,
            ..
        }) => {
            let mut out = Vec::new();
            // `for (let i ..)`: each iteration gets its own `i` (the spec's
            // CreatePerIterationEnvironment), copied before the update so
            // `i++` changes the new binding and a closure made in iteration k
            // keeps k. `__crush_rebind__` does it (only if a closure captures
            // `i`; otherwise it compiles to nothing). `var` shares one.
            let mut per_iteration = Vec::new();
            match init {
                Some(VarDeclOrExpr::VarDecl(var_decl)) => {
                    for d in &var_decl.decls {
                        out.extend(lower_var_declarator(d, var_decl.kind, ctx)?);
                    }
                    if var_decl.kind != VarDeclKind::Var {
                        per_iteration.extend(for_head_scope(var_decl));
                    }
                }
                Some(VarDeclOrExpr::Expr(e)) => out.extend(expr_to_stmts(e, span, ctx)?),
                None => {}
            }
            let mut per_iteration: Vec<String> = per_iteration.into_iter().collect();
            per_iteration.sort();
            let condition = match test {
                Some(t) => lower_condition(t, ctx)?,
                None => Expression::BoolLiteral {
                    value: true,
                    meta: meta(span, ctx),
                },
            };
            let mut update_stmts: Vec<Statement> = per_iteration
                .iter()
                .map(|name| Statement::ExprStmt {
                    expr: Expression::Call {
                        function: "__crush_rebind__".to_string(),
                        args: vec![Expression::Var {
                            name: name.clone(),
                            meta: meta(span, ctx),
                        }],
                        meta: meta(span, ctx),
                    },
                    meta: meta(span, ctx),
                })
                .collect();
            if let Some(u) = update {
                update_stmts.extend(expr_to_stmts(u, span, ctx)?);
            }
            let mut body_stmts = rewrite_continue(block_or_stmt_to_vec(body, ctx)?, &update_stmts);
            body_stmts.extend(update_stmts);
            out.push(Statement::While {
                condition: Box::new(condition),
                body: body_stmts,
                meta: meta(span, ctx),
            });
            // One statement: `if (true) { ... }` groups init and loop.
            Statement::If {
                condition: Expression::BoolLiteral {
                    value: true,
                    meta: meta(span, ctx),
                },
                then_body: out,
                else_body: None,
                meta: meta(span, ctx),
            }
        }
        // `for-in` iterates keys. It lowers to crush's `for`, which yields an
        // object's keys but an array's or string's *elements*. An object
        // literal is known to be an object; anything else gets a runtime
        // guard on its type (the `type_of` op) that refuses sequences.
        Stmt::ForIn(ForInStmt {
            left,
            right,
            body,
            span,
            ..
        }) => {
            let (variable, body) = per_iteration_head(
                for_head_to_var(left)?,
                left,
                block_or_stmt_to_vec(body, ctx)?,
                span,
                ctx,
            );
            let iterable = lower_expr(right, ctx)?;
            let sm = meta(span, ctx);
            if matches!(unparen(right), Expr::Object(_)) {
                Statement::For {
                    variable,
                    iterable: Box::new(iterable),
                    body,
                    meta: sm,
                }
            } else {
                for_in_guarded(variable, iterable, body, span.lo.0, sm)
            }
        }
        Stmt::ForOf(ForOfStmt {
            left,
            right,
            body,
            span,
            ..
        }) => {
            let (variable, body) = per_iteration_head(
                for_head_to_var(left)?,
                left,
                block_or_stmt_to_vec(body, ctx)?,
                span,
                ctx,
            );
            let iterable = lower_expr(right, ctx)?;
            Statement::For {
                variable,
                iterable: Box::new(iterable),
                body,
                meta: meta(span, ctx),
            }
        }
        Stmt::Try(box_try) => {
            let TryStmt {
                block,
                handler,
                finalizer,
                span,
                ..
            } = box_try.as_ref();
            // `finally` was dropped, so it never ran — not on return, not on throw.
            if finalizer.is_some() {
                return Err(unsupported("`try … finally`"));
            }
            let body = stmts_to_vec(&block.stmts, ctx)?;
            // `catch {}` binds nothing, but `TryCatch` stores the error
            // somewhere: a name the source can't have meant (it was `err`).
            let unbound = format!("__catch_{}", span.lo.0);
            let (error_var, handler_body) = match handler {
                Some(catch) => {
                    let var = catch
                        .param
                        .as_ref()
                        .map(pat_to_name)
                        .transpose()?
                        .unwrap_or(unbound);
                    (var, stmts_to_vec(&catch.body.stmts, ctx)?)
                }
                None => (unbound, vec![]),
            };
            Statement::TryCatch {
                body,
                error_var,
                handler: handler_body,
                meta: meta(span, ctx),
            }
        }
        // `switch`: pick the first matching case (or `default` if none
        // matches), then run every case body from there down until a
        // `break` — JS fall-through. Lowered as
        //   let __sw_start = <index>; while (true) { if (start <= 0) {..} ...; break; }
        // so `break` exits the switch. It used to build this chain and then
        // discard it, so every switch was silently skipped.
        Stmt::Switch(SwitchStmt {
            discriminant,
            cases,
            span,
            ..
        }) => {
            let sm = meta(span, ctx);
            let id = span.lo.0;
            let val = format!("__sw_val_{id}");
            let start = format!("__sw_start_{id}");
            let mut out = vec![Statement::VarDecl {
                name: val.clone(),
                value: lower_expr(discriminant, ctx)?,
                type_hint: CastType::Any,
                meta: sm.clone(),
            }];
            let int = |v: i64| Expression::IntLiteral {
                value: v,
                meta: sm.clone(),
            };
            let default_idx = cases.iter().position(|c| c.test.is_none());
            // start = first matching case index; else default; else past the end.
            let mut chain: Option<Vec<Statement>> = None;
            let fallback = vec![Statement::ExprStmt {
                expr: Expression::Call {
                    function: "__crush_assign__".to_string(),
                    args: vec![
                        Expression::Var {
                            name: start.clone(),
                            meta: sm.clone(),
                        },
                        int(default_idx.unwrap_or(cases.len()) as i64),
                    ],
                    meta: sm.clone(),
                },
                meta: sm.clone(),
            }];
            for (i, case) in cases.iter().enumerate().rev() {
                let Some(test) = &case.test else { continue };
                let assign = Statement::ExprStmt {
                    expr: Expression::Call {
                        function: "__crush_assign__".to_string(),
                        args: vec![
                            Expression::Var {
                                name: start.clone(),
                                meta: sm.clone(),
                            },
                            int(i as i64),
                        ],
                        meta: sm.clone(),
                    },
                    meta: sm.clone(),
                };
                // JS case matching is strict equality (CRUSH-290).
                chain = Some(vec![Statement::If {
                    condition: js_cap(
                        "js.strict_eq",
                        vec![
                            Expression::Var {
                                name: val.clone(),
                                meta: sm.clone(),
                            },
                            lower_expr(test, ctx)?,
                        ],
                        sm.clone(),
                    ),
                    then_body: vec![assign],
                    else_body: Some(chain.take().unwrap_or_else(|| fallback.clone())),
                    meta: sm.clone(),
                }]);
            }
            out.push(Statement::VarDecl {
                name: start.clone(),
                value: int(cases.len() as i64),
                type_hint: CastType::Any,
                meta: sm.clone(),
            });
            out.extend(chain.unwrap_or(fallback));
            let mut body = Vec::new();
            for (i, case) in cases.iter().enumerate() {
                let stmts = stmts_to_vec(&case.cons, ctx)?;
                if contains_loop_continue(&stmts) {
                    anyhow::bail!("`continue` inside a `switch` is not supported yet");
                }
                body.push(Statement::If {
                    condition: Expression::BinaryOp {
                        operator: "<=".to_string(),
                        left: Box::new(Expression::Var {
                            name: start.clone(),
                            meta: sm.clone(),
                        }),
                        right: Box::new(int(i as i64)),
                        meta: sm.clone(),
                    },
                    then_body: stmts,
                    else_body: None,
                    meta: sm.clone(),
                });
            }
            body.push(Statement::Break { meta: sm.clone() });
            out.push(Statement::While {
                condition: Box::new(Expression::BoolLiteral {
                    value: true,
                    meta: sm.clone(),
                }),
                body,
                meta: sm.clone(),
            });
            Statement::If {
                condition: Expression::BoolLiteral {
                    value: true,
                    meta: sm.clone(),
                },
                then_body: out,
                else_body: None,
                meta: sm,
            }
        }
        // A labeled jump used to lose its label and act on the innermost loop.
        Stmt::Break(BreakStmt { label: Some(_), .. }) => {
            return Err(unsupported("a labeled `break` (`break label`)"));
        }
        Stmt::Continue(ContinueStmt { label: Some(_), .. }) => {
            return Err(unsupported("a labeled `continue` (`continue label`)"));
        }
        Stmt::Break(bs) => Statement::Break {
            meta: meta(&bs.span, ctx),
        },
        Stmt::Continue(cs) => Statement::Continue {
            meta: meta(&cs.span, ctx),
        },
        Stmt::With(_) => anyhow::bail!("`with` statements are not supported"),
        // A label nothing jumps to is harmless (labeled jumps are refused
        // above), so the labeled statement is lowered as itself.
        Stmt::Labeled(LabeledStmt { body, .. }) => {
            return lower_stmt(body, ctx);
        }
        // A bare block is flattened into its parent, as statement lists do
        // (`stmts_to_vec`); `check_lexical_shadowing` refuses the inner
        // bindings that would make that unsound. Blocks at the top level of
        // the script or of a `function` declaration, and labeled blocks, used
        // to be dropped here with everything in them.
        Stmt::Block(b) => {
            let stmts = stmts_to_vec(&b.stmts, ctx)?;
            if stmts.is_empty() {
                return Ok(None);
            }
            Statement::If {
                condition: Expression::BoolLiteral {
                    value: true,
                    meta: meta(&b.span, ctx),
                },
                then_body: stmts,
                else_body: None,
                meta: meta(&b.span, ctx),
            }
        }
        Stmt::Debugger(_) | Stmt::Empty(_) => return Ok(None),
    }))
}

/// CRUSH-zorro-23: the walker gives each name one slot per function — nested
/// blocks are flattened into their parent, and an `if`/loop/`try`/`switch`
/// body shares the function's slots too. So a `let`/`const`/`class` (or a
/// `for`/`catch` binding) in a nested scope that reuses the name of an
/// enclosing binding overwrites the outer variable, and the outer code then
/// reads the inner value (`let x = 1; if (c) { let x = 2; } x` gave 2).
/// That shadowing is refused; nested bindings with fresh names, and sibling
/// scopes reusing a name, are sound and stay allowed.
///
/// `body` is one function body (or the script's top level); `params` are its
/// parameters. Nested functions are checked when their own body is lowered.
fn check_lexical_shadowing<'a>(
    body: &'a [Stmt],
    params: impl IntoIterator<Item = &'a Pat>,
) -> anyhow::Result<()> {
    check_shadowing_in(&body.iter().collect::<Vec<_>>(), params)
}

fn check_shadowing_in<'a>(
    body: &[&'a Stmt],
    params: impl IntoIterator<Item = &'a Pat>,
) -> anyhow::Result<()> {
    // The function scope: parameters, plus every `var` anywhere in the body
    // (hoisted), plus the body's own top-level declarations.
    let mut root = HashSet::new();
    for p in params {
        bound_names(p, &mut root);
    }
    for s in body {
        hoisted_vars(s, &mut root);
    }
    let mut frames = vec![root];
    shadow_list(body, &mut frames, false)
}

/// Names a binding pattern introduces.
fn bound_names(pat: &Pat, out: &mut HashSet<String>) {
    match pat {
        Pat::Ident(b) => {
            out.insert(b.id.sym.to_string());
        }
        Pat::Array(a) => a.elems.iter().flatten().for_each(|p| bound_names(p, out)),
        Pat::Object(o) => {
            for prop in &o.props {
                match prop {
                    ObjectPatProp::KeyValue(kv) => bound_names(&kv.value, out),
                    ObjectPatProp::Assign(a) => {
                        out.insert(a.key.sym.to_string());
                    }
                    ObjectPatProp::Rest(r) => bound_names(&r.arg, out),
                }
            }
        }
        Pat::Assign(a) => bound_names(&a.left, out),
        Pat::Rest(r) => bound_names(&r.arg, out),
        Pat::Expr(_) | Pat::Invalid(_) => {}
    }
}

/// `var` declarations anywhere in `s` (not inside nested functions).
fn hoisted_vars(s: &Stmt, out: &mut HashSet<String>) {
    let var_decl = |d: &VarDecl, out: &mut HashSet<String>| {
        if d.kind == VarDeclKind::Var {
            d.decls.iter().for_each(|d| bound_names(&d.name, out));
        }
    };
    match s {
        Stmt::Decl(Decl::Var(d)) => var_decl(d, out),
        Stmt::Block(b) => b.stmts.iter().for_each(|s| hoisted_vars(s, out)),
        Stmt::If(i) => {
            hoisted_vars(&i.cons, out);
            if let Some(alt) = &i.alt {
                hoisted_vars(alt, out);
            }
        }
        Stmt::While(w) => hoisted_vars(&w.body, out),
        Stmt::DoWhile(w) => hoisted_vars(&w.body, out),
        Stmt::For(f) => {
            if let Some(VarDeclOrExpr::VarDecl(d)) = &f.init {
                var_decl(d, out);
            }
            hoisted_vars(&f.body, out);
        }
        Stmt::ForIn(ForInStmt { left, body, .. }) | Stmt::ForOf(ForOfStmt { left, body, .. }) => {
            if let ForHead::VarDecl(d) = left {
                var_decl(d, out);
            }
            hoisted_vars(body, out);
        }
        Stmt::Labeled(l) => hoisted_vars(&l.body, out),
        Stmt::Try(t) => {
            t.block.stmts.iter().for_each(|s| hoisted_vars(s, out));
            if let Some(h) = &t.handler {
                h.body.stmts.iter().for_each(|s| hoisted_vars(s, out));
            }
            if let Some(f) = &t.finalizer {
                f.stmts.iter().for_each(|s| hoisted_vars(s, out));
            }
        }
        Stmt::Switch(sw) => sw
            .cases
            .iter()
            .flat_map(|c| &c.cons)
            .for_each(|s| hoisted_vars(s, out)),
        _ => {}
    }
}

/// Block-scoped names a statement list declares directly.
fn lexical_names(stmts: &[&Stmt]) -> HashSet<String> {
    let mut out = HashSet::new();
    for s in stmts {
        match s {
            Stmt::Decl(Decl::Var(d)) if d.kind != VarDeclKind::Var => {
                d.decls.iter().for_each(|d| bound_names(&d.name, &mut out));
            }
            Stmt::Decl(Decl::Class(c)) => {
                out.insert(c.ident.sym.to_string());
            }
            _ => {}
        }
    }
    out
}

/// Open a nested scope declaring `names`, refusing any that an enclosing scope
/// already binds.
fn push_scope(names: HashSet<String>, frames: &mut Vec<HashSet<String>>) -> anyhow::Result<()> {
    // The first offending name, in a stable order.
    let shadowing = names
        .iter()
        .filter(|n| frames.iter().any(|f| f.contains(*n)))
        .min();
    if let Some(name) = shadowing {
        return Err(unsupported(&format!(
            "a nested `let`/`const`/`class`/`for`/`catch` binding that shadows an outer `{name}`"
        )));
    }
    frames.push(names);
    Ok(())
}

fn shadow_list(
    stmts: &[&Stmt],
    frames: &mut Vec<HashSet<String>>,
    nested: bool,
) -> anyhow::Result<()> {
    let names = lexical_names(stmts);
    if nested {
        push_scope(names, frames)?;
    } else {
        frames.last_mut().expect("root frame").extend(names);
    }
    for s in stmts {
        shadow_stmt(s, frames)?;
    }
    if nested {
        frames.pop();
    }
    Ok(())
}

/// A loop/if body: a block is its own scope; a single statement can't
/// declare a lexical binding, but may contain nested scopes.
fn shadow_body(s: &Stmt, frames: &mut Vec<HashSet<String>>) -> anyhow::Result<()> {
    match s {
        Stmt::Block(b) => shadow_list(&b.stmts.iter().collect::<Vec<_>>(), frames, true),
        other => shadow_stmt(other, frames),
    }
}

/// A `for` head's `let`/`const` bindings (a scope around the loop body).
fn for_head_scope(d: &VarDecl) -> HashSet<String> {
    let mut names = HashSet::new();
    if d.kind != VarDeclKind::Var {
        d.decls
            .iter()
            .for_each(|d| bound_names(&d.name, &mut names));
    }
    names
}

fn shadow_stmt(s: &Stmt, frames: &mut Vec<HashSet<String>>) -> anyhow::Result<()> {
    match s {
        Stmt::Block(b) => shadow_list(&b.stmts.iter().collect::<Vec<_>>(), frames, true),
        Stmt::If(i) => {
            shadow_body(&i.cons, frames)?;
            match &i.alt {
                Some(alt) => shadow_body(alt, frames),
                None => Ok(()),
            }
        }
        Stmt::While(w) => shadow_body(&w.body, frames),
        Stmt::DoWhile(w) => shadow_body(&w.body, frames),
        Stmt::Labeled(l) => shadow_stmt(&l.body, frames),
        Stmt::For(f) => {
            let head = match &f.init {
                Some(VarDeclOrExpr::VarDecl(d)) => for_head_scope(d),
                _ => HashSet::new(),
            };
            push_scope(head, frames)?;
            shadow_body(&f.body, frames)?;
            frames.pop();
            Ok(())
        }
        Stmt::ForIn(ForInStmt { left, body, .. }) | Stmt::ForOf(ForOfStmt { left, body, .. }) => {
            let head = match left {
                ForHead::VarDecl(d) => for_head_scope(d),
                _ => HashSet::new(),
            };
            push_scope(head, frames)?;
            shadow_body(body, frames)?;
            frames.pop();
            Ok(())
        }
        Stmt::Try(t) => {
            shadow_list(&t.block.stmts.iter().collect::<Vec<_>>(), frames, true)?;
            if let Some(h) = &t.handler {
                let mut param = HashSet::new();
                if let Some(p) = &h.param {
                    bound_names(p, &mut param);
                }
                push_scope(param, frames)?;
                shadow_list(&h.body.stmts.iter().collect::<Vec<_>>(), frames, true)?;
                frames.pop();
            }
            if let Some(f) = &t.finalizer {
                shadow_list(&f.stmts.iter().collect::<Vec<_>>(), frames, true)?;
            }
            Ok(())
        }
        // All `case`s share one block scope.
        Stmt::Switch(sw) => shadow_list(
            &sw.cases.iter().flat_map(|c| &c.cons).collect::<Vec<_>>(),
            frames,
            true,
        ),
        _ => Ok(()),
    }
}

/// An expression in statement position; `a, b` becomes two statements.
fn expr_to_stmts(
    e: &Expr,
    span: &swc_common::Span,
    ctx: &LowerCtx,
) -> anyhow::Result<Vec<Statement>> {
    match unparen(e) {
        Expr::Seq(SeqExpr { exprs, .. }) => {
            let mut out = Vec::new();
            for e in exprs {
                out.extend(expr_to_stmts(e.as_ref(), span, ctx)?);
            }
            Ok(out)
        }
        // A call's value is discarded here: `xs.push(v);` stays the plain call.
        Expr::Call(CallExpr { callee, args, .. }) => Ok(vec![Statement::ExprStmt {
            expr: lower_call_expr(callee, args, ctx.meta_at(0), ctx)?,
            meta: meta(span, ctx),
        }]),
        e => Ok(vec![Statement::ExprStmt {
            expr: lower_expr(e, ctx)?,
            meta: meta(span, ctx),
        }]),
    }
}

/// `xs.push(…)` on a plain name.
fn is_push_call(callee: &Callee) -> bool {
    matches!(callee, Callee::Expr(e) if matches!(unparen(e), Expr::Member(MemberExpr {
        obj, prop: MemberProp::Ident(p), ..
    }) if p.sym.as_ref() == "push" && matches!(unparen(obj), Expr::Ident(_))))
}

fn lower_var_declarator(
    decl: &VarDeclarator,
    kind: VarDeclKind,
    ctx: &LowerCtx,
) -> anyhow::Result<Vec<Statement>> {
    // `const [a, b] = …` / `const {x} = …` used to bind a placeholder named
    // `_arr` / `_obj`, leaving a and b uninitialised.
    if !matches!(&decl.name, Pat::Ident(_)) {
        anyhow::bail!("destructuring declarations are not supported yet");
    }
    let name = pat_to_name(&decl.name)?;
    let value = match &decl.init {
        Some(init) => lower_expr(init, ctx)?,
        // `var x;` declares nothing new at run time: lowering it to `x = null`
        // reset `x` whenever it ran again (in a loop: CRUSH-250's
        // scope_var_redeclare printed `2 3` for node's `3 3`). A read before
        // any assignment now fails loudly instead of yielding `null`.
        None if kind == VarDeclKind::Var => return Ok(vec![]),
        None => Expression::NullLiteral {
            meta: meta(&decl.span, ctx),
        },
    };
    // `let` / `const` are block bindings: a fresh one each time the
    // declaration runs (CRUSH-251 step 4b, applied by the compiler); `var` is
    // one function-scoped binding.
    let mut decl_meta = meta(&decl.span, ctx);
    if kind != VarDeclKind::Var {
        decl_meta.insert("binding".to_string(), serde_json::json!("block"));
    }
    Ok(vec![Statement::VarDecl {
        name,
        value,
        type_hint: CastType::Any,
        meta: decl_meta,
    }])
}

/// `for (let x of ..)` / `for (const k in ..)` bind a fresh `x` each
/// iteration (CRUSH-251 step 4b): iterate a hidden variable and start the
/// body with a block-binding `x = hidden`, which the compiler gives a new
/// binding every time it runs. `var` heads keep one binding.
fn per_iteration_head(
    variable: String,
    head: &ForHead,
    mut body: Vec<Statement>,
    span: &swc_common::Span,
    ctx: &LowerCtx,
) -> (String, Vec<Statement>) {
    let ForHead::VarDecl(decl) = head else {
        return (variable, body);
    };
    if decl.kind == VarDeclKind::Var {
        return (variable, body);
    }
    let hidden = format!("__iter_{}_{}", span.lo.0, variable);
    let mut decl_meta = meta(span, ctx);
    decl_meta.insert("binding".to_string(), serde_json::json!("block"));
    body.insert(
        0,
        Statement::VarDecl {
            name: variable,
            value: Expression::Var {
                name: hidden.clone(),
                meta: meta(span, ctx),
            },
            type_hint: CastType::Any,
            meta: decl_meta,
        },
    );
    (hidden, body)
}

fn for_head_to_var(head: &ForHead) -> anyhow::Result<String> {
    match head {
        ForHead::VarDecl(var_decl) => match var_decl.decls.as_slice() {
            [d] => pat_to_name(&d.name),
            _ => Err(unsupported("this `for` loop head")),
        },
        ForHead::Pat(pat) => pat_to_name(pat),
        ForHead::UsingDecl(_) => Err(unsupported("a `using` declaration")),
    }
}

/// The variable a binding pattern names. Destructuring patterns used to bind
/// a placeholder (`_arr`, `_obj`, `_expr`), leaving the real names unbound.
fn pat_to_name(pat: &Pat) -> anyhow::Result<String> {
    match pat {
        Pat::Ident(binding) => Ok(binding.id.sym.to_string()),
        Pat::Array(_) | Pat::Object(_) => Err(unsupported("a destructuring pattern")),
        Pat::Assign(assign) => pat_to_name(&assign.left),
        Pat::Rest(_) => Err(unsupported("a rest element (`...x`)")),
        Pat::Expr(expr) => match unparen(expr) {
            Expr::Ident(i) => Ok(i.sym.to_string()),
            _ => Err(unsupported(
                "assigning a loop variable to a property (`for (o.x of …)`)",
            )),
        },
        Pat::Invalid(_) => anyhow::bail!("invalid pattern in source code"),
    }
}

fn block_or_stmt_to_vec(stmt: &Stmt, ctx: &LowerCtx) -> anyhow::Result<Vec<Statement>> {
    match stmt {
        Stmt::Block(block) => stmts_to_vec(&block.stmts, ctx),
        other => {
            if let Some(s) = lower_stmt(other, ctx)? {
                Ok(vec![s])
            } else {
                Ok(vec![])
            }
        }
    }
}

fn stmts_to_vec(stmts: &[Stmt], ctx: &LowerCtx) -> anyhow::Result<Vec<Statement>> {
    let mut result = Vec::new();
    for s in stmts {
        match s {
            Stmt::Block(b) => {
                result.extend(stmts_to_vec(&b.stmts, ctx)?);
            }
            _ => {
                if let Some(stmt) = lower_stmt(s, ctx)? {
                    result.push(stmt);
                }
            }
        }
    }
    Ok(result)
}

pub fn lower_expr(expr: &Expr, ctx: &LowerCtx) -> anyhow::Result<Expression> {
    let m = ctx.meta_at(0);
    match expr {
        Expr::Ident(ident) => Ok(Expression::Var {
            name: ident.sym.to_string(),
            meta: m,
        }),
        Expr::Lit(lit) => lower_lit(lit, ctx),
        Expr::Unary(UnaryExpr { op, arg, .. }) => {
            let operand = match op {
                UnaryOp::Bang => lower_condition(arg, ctx)?,
                _ => lower_expr(arg, ctx)?,
            };
            let operator = match op {
                UnaryOp::Minus => "-",
                UnaryOp::Plus => "+",
                UnaryOp::Bang => "!",
                // JS `~` is ToInt32-based; crush's is i64 (#425).
                UnaryOp::Tilde => {
                    return Err(unsupported(
                        "bitwise operator `~` (JS 32-bit semantics, #425)",
                    ));
                }
                UnaryOp::TypeOf => "typeof",
                UnaryOp::Void => "void",
                UnaryOp::Delete => "delete",
            };
            Ok(Expression::UnaryOp {
                operator: operator.to_string(),
                operand: Box::new(operand),
                meta: m,
            })
        }
        Expr::Bin(BinExpr {
            op, left, right, ..
        }) => {
            let numeric = is_js_number(left) && is_js_number(right);
            let left = lower_expr(left, ctx)?;
            let right = lower_expr(right, ctx)?;
            let operator = match op {
                BinaryOp::EqEq => "==",
                BinaryOp::NotEq => "!=",
                BinaryOp::EqEqEq => "===",
                BinaryOp::NotEqEq => "!==",
                BinaryOp::Lt => "<",
                BinaryOp::LtEq => "<=",
                BinaryOp::Gt => ">",
                BinaryOp::GtEq => ">=",
                BinaryOp::LShift => "<<",
                BinaryOp::RShift => ">>",
                BinaryOp::ZeroFillRShift => ">>>",
                BinaryOp::Add => "+",
                BinaryOp::Sub => "-",
                BinaryOp::Mul => "*",
                BinaryOp::Div => "/",
                BinaryOp::Mod => "%",
                BinaryOp::BitOr => "|",
                BinaryOp::BitXor => "^",
                BinaryOp::BitAnd => "&",
                BinaryOp::LogicalOr => "||",
                BinaryOp::LogicalAnd => "&&",
                BinaryOp::In => "in",
                BinaryOp::InstanceOf => "instanceof",
                BinaryOp::Exp => "**",
                BinaryOp::NullishCoalescing => "??",
            };
            // JS semantics as `js.*` capabilities (crush-vm js_core); crush's
            // own operators are unchanged.
            match operator {
                // JS bitwise ops work on ToInt32 (32-bit) values; crush's are
                // i64, so `(1 << 31)` or `-1 >>> 0` would come out different.
                // Refused until a JS-semantics implementation exists (#425).
                "&" | "|" | "^" | "<<" | ">>" | ">>>" => {
                    return Err(unsupported(&format!(
                        "bitwise operator `{operator}` (JS 32-bit semantics, #425)"
                    )));
                }
                "/" => return Ok(js_div(left, right, m)),
                "+" if !numeric => return Ok(js_cap("js.add", vec![left, right], m)),
                "==" => return Ok(js_cap("js.loose_eq", vec![left, right], m)),
                "!=" => {
                    return Ok(Expression::UnaryOp {
                        operator: "!".to_string(),
                        operand: Box::new(js_cap("js.loose_eq", vec![left, right], m.clone())),
                        meta: m,
                    });
                }
                "===" => return Ok(js_cap("js.strict_eq", vec![left, right], m)),
                "!==" => {
                    return Ok(Expression::UnaryOp {
                        operator: "!".to_string(),
                        operand: Box::new(js_cap("js.strict_eq", vec![left, right], m.clone())),
                        meta: m,
                    });
                }
                // The deciding operand, not a bool (`0 || 'dflt'` is 'dflt');
                // the right side runs only when the left doesn't decide.
                "||" | "&&" => {
                    let function = if operator == "||" {
                        "__crush_js_or__"
                    } else {
                        "__crush_js_and__"
                    };
                    return Ok(Expression::Call {
                        function: function.to_string(),
                        args: vec![left, right],
                        meta: m,
                    });
                }
                _ => {}
            }
            Ok(Expression::BinaryOp {
                operator: operator.to_string(),
                left: Box::new(left),
                right: Box::new(right),
                meta: m,
            })
        }
        Expr::Cond(CondExpr {
            test, cons, alt, ..
        }) => {
            let test = lower_condition(test, ctx)?;
            let cons = lower_expr(cons, ctx)?;
            let alt = lower_expr(alt, ctx)?;
            // `__crush_ternary__` is compiled lazily (jumps), so only the
            // taken branch runs. `__crush_ifexpr__` was an unknown helper:
            // crush-walk-run stubbed it to null and evaluated both branches,
            // so `n < 2 ? n : fib(n - 1) + …` recursed forever.
            Ok(Expression::Call {
                function: "__crush_ternary__".to_string(),
                args: vec![test, cons, alt],
                meta: m,
            })
        }
        // The `push` capability returns the array; JS's `push` returns the
        // new length, which is `len` of that array (CRUSH-250).
        Expr::Call(CallExpr { callee, args, .. }) if is_push_call(callee) => {
            Ok(length_of(lower_call_expr(callee, args, m.clone(), ctx)?, m))
        }
        Expr::Call(CallExpr { callee, args, .. }) => lower_call_expr(callee, args, m, ctx),
        Expr::New(NewExpr { callee, args, .. }) => {
            let callee_str = match callee.as_ref() {
                Expr::Ident(i) => i.sym.to_string(),
                // Used to become `new Object`, whatever the callee was.
                _ => {
                    return Err(unsupported(
                        "`new` on anything but a plain name (`new a.B()`)",
                    ));
                }
            };
            let mut lowered_args = Vec::new();
            if let Some(args_list) = args {
                lowered_args = lower_args(args_list, ctx)?;
            }
            Ok(Expression::Call {
                function: format!("new {}", callee_str),
                args: lowered_args,
                meta: m,
            })
        }
        Expr::Member(MemberExpr { obj, prop, .. }) => {
            let target = lower_expr(obj, ctx)?;
            match prop {
                MemberProp::Ident(ident_name) if is_length_read(ident_name.sym.as_ref(), obj) => {
                    Ok(js_length(target, m))
                }
                MemberProp::Ident(ident_name) => Ok(Expression::GetField {
                    target: Box::new(target),
                    field: ident_name.sym.to_string(),
                    meta: m,
                }),
                MemberProp::Computed(computed) => {
                    let index = lower_expr(&computed.expr, ctx)?;
                    Ok(Expression::Index {
                        target: Box::new(target),
                        index: Box::new(index),
                        meta: m,
                    })
                }
                MemberProp::PrivateName(_) => {
                    Err(unsupported("private field access (`#field`)"))
                }
            }
        }
        Expr::Array(ArrayLit { elems, .. }) => {
            let mut elements = Vec::new();
            for elem in elems {
                match elem {
                    // `[...a]` used to lose its `...` and nest `a` as one element.
                    Some(ExprOrSpread {
                        spread: Some(_), ..
                    }) => {
                        return Err(unsupported("array spread (`[...a]`)"));
                    }
                    Some(expr_or_spread) => {
                        elements.push(lower_expr(&expr_or_spread.expr, ctx)?);
                    }
                    None => {
                        elements.push(Expression::NullLiteral { meta: m.clone() });
                    }
                }
            }
            Ok(Expression::ArrayLiteral { elements, meta: m })
        }
        Expr::Object(ObjectLit { props, .. }) => {
            let mut properties = Vec::new();
            for prop in props {
                match prop {
                    PropOrSpread::Prop(box_prop) => match box_prop.as_ref() {
                        Prop::KeyValue(kv) => {
                            let key = prop_name_to_string(&kv.key)?;
                            let val = lower_expr(&kv.value, ctx)?;
                            properties.push((key, val));
                        }
                        Prop::Shorthand(ident) => {
                            let key = ident.sym.to_string();
                            properties.push((
                                key,
                                Expression::Var {
                                    name: ident.sym.to_string(),
                                    meta: m.clone(),
                                },
                            ));
                        }
                        Prop::Method(method) => {
                            let key = prop_name_to_string(&method.key)?;
                            check_function(&method.function)?;
                            let params =
                                lower_params(method.function.params.iter().map(|p| &p.pat))?;
                            let body = match &method.function.body {
                                Some(b) => stmts_to_vec(&b.stmts, ctx)?,
                                None => vec![],
                            };
                            properties.push((
                                key,
                                Expression::Lambda {
                                    params,
                                    body,
                                    meta: m.clone(),
                                },
                            ));
                        }
                        // A getter was stored as a plain function (reading the
                        // property gave the function, not its result), and a
                        // setter's body was thrown away.
                        Prop::Getter(_) => return Err(unsupported("an object getter (`get x()`)")),
                        Prop::Setter(_) => {
                            return Err(unsupported("an object setter (`set x(v)`)"));
                        }
                        // `{a = 1}` is only valid as a destructuring pattern.
                        Prop::Assign(_) => {
                            return Err(unsupported("a shorthand default (`{a = 1}`)"));
                        }
                    },
                    // Used to be dropped: `{...a, y: 2}` had no `a` fields.
                    PropOrSpread::Spread(_) => return Err(unsupported("object spread (`{...o}`)")),
                }
            }
            Ok(Expression::ObjectLiteral {
                properties,
                meta: m,
            })
        }
        Expr::Arrow(ArrowExpr {
            params,
            body,
            is_async,
            ..
        }) => {
            if *is_async {
                return Err(unsupported("an `async` arrow function"));
            }
            let lowered_params = lower_params(params)?;
            let body = match body.as_ref() {
                BlockStmtOrExpr::BlockStmt(block) => {
                    check_lexical_shadowing(&block.stmts, params)?;
                    stmts_to_vec(&block.stmts, ctx)?
                }
                BlockStmtOrExpr::Expr(expr) => {
                    vec![Statement::Return {
                        value: Some(lower_expr(expr, ctx)?),
                        meta: m.clone(),
                    }]
                }
            };
            Ok(Expression::Lambda {
                params: lowered_params,
                body,
                meta: m,
            })
        }
        Expr::Fn(FnExpr {
            ident: _, function, ..
        }) => {
            if function.is_async {
                return Err(unsupported("an `async` function expression"));
            }
            check_function(function)?;
            let params = lower_params(function.params.iter().map(|p| &p.pat))?;
            let body = match &function.body {
                Some(b) => stmts_to_vec(&b.stmts, ctx)?,
                None => vec![],
            };
            Ok(Expression::Lambda {
                params,
                body,
                meta: m,
            })
        }
        Expr::Assign(AssignExpr {
            op, left, right, ..
        }) => {
            let right = lower_expr(right, ctx)?;
            // Where the value goes: a variable, or an object field / array slot.
            // `o.n = v` used to assign a variable literally named "o.n".
            enum Target {
                Var(String),
                Slot(Expression, Expression),
            }
            let target = match left {
                AssignTarget::Simple(SimpleAssignTarget::Member(member)) => {
                    // `a[i++] += 1` reads and writes the slot, and the target
                    // is lowered into both: it ran `i++` twice.
                    if *op != AssignOp::Assign && !is_repeatable_member(member) {
                        return Err(unsupported(
                            "a compound assignment whose target has a side effect (`a[i++] += 1`)",
                        ));
                    }
                    let obj = lower_expr(&member.obj, ctx)?;
                    let key = match &member.prop {
                        MemberProp::Ident(i) => Expression::StringLiteral {
                            value: i.sym.to_string(),
                            meta: m.clone(),
                        },
                        MemberProp::Computed(c) => lower_expr(&c.expr, ctx)?,
                        MemberProp::PrivateName(_) => {
                            anyhow::bail!("assignment to a private field is not supported yet")
                        }
                    };
                    Target::Slot(obj, key)
                }
                AssignTarget::Simple(simple) => match simple_assign_target_ident(simple) {
                    Some(name) => Target::Var(name),
                    None => anyhow::bail!("this assignment target is not supported yet"),
                },
                AssignTarget::Pat(_) => {
                    anyhow::bail!("destructuring assignment is not supported yet")
                }
            };
            let current = || match &target {
                Target::Var(name) => Expression::Var {
                    name: name.clone(),
                    meta: m.clone(),
                },
                Target::Slot(obj, key) => Expression::Index {
                    target: Box::new(obj.clone()),
                    index: Box::new(key.clone()),
                    meta: m.clone(),
                },
            };
            let value = match op {
                AssignOp::Assign => right,
                AssignOp::AndAssign | AssignOp::OrAssign | AssignOp::NullishAssign => {
                    anyhow::bail!("logical assignment (`&&=`, `||=`, `??=`) is not supported yet")
                }
                AssignOp::LShiftAssign
                | AssignOp::RShiftAssign
                | AssignOp::ZeroFillRShiftAssign
                | AssignOp::BitOrAssign
                | AssignOp::BitXorAssign
                | AssignOp::BitAndAssign => {
                    return Err(unsupported(
                        "bitwise compound assignment (JS 32-bit semantics, #425)",
                    ));
                }
                AssignOp::DivAssign => js_div(current(), right, m.clone()),
                AssignOp::AddAssign => js_cap("js.add", vec![current(), right], m.clone()),
                _ => Expression::BinaryOp {
                    operator: match op {
                        AssignOp::AddAssign => "+",
                        AssignOp::SubAssign => "-",
                        AssignOp::MulAssign => "*",
                        AssignOp::DivAssign => "/",
                        AssignOp::ModAssign => "%",
                        AssignOp::LShiftAssign => "<<",
                        AssignOp::RShiftAssign => ">>",
                        AssignOp::ZeroFillRShiftAssign => ">>>",
                        AssignOp::BitOrAssign => "|",
                        AssignOp::BitXorAssign => "^",
                        AssignOp::BitAndAssign => "&",
                        AssignOp::ExpAssign => "**",
                        _ => unreachable!(),
                    }
                    .to_string(),
                    left: Box::new(current()),
                    right: Box::new(right),
                    meta: m.clone(),
                },
            };
            Ok(match target {
                Target::Var(name) => Expression::Call {
                    function: "__crush_assign__".to_string(),
                    args: vec![
                        Expression::Var {
                            name,
                            meta: m.clone(),
                        },
                        value,
                    ],
                    meta: m,
                },
                Target::Slot(obj, key) => Expression::Call {
                    function: "__crush_setindex__".to_string(),
                    args: vec![obj, key, value],
                    meta: m,
                },
            })
        }
        // `(a, b)` in value position: only the last value survives. Statement
        // positions are split by `expr_to_stmts`; here a side-effecting
        // earlier part would be silently lost, so refuse it.
        Expr::Seq(SeqExpr { exprs, .. }) => {
            let mut last = Expression::NullLiteral { meta: m.clone() };
            for (i, e) in exprs.iter().enumerate() {
                if i + 1 < exprs.len()
                    && matches!(
                        unparen(e),
                        Expr::Assign(_)
                            | Expr::Update(_)
                            | Expr::Call(_)
                            | Expr::New(_)
                            | Expr::Await(_)
                    )
                {
                    anyhow::bail!(
                        "comma expression with side effects in value position is not supported"
                    );
                }
                last = lower_expr(e, ctx)?;
            }
            Ok(last)
        }
        Expr::Tpl(Tpl { exprs, quasis, .. }) => {
            // The cooked text (`\n` is a newline), and each `${…}` through JS
            // ToString (`${1.5 * 4}` is `6`) via js.add onto the string so far.
            let mut result = Expression::StringLiteral {
                value: quasis
                    .first()
                    .map(tpl_cooked)
                    .transpose()?
                    .unwrap_or_default(),
                meta: m.clone(),
            };
            for (i, expr) in exprs.iter().enumerate() {
                let expr = lower_expr(expr, ctx)?;
                result = js_cap("js.add", vec![result, expr], m.clone());
                if let Some(quasi) = quasis.get(i + 1) {
                    let text = tpl_cooked(quasi)?;
                    if !text.is_empty() {
                        let text = Expression::StringLiteral {
                            value: text,
                            meta: m.clone(),
                        };
                        result = js_cap("js.add", vec![result, text], m.clone());
                    }
                }
            }
            Ok(result)
        }
        // A tag receives the strings as one array (plus `.raw`), then the
        // values; this passed every string as its own argument.
        Expr::TaggedTpl(_) => Err(unsupported("a tagged template literal (tag`…`)")),
        Expr::Await(AwaitExpr { arg, .. }) => {
            let arg = lower_expr(arg, ctx)?;
            Ok(Expression::Await {
                expression: Box::new(arg),
                meta: m,
            })
        }
        // `yield x` used to evaluate to `x`. Generator functions are refused
        // in `check_function`; this catches any `yield` that gets here anyway.
        Expr::Yield(_) => Err(unsupported("`yield`")),
        Expr::Update(UpdateExpr {
            op, arg, prefix, ..
        }) => {
            let name = match unparen(arg) {
                Expr::Ident(i) => i.sym.to_string(),
                // Used to update a variable named `_expr`.
                _ => return Err(unsupported("`++`/`--` on a property or element")),
            };
            let fname = match (op, prefix) {
                (UpdateOp::PlusPlus, true) => "__crush_pre_inc__",
                (UpdateOp::MinusMinus, true) => "__crush_pre_dec__",
                (UpdateOp::PlusPlus, false) => "__crush_post_inc__",
                (UpdateOp::MinusMinus, false) => "__crush_post_dec__",
            };
            Ok(Expression::Call {
                function: fname.to_string(),
                args: vec![Expression::Var {
                    name,
                    meta: m.clone(),
                }],
                meta: m,
            })
        }
        // There is no `super` binding; this read a variable named `super`.
        Expr::SuperProp(_) => Err(unsupported("`super.x`")),
        Expr::This(ThisExpr { .. }) => Ok(Expression::Var {
            name: "this".to_string(),
            meta: m,
        }),
        // Both `import.meta` and `new.target` read a variable named `import.meta`.
        Expr::MetaProp(_) => Err(unsupported("`import.meta` / `new.target`")),
        Expr::PrivateName(_) => Err(unsupported("private field access (`#field`)")),
        Expr::Paren(ParenExpr { expr, .. }) => lower_expr(expr, ctx),
        Expr::TsTypeAssertion(TsTypeAssertion { expr, .. }) => lower_expr(expr, ctx),
        Expr::TsAs(TsAsExpr { expr, .. }) => lower_expr(expr, ctx),
        Expr::TsNonNull(TsNonNullExpr { expr, .. }) => lower_expr(expr, ctx),
        Expr::TsSatisfies(TsSatisfiesExpr { expr, .. }) => lower_expr(expr, ctx),
        Expr::TsConstAssertion(TsConstAssertion { expr, .. }) => lower_expr(expr, ctx),
        Expr::TsInstantiation(TsInstantiation { expr, .. }) => lower_expr(expr, ctx),
        Expr::OptChain(OptChainExpr { base, optional, .. }) => {
            if !*optional {
                // Non-shorting tail of an optional chain (`a?.b.c` or `a?.b()`):
                // short-circuiting the tail when the inner `?.` yielded `null`
                // requires propagating the short-circuit across the chain.
                return Err(unsupported(
                    "chained member/call after `?.` (`a?.b.c` / `a?.b()`)",
                ));
            }
            fn is_pure_opt_receiver(e: &Expr) -> bool {
                match e {
                    Expr::Ident(_) | Expr::Lit(_) | Expr::This(_) => true,
                    Expr::Paren(p) => is_pure_opt_receiver(&p.expr),
                    Expr::Member(m) => {
                        is_pure_opt_receiver(&m.obj)
                            && match &m.prop {
                                MemberProp::Ident(_) => true,
                                MemberProp::Computed(c) => is_pure_opt_receiver(&c.expr),
                                MemberProp::PrivateName(_) => false,
                            }
                    }
                    Expr::OptChain(o) => match o.base.as_ref() {
                        OptChainBase::Member(m) => {
                            is_pure_opt_receiver(&m.obj)
                                && match &m.prop {
                                    MemberProp::Ident(_) => true,
                                    MemberProp::Computed(c) => is_pure_opt_receiver(&c.expr),
                                    MemberProp::PrivateName(_) => false,
                                }
                        }
                        OptChainBase::Call(_) => false,
                    },
                    _ => false,
                }
            }
            match base.as_ref() {
                OptChainBase::Member(member) => {
                    // An object literal is never null, so its `?.` needs no
                    // test (and the literal is evaluated once) (#714).
                    let never_null = matches!(unparen(&member.obj), Expr::Object(_));
                    if !never_null && !is_pure_opt_receiver(&member.obj) {
                        return Err(unsupported(
                            "optional chaining through a complex/side-effecting expression",
                        ));
                    }
                    let target = lower_expr(&member.obj, ctx)?;
                    // A binding initialised to `null` keeps that static type, and
                    // the checker refuses a field read on it even in the branch
                    // that never runs for null. `[x][0]` is the same value,
                    // typed `any` (#714).
                    let receiver = match unparen(&member.obj) {
                        Expr::Ident(_) | Expr::Lit(Lit::Null(_)) => Expression::Index {
                            target: Box::new(Expression::ArrayLiteral {
                                elements: vec![target.clone()],
                                meta: m.clone(),
                            }),
                            index: Box::new(Expression::IntLiteral {
                                value: 0,
                                meta: m.clone(),
                            }),
                            meta: m.clone(),
                        },
                        _ => target.clone(),
                    };
                    let access = match &member.prop {
                        MemberProp::Ident(i) if is_length_read(i.sym.as_ref(), &member.obj) => {
                            js_length(receiver.clone(), m.clone())
                        }
                        MemberProp::Ident(i) => Expression::GetField {
                            target: Box::new(receiver.clone()),
                            field: i.sym.to_string(),
                            meta: m.clone(),
                        },
                        MemberProp::Computed(c) => {
                            let index = lower_expr(&c.expr, ctx)?;
                            Expression::Index {
                                target: Box::new(receiver.clone()),
                                index: Box::new(index),
                                meta: m.clone(),
                            }
                        }
                        MemberProp::PrivateName(_) => {
                            return Err(unsupported("private field access (`#field`)"));
                        }
                    };
                    if never_null {
                        return Ok(access);
                    }
                    // The same test a written `x == null` lowers to: it takes a
                    // receiver of any type, where `==` is type-checked (#714).
                    let is_null = js_cap(
                        "js.loose_eq",
                        vec![target, Expression::NullLiteral { meta: m.clone() }],
                        m.clone(),
                    );
                    Ok(Expression::Call {
                        function: "__crush_ternary__".to_string(),
                        args: vec![is_null, Expression::NullLiteral { meta: m.clone() }, access],
                        meta: m,
                    })
                }
                OptChainBase::Call(call) => {
                    if !is_pure_opt_receiver(&call.callee) {
                        return Err(unsupported(
                            "optional call through a complex/side-effecting callee",
                        ));
                    }
                    let target = lower_expr(&call.callee, ctx)?;
                    let callee = Callee::Expr(call.callee.clone());
                    let call_expr = lower_call_expr(&callee, &call.args, m.clone(), ctx)?;
                    // The same test a written `x == null` lowers to: it takes a
                    // receiver of any type, where `==` is type-checked (#714).
                    let is_null = js_cap(
                        "js.loose_eq",
                        vec![target, Expression::NullLiteral { meta: m.clone() }],
                        m.clone(),
                    );
                    Ok(Expression::Call {
                        function: "__crush_ternary__".to_string(),
                        args: vec![
                            is_null,
                            Expression::NullLiteral { meta: m.clone() },
                            call_expr,
                        ],
                        meta: m,
                    })
                }
            }
        }
        // Same lowering (and the same refusals) as a class declaration; it
        // used to keep only the methods and drop every other member.
        Expr::Class(ClassExpr { class, .. }) => lower_class(class, ctx),
        // Used to become a call to an undefined `__crush_jsx__`.
        Expr::JSXElement(_)
        | Expr::JSXFragment(_)
        | Expr::JSXMember(_)
        | Expr::JSXNamespacedName(_)
        | Expr::JSXEmpty(_) => Err(unsupported("JSX")),
        Expr::Invalid(_) => {
            anyhow::bail!("invalid expression in source code")
        }
    }
}

/// Map a JS-side `Math.*` name to the `math.*` builtin name every consumer
/// actually dispatches on (CRUSH-65).
///
/// The JS spelling is capitalized (`Math.floor`); `crush-frontend`'s builtin
/// table and `crush-lang-sdk`'s host caps are both lowercase (`math.floor`).
/// Passing the JS spelling straight through matched no arm at all and fell into
/// the generic dotted method-call path, which produced a **wrong number with no
/// error** — `docs/benchmarks/compute.js` printed 165 instead of 465.
///
/// This is the same translate-at-lowering-time shape `Array.isArray` →
/// `is_array` and `JSON.parse` → `json_parse` already use in `lower_call_expr`.
fn math_builtin(js_name: &str) -> String {
    debug_assert!(js_name.starts_with("Math."));
    format!("math.{}", &js_name["Math.".len()..])
}

fn lower_call_expr(
    callee: &Callee,
    args: &[ExprOrSpread],
    m: HashMap<String, serde_json::Value>,
    ctx: &LowerCtx,
) -> anyhow::Result<Expression> {
    let lowered_args = lower_args(args, ctx)?;

    match callee {
        Callee::Expr(callee_expr) => {
            let expr = callee_expr.as_ref();
            // The callee is lowered to a name. Anything that has no name used to
            // become a placeholder (`_expr.m`, `o.[]`, `__crush_call__`).
            let func_name = match expr {
                Expr::Ident(ident) => ident.sym.to_string(),
                Expr::Member(MemberExpr { obj, prop, .. }) => {
                    let obj_str = match obj.as_ref() {
                        Expr::Ident(i) => i.sym.to_string(),
                        _ => {
                            return Err(unsupported(
                                "calling a method on anything but a plain name (`a.b.m()`, `\"s\".m()`, `f().m()`)",
                            ));
                        }
                    };
                    let prop_str = match prop {
                        MemberProp::Ident(i) => i.sym.to_string(),
                        MemberProp::Computed(_) => {
                            return Err(unsupported("a computed method call (`o[k]()`)"));
                        }
                        MemberProp::PrivateName(pn) => format!("#{}", pn.name),
                    };
                    format!("{}.{}", obj_str, prop_str)
                }
                _ => {
                    return Err(unsupported(
                        "calling an expression that isn't a plain name (`(function () {…})()`, `f()()`)",
                    ));
                }
            };

            // Node writes these to stderr; the crush VM has no stderr print
            // capability, and stdout would interleave them with real output.
            if matches!(func_name.as_str(), "console.error" | "console.warn") {
                return Err(unsupported(
                    "`console.error` / `console.warn` (stderr output)",
                ));
            }

            match func_name.as_str() {
                // Node separates console.log arguments with a space; io.print
                // concatenates, so `console.log(a, b)` printed `ab`.
                "console.log" | "console.info" | "console.warn" | "console.error" => {
                    // The line node prints: js.format (node's util.format —
                    // strings as-is, numbers `6` / `1e+21`, arrays and objects
                    // like util.inspect, space-separated).
                    Ok(Expression::CapabilityCall {
                        name: "io.print".to_string(),
                        args: vec![js_cap("js.format", lowered_args, m.clone())],
                        meta: m,
                    })
                }
                "fetch" => Ok(Expression::CapabilityCall {
                    name: "net.http_get".to_string(),
                    args: lowered_args,
                    meta: m,
                }),
                "xip.invoke" => Ok(Expression::CapabilityCall {
                    name: "xip.invoke".to_string(),
                    args: lowered_args,
                    meta: m,
                }),
                "parseInt" | "parseFloat" | "Number" | "String" | "Boolean" | "Array"
                | "Object" => Ok(Expression::Call {
                    function: func_name,
                    args: lowered_args,
                    meta: m,
                }),
                "Array.isArray" => Ok(Expression::Call {
                    function: "is_array".to_string(),
                    args: lowered_args,
                    meta: m,
                }),
                // CRUSH-65: lower to the lowercase `math.*` name as a CAPABILITY
                // call — the same shape `fetch` → `net.http_get` uses above.
                //
                // Not a plain `Expression::Call`: crush-frontend's semantic pass
                // (semantics.rs:412-418) resolves a Call's name against
                // user-defined functions and variables only — it has no builtin
                // registry — so ANY dotted name is rejected as "Undefined function"
                // before the compiler's `math.floor`/`math.pow` opcode arms
                // (compiler.rs:1416+) are ever consulted. Those arms are
                // unreachable from this path; the capability route is the one that
                // actually executes. All eleven names below are registered host caps
                // (crush-lang-sdk/src/stdlib.rs), so callers need the `stdlib` caps
                // granted. `sin`/`cos`/`tan` added in CRUSH-69 — they were absent
                // from CRUSH-65's producer list and still silently miscompiled.
                "Math.abs" | "Math.floor" | "Math.ceil" | "Math.round" | "Math.sqrt"
                | "Math.pow" | "Math.min" | "Math.max" | "Math.sin" | "Math.cos" | "Math.tan" => {
                    Ok(Expression::CapabilityCall {
                        name: math_builtin(&func_name),
                        args: lowered_args,
                        meta: m,
                    })
                }
                "Math.random" => Ok(Expression::CapabilityCall {
                    name: "math.random".to_string(),
                    args: lowered_args,
                    meta: m,
                }),
                "JSON.parse" => Ok(Expression::Call {
                    function: "json_parse".to_string(),
                    args: lowered_args,
                    meta: m,
                }),
                "JSON.stringify" => Ok(Expression::Call {
                    function: "json_stringify".to_string(),
                    args: lowered_args,
                    meta: m,
                }),
                // The `push` capability appends one value: `xs.push(a, b)`
                // appended only `a` (silently wrong). The boa lowering
                // expands it (CRUSH-250).
                name if name.ends_with(".push") && lowered_args.len() != 1 => Err(unsupported(
                    &format!("`.push()` with {} arguments", lowered_args.len()),
                )),
                _ => Ok(Expression::Call {
                    function: func_name,
                    args: lowered_args,
                    meta: m,
                }),
            }
        }
        Callee::Super(_) => Err(unsupported("`super(…)`")),
        Callee::Import(_) => Err(unsupported("dynamic `import(…)`")),
    }
}

/// Call / `new` arguments. A spread argument used to lose its `...` and be
/// passed as a single value.
fn lower_args(args: &[ExprOrSpread], ctx: &LowerCtx) -> anyhow::Result<Vec<Expression>> {
    args.iter()
        .map(|a| {
            if a.spread.is_some() {
                return Err(unsupported("a spread argument (`f(...args)`)"));
            }
            lower_expr(&a.expr, ctx)
        })
        .collect()
}

fn lower_lit(lit: &Lit, ctx: &LowerCtx) -> anyhow::Result<Expression> {
    let m = ctx.meta_at(0);
    match lit {
        Lit::Str(s) => Ok(Expression::StringLiteral {
            value: wtf8_str(&s.value).to_string(),
            meta: m,
        }),
        Lit::Num(n) => {
            if n.value.fract() == 0.0 && n.value.abs() <= (i64::MAX as f64) {
                Ok(Expression::IntLiteral {
                    value: n.value as i64,
                    meta: m,
                })
            } else {
                Ok(Expression::FloatLiteral {
                    value: n.value,
                    meta: m,
                })
            }
        }
        Lit::Bool(b) => Ok(Expression::BoolLiteral {
            value: b.value,
            meta: m,
        }),
        Lit::Null(_) => Ok(Expression::NullLiteral { meta: m }),
        // Both used to become calls to functions nothing defines.
        Lit::Regex(_) => Err(unsupported("a regular expression literal")),
        Lit::BigInt(_) => Err(unsupported("a BigInt literal (`1n`)")),
        Lit::JSXText(jsx_text) => Ok(Expression::StringLiteral {
            value: jsx_text.value.to_string(),
            meta: m,
        }),
    }
}

/// The variable a simple assignment target names, looking through parens and
/// TS wrappers; `None` for anything that isn't a plain identifier.
/// Whether evaluating `e` twice gives the same value and no extra effect.
fn is_repeatable(e: &Expr) -> bool {
    match e {
        Expr::Ident(_) | Expr::Lit(_) | Expr::This(_) => true,
        Expr::Paren(p) => is_repeatable(&p.expr),
        Expr::Unary(u) => u.op != UnaryOp::Delete && is_repeatable(&u.arg),
        Expr::Bin(b) => is_repeatable(&b.left) && is_repeatable(&b.right),
        Expr::Cond(c) => is_repeatable(&c.test) && is_repeatable(&c.cons) && is_repeatable(&c.alt),
        Expr::Tpl(t) => t.exprs.iter().all(|e| is_repeatable(e)),
        Expr::Member(m) => is_repeatable_member(m),
        Expr::TsAs(t) => is_repeatable(&t.expr),
        Expr::TsNonNull(t) => is_repeatable(&t.expr),
        _ => false,
    }
}

fn is_repeatable_member(m: &MemberExpr) -> bool {
    is_repeatable(&m.obj)
        && match &m.prop {
            MemberProp::Ident(_) | MemberProp::PrivateName(_) => true,
            MemberProp::Computed(c) => is_repeatable(&c.expr),
        }
}

fn simple_assign_target_ident(target: &SimpleAssignTarget) -> Option<String> {
    let inner = match target {
        SimpleAssignTarget::Ident(binding) => return Some(binding.id.sym.to_string()),
        SimpleAssignTarget::Paren(p) => &p.expr,
        SimpleAssignTarget::TsAs(t) => &t.expr,
        SimpleAssignTarget::TsNonNull(t) => &t.expr,
        SimpleAssignTarget::TsSatisfies(t) => &t.expr,
        _ => return None,
    };
    match unparen(inner) {
        Expr::Ident(i) => Some(i.sym.to_string()),
        _ => None,
    }
}

fn prop_name_to_string(key: &PropName) -> anyhow::Result<String> {
    Ok(match key {
        PropName::Ident(ident_name) => ident_name.sym.to_string(),
        PropName::Str(s) => wtf8_str(&s.value).to_string(),
        PropName::Num(n) => n.value.to_string(),
        // Every computed key used to become the literal key "[]".
        PropName::Computed(_) => return Err(unsupported("a computed property key (`[k]: v`)")),
        PropName::BigInt(bi) => bi.value.to_string(),
    })
}

/// CRUSH-260: `x.length` reads a string's or array's length, so it lowers to
/// `js.length` (every engine with the `js.*` runtime, incl. AOT) instead of a
/// field read, which yielded `null`. An object *literal* keeps the field read
/// (`({length: 3}).length`); a plain object in a variable with its own
/// `length` key isn't distinguishable here and gets a type error.
/// Strings measure in UTF-16 code units, as in JS (CRUSH-748).
fn is_length_read(field: &str, obj: &Expr) -> bool {
    field == "length" && !matches!(unparen(obj), Expr::Object(_))
}

/// `e` as the condition of an `if`, a loop, `?:` or `!`.
fn lower_condition(e: &Expr, ctx: &LowerCtx) -> anyhow::Result<Expression> {
    Ok(js_condition(
        lower_expr(e, ctx)?,
        is_js_bool(e),
        ctx.meta_at(0),
    ))
}

/// Whether JS evaluates `e` to a boolean whatever the variables hold: a
/// comparison, `!`, a boolean literal, and `&&` / `||` / `?:` between those.
fn is_js_bool(e: &Expr) -> bool {
    match unparen(e) {
        Expr::Lit(Lit::Bool(_)) => true,
        Expr::Unary(UnaryExpr { op, .. }) => *op == UnaryOp::Bang,
        Expr::Bin(BinExpr {
            op, left, right, ..
        }) => match op {
            BinaryOp::EqEq
            | BinaryOp::NotEq
            | BinaryOp::EqEqEq
            | BinaryOp::NotEqEq
            | BinaryOp::Lt
            | BinaryOp::LtEq
            | BinaryOp::Gt
            | BinaryOp::GtEq
            | BinaryOp::In
            | BinaryOp::InstanceOf => true,
            BinaryOp::LogicalAnd | BinaryOp::LogicalOr => is_js_bool(left) && is_js_bool(right),
            _ => false,
        },
        Expr::Cond(CondExpr { cons, alt, .. }) => is_js_bool(cons) && is_js_bool(alt),
        _ => false,
    }
}

/// Whether JS evaluates `e` to a number whatever the variables hold: number
/// literals and arithmetic on them. Such a `+` stays crush's numeric `+`;
/// any other `+` may involve a string and goes through `js.add`.
fn is_js_number(e: &Expr) -> bool {
    match unparen(e) {
        Expr::Lit(Lit::Num(_)) => true,
        Expr::Unary(UnaryExpr {
            op: UnaryOp::Minus,
            arg,
            ..
        }) => is_js_number(arg),
        Expr::Bin(BinExpr {
            op, left, right, ..
        }) => {
            matches!(
                op,
                BinaryOp::Add
                    | BinaryOp::Sub
                    | BinaryOp::Mul
                    | BinaryOp::Div
                    | BinaryOp::Mod
                    | BinaryOp::Exp
            ) && is_js_number(left)
                && is_js_number(right)
        }
        _ => false,
    }
}

/// A template literal part's cooked text (escapes applied).
fn tpl_cooked(q: &TplElement) -> anyhow::Result<String> {
    match &q.cooked {
        Some(text) => match text.as_str() {
            Some(text) => Ok(text.to_string()),
            None => anyhow::bail!(
                "a template literal with a lone surrogate escape is not supported yet"
            ),
        },
        None => anyhow::bail!("invalid escape sequence in template literal `{}`", q.raw),
    }
}

fn unparen(e: &Expr) -> &Expr {
    match e {
        Expr::Paren(ParenExpr { expr, .. }) => unparen(expr),
        other => other,
    }
}
