//! Deterministic hierarchical layout for the AST Mind Map shape.
//!
//! Topology assumption (matches what
//! `crush-visuals-source-bridge::CrushSourceAdapter` emits):
//!
//! ```text
//! program
//!   └── fn:*
//!         └── scope:* (one scope per function)
//!               └── stmt:fn:*:<i>  (zero or more body statements)
//! ```
//!
//! Any node whose parent doesn't match the known scheme falls
//! through to the orphan column so unknown shapes don't crash the
//! renderer. The output is a `BTreeMap<node_id, (x, y)>` keyed by
//! `VisualNode.id` — the renderer (`render_svg`) consumes it
//! directly.
//!
//! v0 is deterministic (no force-directed / no random). Same
//! `VisualGraph` in → same positions out. Future layouts (e.g.
//! radial, layered-DAG) can be added without changing the
//! renderer signature.

use crush_visuals_core::{EdgeKind, NodeKind, VisualGraph};
use std::collections::{BTreeMap, BTreeSet};

/// Visual width of a node rectangle, in SVG user units.
pub const NODE_WIDTH: f64 = 200.0;
/// Visual height of a node rectangle, in SVG user units.
pub const NODE_HEIGHT: f64 = 56.0;
/// Horizontal gap between adjacent columns.
pub const COL_GAP: f64 = 56.0;
/// Vertical gap between adjacent nodes in the same column.
pub const ROW_GAP: f64 = 16.0;

/// Computes the (x, y) position for every node in the graph,
/// following the AST topology described at module level.
///
/// # Returns
///
/// Map keyed by `VisualNode.id`. Positions are measured from the
/// top-left corner of each node rectangle.
pub fn mind_map_layout(graph: &VisualGraph) -> BTreeMap<String, (f64, f64)> {
    let mut out: BTreeMap<String, (f64, f64)> = BTreeMap::new();
    let mut parents: BTreeMap<String, String> = BTreeMap::new();
    let mut children: BTreeMap<String, Vec<String>> = BTreeMap::new();

    // Build parent / child indices from AstChild edges — that's
    // the structural layer produced by `CrushSourceAdapter`.
    for e in &graph.edges {
        if matches!(e.kind, EdgeKind::AstChild) {
            parents
                .entry(e.to.node.clone())
                .or_insert_with(|| e.from.node.clone());
            children
                .entry(e.from.node.clone())
                .or_default()
                .push(e.to.node.clone());
        }
    }

    // Program hub at origin. Most source-bridge outputs include
    // a program node; if not, the orphan column below still
    // captures everything.
    if graph.nodes.iter().any(|n| n.id == "program") {
        out.insert("program".into(), (0.0, 0.0));
    }

    let row_step = NODE_HEIGHT + ROW_GAP;
    let col_step = NODE_WIDTH + COL_GAP;

    // Functions are direct Function-kind children of program.
    let mut functions: Vec<String> = children
        .get("program")
        .map(|v| v.as_slice())
        .unwrap_or(&[])
        .iter()
        .filter(|id| {
            graph
                .nodes
                .iter()
                .any(|n| n.id == **id && matches!(n.kind, NodeKind::Function))
        })
        .cloned()
        .collect();
    functions.sort();

    for (i, fn_id) in functions.iter().enumerate() {
        out.insert(fn_id.clone(), (0.0, (i as f64 + 1.0) * row_step));
    }

    for fn_id in &functions {
        if let Some(scope_id) = children.get(fn_id).and_then(|sc| {
            sc.iter()
                .find(|sid| {
                    graph
                        .nodes
                        .iter()
                        .any(|n| n.id == **sid && matches!(n.kind, NodeKind::Scope))
                })
                .cloned()
        }) {
            // Scope sits one column to the right of its fn,
            // vertically aligned to the same row.
            let (fx, fy) = out.get(fn_id).copied().unwrap_or((0.0, 0.0));
            out.insert(scope_id.clone(), (fx + col_step, fy));
            // Statements stack vertically under the scope.
            if let Some(stmts) = children.get(&scope_id) {
                for (j, stmt_id) in stmts.iter().enumerate() {
                    out.insert(
                        stmt_id.clone(),
                        (fx + col_step, fy + (j as f64 + 1.0) * row_step),
                    );
                }
            }
        }
    }

    // Orphans (off-tree nodes whose parent didn't match program /
    // fn / scope) — fall through to a trailing column so they're
    // still drawn.
    let known: BTreeSet<String> = out.keys().cloned().collect();
    let mut next_y = out
        .values()
        .map(|(_, y)| y + NODE_HEIGHT)
        .fold(0.0_f64, f64::max)
        + row_step;
    for n in &graph.nodes {
        if !known.contains(&n.id) {
            out.insert(n.id.clone(), (0.0, next_y));
            next_y += row_step;
        }
    }

    out
}

/// Smallest bounding box that contains every positioned node,
/// expressed as (width, height) in SVG user units. Used by the
/// renderer to size the SVG `viewBox`.
pub fn viewport_size(positions: &BTreeMap<String, (f64, f64)>) -> (f64, f64) {
    let max_x = positions
        .values()
        .map(|(x, _)| x + NODE_WIDTH)
        .fold(0.0_f64, f64::max);
    let max_y = positions
        .values()
        .map(|(_, y)| y + NODE_HEIGHT)
        .fold(0.0_f64, f64::max);
    (max_x + 32.0, max_y + 32.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crush_visuals_core::{
        EdgeKind, EdgeState, Endpoint, NodeKind, NodeState, VisualEdge, VisualGraph, VisualNode,
        VisualView,
    };

    /// Helper builds a 2-function stub graph shaped like what
    /// `CrushSourceAdapter` emits. Keeps the layout tests out of
    /// the heavy `crush-frontend` / `crush-cast` build at this
    /// crate's test target.
    fn fixture_graph() -> VisualGraph {
        let n = |id: &str, kind: NodeKind, label: &str| VisualNode {
            id: id.to_string(),
            kind,
            label: label.to_string(),
            source_span: None,
            ports: vec![],
            state: NodeState::default(),
            data: Default::default(),
        };
        let e = |id: &str, from: &str, to: &str| VisualEdge {
            id: id.to_string(),
            from: Endpoint {
                node: from.to_string(),
                port: None,
            },
            to: Endpoint {
                node: to.to_string(),
                port: None,
            },
            kind: EdgeKind::AstChild,
            label: None,
            state: EdgeState::default(),
        };
        VisualGraph {
            id: "g1".into(),
            title: "fixture".into(),
            view: VisualView::AstMindMap,
            nodes: vec![
                n("program", NodeKind::Program, "Program"),
                n("fn:alpha", NodeKind::Function, "alpha"),
                n("fn:beta", NodeKind::Function, "beta"),
                n("scope:alpha", NodeKind::Scope, "alpha body"),
                n("scope:beta", NodeKind::Scope, "beta body"),
                n("stmt:alpha:0", NodeKind::Let, "let x"),
                n("stmt:beta:0", NodeKind::Call, "log"),
            ],
            edges: vec![
                e("p-a", "program", "fn:alpha"),
                e("p-b", "program", "fn:beta"),
                e("a-sa", "fn:alpha", "scope:alpha"),
                e("b-sb", "fn:beta", "scope:beta"),
                e("sa-s0", "scope:alpha", "stmt:alpha:0"),
                e("sb-s0", "scope:beta", "stmt:beta:0"),
            ],
            groups: vec![],
            meta: Default::default(),
        }
    }

    #[test]
    fn program_node_lands_at_origin() {
        let g = fixture_graph();
        let pos = mind_map_layout(&g);
        assert_eq!(pos.get("program"), Some(&(0.0, 0.0)));
    }

    #[test]
    fn functions_stack_in_sorted_order_below_program() {
        let g = fixture_graph();
        let pos = mind_map_layout(&g);
        let row = NODE_HEIGHT + ROW_GAP;
        let (ax, ay) = pos["fn:alpha"];
        let (bx, by) = pos["fn:beta"];
        assert_eq!(ax, 0.0);
        assert_eq!(bx, 0.0);
        // Sorted alphabetically: alpha before beta.
        assert_eq!(ay, row);
        assert_eq!(by, 2.0 * row);
    }

    #[test]
    fn scopes_sit_in_column_one_aligned_to_their_function() {
        let g = fixture_graph();
        let pos = mind_map_layout(&g);
        let col = NODE_WIDTH + COL_GAP;
        let row = NODE_HEIGHT + ROW_GAP;
        assert_eq!(pos["scope:alpha"], (col, row));
        assert_eq!(pos["scope:beta"], (col, 2.0 * row));
    }

    #[test]
    fn statements_stack_directly_below_their_scope() {
        let g = fixture_graph();
        let pos = mind_map_layout(&g);
        let col = NODE_WIDTH + COL_GAP;
        let row = NODE_HEIGHT + ROW_GAP;
        // stmt:alpha:0 is the first (and only) statement under scope:alpha.
        assert_eq!(pos["stmt:alpha:0"], (col, row + row));
        assert_eq!(pos["stmt:beta:0"], (col, 2.0 * row + row));
    }

    #[test]
    fn layout_is_deterministic_across_invocations() {
        let g = fixture_graph();
        let a = mind_map_layout(&g);
        let b = mind_map_layout(&g);
        assert_eq!(a, b);
    }

    #[test]
    fn orphan_node_falls_through_to_the_trailing_column() {
        let mut g = fixture_graph();
        // Inject an orphan that has no AstChild parent.
        g.nodes.push(VisualNode {
            id: "orphan".into(),
            kind: NodeKind::Unknown,
            label: "orphan".into(),
            source_span: None,
            ports: vec![],
            state: NodeState::default(),
            data: Default::default(),
        });
        let pos = mind_map_layout(&g);
        // It must have a position; specifically it sits below the
        // last known node (largest y + row_step).
        assert!(pos.contains_key("orphan"));
        let (_, oy) = pos["orphan"];
        assert!(oy > 2.0 * (NODE_HEIGHT + ROW_GAP));
    }

    #[test]
    fn viewport_size_covers_every_node() {
        let g = fixture_graph();
        let pos = mind_map_layout(&g);
        let (w, h) = viewport_size(&pos);
        assert!(w > NODE_WIDTH);
        assert!(h > NODE_HEIGHT);
    }
}
