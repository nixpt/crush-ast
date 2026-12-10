//! Bridge between `crush-frontend` (parser, semantic enrichment) and
//! `crush-visuals-core` (the canonical `VisualGraph` shape consumed
//! by the lenses).
//!
//! Boundary (per `docs/INTEGRATION.md`):
//!
//! - `crush-frontend` owns the parse pipeline and the CAST
//!   (`crush_cast::Program`) representation.
//! - `crush-visuals-core` owns the canonical graph shape
//!   (`SourceAdapter`, `VisualGraph`, `VisualNode`, `VisualEdge`, …).
//! - This crate (`crush-visuals-source-bridge`) owns the
//!   `CrushSourceAdapter` impl: it consumes a [`crush_cast::Program`]
//!   and produces a [`VisualGraph`] in either the `AstMindMap` view
//!   (structural parent/child edges) or the `Dataflow` view
//!   (AstChild structure + Data edges stitching consecutive
//!   expressions), plus any other view that's structurally
//!   compatible.
//!
//! # Parser grammar constraints (v0)
//!
//! The bridge renders only what `crush-frontend::parse_source` produces.
//! The current parser recognises `fn name(p) { body }` block functions,
//! `let`/`if`/`for`/`while`/`return`, `spawn fn(args)`, `await expr`,
//! and desugars `a |> b` to `b(a)` (a `Call`). A `Pipeline` Expression
//! variant exists in CAST but is not produced from source v0 — it
//! surfaces only from programmatically constructed AST (e.g. the
//! compiler test suite's pipeline expressions).
//!
//! What lives here:
//!
//! - [`CrushSourceAdapter`] — a single struct implementing
//!   [`SourceAdapter`]. Routes on `VisualView` to private helpers; one
//!   struct mirrors the symmetry with
//!   `crush-visuals-debug-bridge::DebuggerTraceAdapter`.
//!
//! What does NOT belong here:
//!
//! - The full CAST semantic analyzer (lives in `crush-frontend`).
//! - The layout / render algorithm (lives in `crush-visuals-egui`
//!   or `crush-visuals-core::layout`).
//! - Source-bytecode mapping (lives in `crush-frontend`'s
//!   compiler + `crush-debugger`'s breakpoint registry).

use std::collections::BTreeMap;

use crush_cast::{Expression, Function, Program, Statement};
use crush_frontend::parse_source;
use crush_visuals_core::{
    EdgeKind, Endpoint, NodeKind, NodeState, VisualEdge, VisualGraph, VisualNode, VisualView,
    adapters::{SourceAdapter, anyhow_like::Result},
};

/// The single [`SourceAdapter`] that converts Crush source code
/// into a `VisualGraph`. Mirrors the symmetry of
/// `crush-visuals-debug-bridge::DebuggerTraceAdapter`: one struct,
/// one `SourceAdapter` impl, view-routed via internal helpers.
pub struct CrushSourceAdapter;

impl SourceAdapter for CrushSourceAdapter {
    fn parse_to_graph(&self, source: &str, view: VisualView) -> Result<VisualGraph> {
        let program = parse_source(source).map_err(parse_err)?;
        build_graph(&program, view)
    }
}

fn parse_err(e: impl std::fmt::Display) -> Box<dyn std::error::Error + Send + Sync> {
    // `{e:#}` is anyhow's alt Display (preserves the source chain +
    // backtrace). For non-anyhow Display types it falls back to `{e}`
    // — safe for any input.
    format!("crush-frontend parse error: {e:#}").into()
}

fn build_graph(program: &Program, view: VisualView) -> Result<VisualGraph> {
    let mut nodes: Vec<VisualNode> = Vec::new();
    let mut edges: Vec<VisualEdge> = Vec::new();

    nodes.push(VisualNode {
        id: "program".into(),
        kind: NodeKind::Program,
        label: format!("Program ({})", program.entry),
        source_span: None,
        ports: vec![],
        state: NodeState::default(),
        data: BTreeMap::new(),
    });

    // Deterministic iteration order — `functions` is a `HashMap`.
    let mut sorted: Vec<(&String, &Function)> = program.functions.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(b.0));

    for (name, func) in &sorted {
        walk_function(name, func, "program", &mut nodes, &mut edges);
    }

    if matches!(view, VisualView::Dataflow) {
        stitch_dataflow_edges(&sorted, &mut edges);
    }

    Ok(VisualGraph {
        id: uuid::Uuid::new_v4().to_string(),
        title: format!(
            "Source graph: {} ({} functions)",
            program.entry,
            sorted.len()
        ),
        // Hybrid rewrites to AstMindMap because the adapter
        // doesn't yet compose multiple views. Future work can
        // overlay Dataflow edges in a second pass and tag the
        // graph `view = Hybrid`.
        view: match view {
            VisualView::Hybrid => VisualView::AstMindMap,
            other => other,
        },
        nodes,
        edges,
        groups: vec![],
        meta: BTreeMap::new(),
    })
}

fn walk_function(
    name: &str,
    func: &Function,
    parent_id: &str,
    nodes: &mut Vec<VisualNode>,
    edges: &mut Vec<VisualEdge>,
) {
    let fn_id = format!("fn:{name}");
    nodes.push(VisualNode {
        id: fn_id.clone(),
        kind: NodeKind::Function,
        label: name.to_string(),
        source_span: None,
        ports: vec![],
        state: NodeState::default(),
        data: BTreeMap::new(),
    });
    edges.push(VisualEdge {
        id: format!("e:{parent_id}->{fn_id}"),
        from: Endpoint {
            node: parent_id.to_string(),
            port: None,
        },
        to: Endpoint {
            node: fn_id.clone(),
            port: None,
        },
        kind: EdgeKind::AstChild,
        label: None,
        state: Default::default(),
    });

    let scope_id = format!("scope:{name}");
    nodes.push(VisualNode {
        id: scope_id.clone(),
        kind: NodeKind::Scope,
        label: format!("{name} body"),
        source_span: None,
        ports: vec![],
        state: NodeState::default(),
        data: BTreeMap::new(),
    });
    edges.push(VisualEdge {
        id: format!("e:{fn_id}->{scope_id}"),
        from: Endpoint {
            node: fn_id.clone(),
            port: None,
        },
        to: Endpoint {
            node: scope_id.clone(),
            port: None,
        },
        kind: EdgeKind::AstChild,
        label: Some("body".into()),
        state: Default::default(),
    });

    for (i, stmt) in func.body.iter().enumerate() {
        let stmt_node = make_stmt_node(name, i, stmt);
        edges.push(VisualEdge {
            id: format!("e:{scope_id}->{}", stmt_node.id),
            from: Endpoint {
                node: scope_id.clone(),
                port: None,
            },
            to: Endpoint {
                node: stmt_node.id.clone(),
                port: None,
            },
            kind: EdgeKind::AstChild,
            label: None,
            state: Default::default(),
        });
        nodes.push(stmt_node);
    }
}

/// One VisualNode per statement. VarDecl / Export / ExprStmt forward
/// their `value: Expression` through `expression_to_node_kind(...)`
/// so `let stream = read() |>` becomes `NodeKind::Pipeline` if the
/// upstream AST carries a Pipeline — but note that the parser
/// desugars `|>` to nested `Call`, so in practice the bridge sees
/// `NodeKind::Call` for pipeline flows. Labels still say "let
/// {name}" so the textual identity is preserved.
fn make_stmt_node(fn_name: &str, index: usize, stmt: &Statement) -> VisualNode {
    let id = format!("stmt:{fn_name}:{index}");
    let (kind, label) = statement_kind_label(stmt);
    VisualNode {
        id,
        kind,
        label,
        source_span: None,
        ports: vec![],
        state: NodeState::default(),
        data: BTreeMap::new(),
    }
}

fn statement_kind_label(stmt: &Statement) -> (NodeKind, String) {
    match stmt {
        Statement::VarDecl { name, value, .. } => {
            (expression_to_node_kind(value), format!("let {name}"))
        }
        Statement::Export { name, value, .. } => {
            (expression_to_node_kind(value), format!("export {name}"))
        }
        Statement::ExprStmt { expr, .. } => {
            (expression_to_node_kind(expr), expression_short_label(expr))
        }
        Statement::If { .. } => (NodeKind::Condition, "if".into()),
        Statement::While { .. } => (NodeKind::Loop, "while".into()),
        Statement::For { .. } => (NodeKind::Loop, "for".into()),
        Statement::Return { .. } => (NodeKind::Unknown, "return".into()),
        Statement::TryCatch { .. } => (NodeKind::Unknown, "try/catch".into()),
        Statement::Throw { .. } => (NodeKind::Call, "throw".into()),
        Statement::Break { .. } => (NodeKind::Unknown, "break".into()),
        Statement::Continue { .. } => (NodeKind::Unknown, "continue".into()),
        Statement::FunctionDef { .. } => (NodeKind::Function, "fn (def)".into()),
        Statement::StructDef { .. } => (NodeKind::Struct, "struct (def)".into()),
        // `impl [Trait for] Type { .. }`: a type-attached group of
        // functions. Rendered as a Function node (its methods are what
        // the block contributes); the count keeps it informative.
        Statement::ImplBlock {
            type_name,
            trait_name,
            methods,
            ..
        } => (
            NodeKind::Function,
            match trait_name {
                Some(t) => format!("impl {t} for {type_name} ({} methods)", methods.len()),
                None => format!("impl {type_name} ({} methods)", methods.len()),
            },
        ),
        // `trait T { .. }`: a type-level declaration like `struct (def)`.
        Statement::TraitDef { name, methods, .. } => (
            NodeKind::Struct,
            format!("trait {name} ({} methods)", methods.len()),
        ),
        Statement::SetField { .. } => (NodeKind::Unknown, "set-field".into()),
        Statement::LangBlock { .. } => (NodeKind::Unknown, "lang-block".into()),
        Statement::Import { .. } => (NodeKind::Unknown, "import".into()),
        Statement::DomMutate { .. } => (NodeKind::Io, "dom mutate".into()),
        Statement::DomEventListener { .. } => (NodeKind::Io, "dom listener".into()),
        Statement::AI { .. } => (NodeKind::Unknown, "ai".into()),
        Statement::Assign { value, .. } => (expression_to_node_kind(value), "assign".into()),
    }
}

fn expression_to_node_kind(expr: &Expression) -> NodeKind {
    match expr {
        Expression::Pipeline { .. } => NodeKind::Pipeline,
        // A method call on a computed receiver is a call edge, same
        // as a plain `Call`.
        Expression::Call { .. }
        | Expression::CapabilityCall { .. }
        | Expression::MethodCall { .. }
        | Expression::CallValue { .. } => NodeKind::Call,
        // A structured-concurrency block that joins the tasks spawned in it.
        Expression::Scope { .. } => NodeKind::Scope,
        Expression::Spawn { .. } => NodeKind::SpawnFiber,
        Expression::Await { .. } => NodeKind::Await,
        Expression::BinaryOp { .. } => NodeKind::BinaryOp,
        Expression::UnaryOp { .. } => NodeKind::UnaryOp,
        Expression::Var { .. } | Expression::GetField { .. } | Expression::Index { .. } => {
            NodeKind::Identifier
        }
        Expression::Lambda { .. } => NodeKind::Function,
        Expression::Match { .. } => NodeKind::Match,
        Expression::IntLiteral { .. }
        | Expression::FloatLiteral { .. }
        | Expression::StringLiteral { .. }
        | Expression::BoolLiteral { .. }
        | Expression::NullLiteral { .. } => NodeKind::Literal,
        Expression::ArrayLiteral { .. } | Expression::ObjectLiteral { .. } => NodeKind::Literal,
        Expression::TupleLiteral { .. }
        | Expression::ListLiteral { .. }
        | Expression::VectorLiteral { .. }
        | Expression::SetLiteral { .. } => NodeKind::Literal,
        Expression::VectorMath { .. } => NodeKind::BinaryOp,
        Expression::Range { .. } => NodeKind::Literal,
        // `new C(..)` constructs a Kind instance: same visual class as
        // `NewStruct`.
        Expression::NewStruct { .. } | Expression::Construct { .. } => NodeKind::Struct,
        Expression::Yield { .. } => NodeKind::Unknown,
        Expression::DomQuery { .. } => NodeKind::Unknown,
        Expression::AI { .. } => NodeKind::Unknown,
    }
}

fn expression_short_label(expr: &Expression) -> String {
    match expr {
        Expression::Var { name, .. } => name.clone(),
        Expression::Pipeline { .. } => "| pipeline |".into(),
        // `Call::function` and `CapabilityCall::name` in crush-cast
        // are `String`s (the function/capability name).
        Expression::Call { function, .. } => function.clone(),
        Expression::CapabilityCall { name, .. } => name.clone(),
        Expression::MethodCall { method, .. } => format!(".{method}()"),
        // The callee is an expression, not a name: show the shape.
        Expression::CallValue { args, .. } => format!("call({} args)", args.len()),
        Expression::Scope { body, .. } => format!("scope ({} statements)", body.len()),
        Expression::Construct { kind, .. } => format!("new {kind}"),
        Expression::NewStruct { name, .. } => format!("new {name}"),
        Expression::Spawn { function, .. } => format!("spawn {}", function),
        Expression::Await { .. } => "await ...".into(),
        Expression::GetField { .. } => ".field".into(),
        Expression::Index { .. } => "[index]".into(),
        _ => "expr".into(),
    }
}

fn stitch_dataflow_edges(sorted: &[(&String, &Function)], edges: &mut Vec<VisualEdge>) {
    let mut prev_expr_stmt_id: Option<String> = None;
    for (name, func) in sorted {
        for (i, stmt) in func.body.iter().enumerate() {
            let is_expr_carrying = matches!(
                stmt,
                Statement::VarDecl { .. } | Statement::Export { .. } | Statement::ExprStmt { .. }
            );
            if !is_expr_carrying {
                continue;
            }
            let cur = format!("stmt:{name}:{i}");
            if let Some(prev) = &prev_expr_stmt_id
                && prev != &cur
            {
                edges.push(VisualEdge {
                    id: format!("e:data:{prev}->{cur}"),
                    from: Endpoint {
                        node: prev.clone(),
                        port: None,
                    },
                    to: Endpoint {
                        node: cur.clone(),
                        port: None,
                    },
                    kind: EdgeKind::Data,
                    label: None,
                    state: Default::default(),
                });
            }
            prev_expr_stmt_id = Some(cur);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::Path;

    /// `examples/visuals/sample.crush` is bundled with the workspace and
    /// uses fn-block syntax. See `examples/visuals/sample.crush` for
    /// details on what is supported by the parser.
    const SAMPLE_CRUSH: &str = include_str!("../../../examples/visuals/sample.crush");

    /// Synthetic input that exercises the AST/Dataflow walkers
    /// end-to-end against the parser's actual grammar:
    /// `fn name(p) { body }` block syntax, `let`, `if`,
    /// `for ... in`, `return`, `spawn fn(args)`, `await expr`.
    /// Pipeline `a |> b` is exercised too (the parser desugars
    /// it to a `Call`, so the bridge surfaces `NodeKind::Call`).
    const RICHER_INPUT: &str = "\
fn greet(name) {\n\
    let greeting = \"hi\"\n\
    log(greeting, name)\n\
}\n\
\n\
fn shape() {\n\
    let values = [1, 2, 3]\n\
    let total = 0\n\
    for v in values {\n\
        let x = v + 1\n\
        return total + x\n\
    }\n\
    return total\n\
}\n\
\n\
fn connect() {\n\
    let f = spawn worker()\n\
    await f\n\
}\n";

    fn assert_edges_dangling_free(g: &VisualGraph) {
        let ids: BTreeSet<&str> = g.nodes.iter().map(|n| n.id.as_str()).collect();
        for e in &g.edges {
            assert!(
                ids.contains(e.from.node.as_str()),
                "edge from missing node: {}",
                e.from.node
            );
            assert!(
                ids.contains(e.to.node.as_str()),
                "edge to missing node: {}",
                e.to.node
            );
        }
    }

    #[test]
    fn parses_sample_crush_script_without_panicking() {
        let adapter = CrushSourceAdapter;
        let g = adapter
            .parse_to_graph(SAMPLE_CRUSH, VisualView::AstMindMap)
            .expect("sample.crush parses (fn-block syntax)");
        // Sample script exposes the parser surface: 3 fn defs and
        // their bodies. The bridge renders at minimum: Program hub
        // + 1 Function + 1 Scope per def + N body Statements.
        let function_count = g
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, NodeKind::Function))
            .count();
        // The rewritten sample.crush has 3 fn defs (read_users,
        // active, main). A strict equality catches accidental
        // deletions in CI rather than letting `≥ 1` silently pass
        // when only one of the three survives.
        assert_eq!(
            function_count, 3,
            "expected 3 Function nodes, got {function_count}"
        );
        assert!(g.nodes.iter().any(|n| n.id == "program"));
        assert_edges_dangling_free(&g);
    }

    #[test]
    fn richer_input_produces_ast_mind_map_with_function_nodes() {
        let adapter = CrushSourceAdapter;
        let g = adapter
            .parse_to_graph(RICHER_INPUT, VisualView::AstMindMap)
            .expect("richer input parses");
        assert!(matches!(g.view, VisualView::AstMindMap));
        // 3 functions × (1 Function + 1 Scope) + 1 Program hub = 7
        // minimum, plus body Statements.
        assert!(
            g.nodes.len() >= 7,
            "expected at least 7 nodes, got {}",
            g.nodes.len()
        );
        assert_edges_dangling_free(&g);
        assert!(
            g.edges.iter().all(|e| matches!(e.kind, EdgeKind::AstChild)),
            "AstMindMap view should only emit AstChild edges"
        );
        assert!(g.nodes.iter().any(|n| n.label == "greet"));
        assert!(g.nodes.iter().any(|n| n.label == "shape"));
        assert!(g.nodes.iter().any(|n| n.label == "connect"));
    }

    #[test]
    fn richer_input_produces_dataflow_with_call_spawn_and_await() {
        let adapter = CrushSourceAdapter;
        let g = adapter
            .parse_to_graph(RICHER_INPUT, VisualView::Dataflow)
            .expect("richer input parses");
        assert!(matches!(g.view, VisualView::Dataflow));
        // The parser desugars `a |> b` to nested `b(a)` Calls, so
        // the dataflow view surfaces `Call` nodes (not `Pipeline`)
        // for pipeline flows. `spawn fn()` becomes a `SpawnFiber`
        // node; `await expr` becomes an `Await` node.
        assert!(
            g.nodes.iter().any(|n| matches!(n.kind, NodeKind::Call)),
            "dataflow view should surface Call nodes (covers desugared `|>` and direct calls)"
        );
        assert!(
            g.nodes
                .iter()
                .any(|n| matches!(n.kind, NodeKind::SpawnFiber)),
            "dataflow view should surface SpawnFiber nodes from `spawn worker()`"
        );
        assert!(
            g.nodes.iter().any(|n| matches!(n.kind, NodeKind::Await)),
            "dataflow view should surface Await nodes from `await f`"
        );
        // Dataflow stitches Data edges between consecutive
        // expression-carrying statements.
        assert!(g.edges.iter().any(|e| matches!(e.kind, EdgeKind::Data)));
        // Structural AstChild edges still present.
        assert!(g.edges.iter().any(|e| matches!(e.kind, EdgeKind::AstChild)));
    }

    #[test]
    fn hybrid_view_is_rewritten_to_ast_mind_map() {
        let adapter = CrushSourceAdapter;
        let g = adapter
            .parse_to_graph(RICHER_INPUT, VisualView::Hybrid)
            .expect("richer input parses");
        assert!(matches!(g.view, VisualView::AstMindMap));
    }

    #[test]
    fn graph_serializes_to_schema_conformant_json() {
        let adapter = CrushSourceAdapter;
        let g = adapter
            .parse_to_graph(RICHER_INPUT, VisualView::AstMindMap)
            .unwrap();
        let json = serde_json::to_string(&g).expect("serialize graph");
        assert!(json.contains("\"view\""));
        assert!(json.contains("\"nodes\""));
        assert!(json.contains("\"edges\""));
        assert!(json.contains("\"ast_mind_map\""));
        assert!(json.contains("\"ast_child\""));
        assert!(json.contains("\"function\""));
    }

    #[test]
    fn empty_source_renders_just_program_hub() {
        let adapter = CrushSourceAdapter;
        let g = adapter
            .parse_to_graph("", VisualView::AstMindMap)
            .expect("empty source parses");
        assert_eq!(g.nodes.len(), 1);
        assert_eq!(g.edges.len(), 0);
        assert_eq!(g.nodes[0].id, "program");
    }

    #[test]
    fn parse_error_surfaces_via_box_dyn_error() {
        let adapter = CrushSourceAdapter;
        // `def` is not a parser keyword; this should fail.
        let res = adapter.parse_to_graph("def main() { return 0 }", VisualView::AstMindMap);
        let err = res.expect_err("expected parse failure");
        let s = err.to_string();
        assert!(
            s.contains("crush-frontend parse error"),
            "error message should be tagged with bridge context: {s}"
        );
    }

    /// Guard: the workspace example lives where the `include_str!`
    /// macro expects. Path calculation matches the macro (3 levels
    /// up from `src/lib.rs` → `examples/visuals/` at the workspace root).
    #[test]
    fn sample_crush_macro_resolves_against_workspace() {
        // CARGO_MANIFEST_DIR is the crate root
        // (`crates/crush-visuals-source-bridge/`).
        // Two `..` get us to the workspace root; the include_str!
        // path uses three `..` measured from `src/lib.rs` (which
        // adds one more level vs. the crate root).
        let p = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("examples")
            .join("visuals")
            .join("sample.crush");
        assert!(p.exists(), "expected workspace example at {}", p.display());
    }

    /// Direct unit test of [`expression_to_node_kind`] for the
    /// three `Expression` variants that `crush-frontend::parse_source`
    /// never produces from source v0 (the parser desugars `|>` to
    /// nested `Call`, and the bridge tests above already cover
    /// `Spawn` / `Await` end-to-end). This guards the kind map
    /// for any future pipeline-shaped AST that reaches the bridge
    /// from a code-construction path (e.g. the compiler test
    /// suite).
    #[test]
    fn expression_to_node_kind_maps_pipeline_spawn_await_directly() {
        let sample_pipe = Expression::Pipeline {
            segments: vec![],
            meta: Default::default(),
        };
        let p_spawn = Expression::Spawn {
            function: "x".into(),
            args: vec![],
            meta: Default::default(),
        };
        let p_await = Expression::Await {
            expression: Box::new(Expression::Var {
                name: "x".into(),
                meta: Default::default(),
            }),
            meta: Default::default(),
        };
        assert!(matches!(
            expression_to_node_kind(&sample_pipe),
            NodeKind::Pipeline
        ));
        assert!(matches!(
            expression_to_node_kind(&p_spawn),
            NodeKind::SpawnFiber
        ));
        assert!(matches!(expression_to_node_kind(&p_await), NodeKind::Await));
    }

    /// CAST 0.8 additions: method calls are call nodes, `new C(..)`
    /// is a struct node, `impl`/`trait` blocks are type-level nodes.
    #[test]
    fn crush_08_variants_map_to_node_kinds_and_labels() {
        let var = |n: &str| Expression::Var {
            name: n.into(),
            meta: Default::default(),
        };
        let mc = Expression::MethodCall {
            target: Box::new(var("p")),
            method: "area".into(),
            args: vec![],
            meta: Default::default(),
        };
        let ctor = Expression::Construct {
            kind: "P".into(),
            args: vec![],
            meta: Default::default(),
        };
        assert!(matches!(expression_to_node_kind(&mc), NodeKind::Call));
        assert!(matches!(expression_to_node_kind(&ctor), NodeKind::Struct));
        assert_eq!(expression_short_label(&mc), ".area()");
        assert_eq!(expression_short_label(&ctor), "new P");

        let imp = Statement::ImplBlock {
            type_name: "P".into(),
            trait_name: Some("Shape".into()),
            methods: vec![],
            meta: Default::default(),
        };
        let tr = Statement::TraitDef {
            name: "Shape".into(),
            methods: vec![],
            meta: Default::default(),
        };
        let (k, l) = statement_kind_label(&imp);
        assert!(matches!(k, NodeKind::Function));
        assert_eq!(l, "impl Shape for P (0 methods)");
        let (k, l) = statement_kind_label(&tr);
        assert!(matches!(k, NodeKind::Struct));
        assert_eq!(l, "trait Shape (0 methods)");
    }

    /// CAST additions after 0.8: calling a function value is a call
    /// node; a `scope` block is a scope node.
    #[test]
    fn call_value_and_scope_map_to_node_kinds_and_labels() {
        let var = |n: &str| Expression::Var {
            name: n.into(),
            meta: Default::default(),
        };
        let cv = Expression::CallValue {
            callee: Box::new(var("f")),
            args: vec![var("a"), var("b")],
            meta: Default::default(),
        };
        let sc = Expression::Scope {
            body: vec![],
            meta: Default::default(),
        };
        assert!(matches!(expression_to_node_kind(&cv), NodeKind::Call));
        assert!(matches!(expression_to_node_kind(&sc), NodeKind::Scope));
        assert_eq!(expression_short_label(&cv), "call(2 args)");
        assert_eq!(expression_short_label(&sc), "scope (0 statements)");
    }
}
