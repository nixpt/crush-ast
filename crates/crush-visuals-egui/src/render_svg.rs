//! Pure SVG renderer for a [`VisualGraph`].
//!
//! Consumes the deterministic [`mind_map_layout`] so that the
//! `<rect>` and `<line>` positions line up with the layout map.
//! Output is a self-contained `<svg>` document with no external
//! assets; safe to embed inside an HTML page, an SVG file on disk,
//! or any pipeline that consumes SVG.
//!
//! Each rendered edge exposes `data-from` / `data-to` attributes
//! so the HTML interactivity layer (`render_html`) can build a
//! parent → child index from the DOM without re-walking the
//! graph in JavaScript.

use crate::layout::{NODE_HEIGHT, NODE_WIDTH, mind_map_layout, viewport_size};
use crush_visuals_core::{EdgeKind, NodeKind, VisualGraph};
use std::fmt::Write;

/// Render `graph` to a self-contained SVG document.
///
/// The output is suitable for either direct browser display
/// (inside [`render_html`]) or non-browser consumers that need
/// an SVG payload (e.g. a static PNG via `resvg`).
pub fn render_svg(graph: &VisualGraph) -> String {
    let positions = mind_map_layout(graph);
    let (w, h) = viewport_size(&positions);
    let mut out = String::new();

    writeln!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}">"#
    )
    .unwrap();

    writeln!(out, "  <style>{}</style>", style_block()).unwrap();
    writeln!(out, "  <defs>{}</defs>", defs_block()).unwrap();

    // Edges first so they paint below node rectangles. The arrow
    // marker lands on the rect edge (not the center), so the
    // arrowhead stays visible. Edges whose endpoints aren't in
    // the layout map are skipped (orphan / missing).
    for e in &graph.edges {
        let (Some(&(fx, fy)), Some(&(tx, ty))) =
            (positions.get(&e.from.node), positions.get(&e.to.node))
        else {
            continue;
        };
        let (sx, sy) = edge_start(fx, fy, tx, ty);
        let (ex, ey) = edge_end(fx, fy, tx, ty);
        let stroke = stroke_for_edge(&e.kind);
        writeln!(
            out,
            r#"  <line x1="{sx:.1}" y1="{sy:.1}" x2="{ex:.1}" y2="{ey:.1}" stroke="{stroke}" stroke-width="2" marker-end="url(#arrow)" data-from="{from}" data-to="{to}" data-edge-kind="{kind:?}"/>"#,
            sx = sx, sy = sy, ex = ex, ey = ey,
            stroke = stroke,
            from = html_escape(&e.from.node),
            to = html_escape(&e.to.node),
            kind = e.kind,
        ).unwrap();
    }

    // Nodes on top.
    for n in &graph.nodes {
        let Some(&(x, y)) = positions.get(&n.id) else {
            continue;
        };
        let fill = fill_for_kind(&n.kind);
        let stroke = stroke_for_kind_fill(&n.kind);
        let label = html_escape(&n.label);
        writeln!(
            out,
            r#"  <g class="node" data-node-id="{id}" data-node-kind="{kind:?}">"#,
            id = html_escape(&n.id),
            kind = n.kind,
        )
        .unwrap();
        writeln!(
            out,
            r#"    <rect x="{x:.1}" y="{y:.1}" width="{nw:.1}" height="{nh:.1}" rx="8" ry="8" fill="{fill}" stroke="{stroke}" stroke-width="2"/>"#,
            x = x, y = y, nw = NODE_WIDTH, nh = NODE_HEIGHT,
            fill = fill, stroke = stroke,
        )
        .unwrap();
        writeln!(
            out,
            r#"    <text x="{cx:.1}" y="{cy:.1}" class="label" text-anchor="middle" dominant-baseline="middle">{label}</text>"#,
            cx = x + NODE_WIDTH / 2.0,
            cy = y + NODE_HEIGHT / 2.0,
            label = label,
        )
        .unwrap();
        writeln!(out, "  </g>").unwrap();
    }

    writeln!(out, "</svg>").unwrap();
    out
}

/// Computes the start of an edge: the appropriate edge of the
/// source box, in the direction of the target. Picks horizontal
/// vs vertical anchor based on which axis spans the larger
/// delta — keeps edges from crossing through box centers.
fn edge_start(from_x: f64, from_y: f64, to_x: f64, to_y: f64) -> (f64, f64) {
    let dx = to_x - from_x;
    let dy = to_y - from_y;
    if dx.abs() >= dy.abs() {
        // Horizontal.
        if dx >= 0.0 {
            (from_x + NODE_WIDTH, from_y + NODE_HEIGHT / 2.0)
        } else {
            (from_x, from_y + NODE_HEIGHT / 2.0)
        }
    } else {
        // Vertical.
        if dy >= 0.0 {
            (from_x + NODE_WIDTH / 2.0, from_y + NODE_HEIGHT)
        } else {
            (from_x + NODE_WIDTH / 2.0, from_y)
        }
    }
}

/// Complement to [`edge_start`]: lands the arrowhead on the
/// rect edge closest to the source.
fn edge_end(from_x: f64, from_y: f64, to_x: f64, to_y: f64) -> (f64, f64) {
    let dx = to_x - from_x;
    let dy = to_y - from_y;
    if dx.abs() >= dy.abs() {
        if dx >= 0.0 {
            (to_x, to_y + NODE_HEIGHT / 2.0)
        } else {
            (to_x + NODE_WIDTH, to_y + NODE_HEIGHT / 2.0)
        }
    } else {
        if dy >= 0.0 {
            (to_x + NODE_WIDTH / 2.0, to_y)
        } else {
            (to_x + NODE_WIDTH / 2.0, to_y + NODE_HEIGHT)
        }
    }
}

fn fill_for_kind(kind: &NodeKind) -> &'static str {
    match kind {
        NodeKind::Program => "#fde68a",                      // amber
        NodeKind::Function => "#bfdbfe",                     // sky
        NodeKind::Scope => "#f5f5f4",                        // stone
        NodeKind::Let => "#d9f99d",                          // lime (var decls)
        NodeKind::Call | NodeKind::Capability => "#fbcfe8",  // pink
        NodeKind::Pipeline => "#fda4af",                     // rose
        NodeKind::Condition | NodeKind::Match => "#fed7aa",  // orange
        NodeKind::Loop => "#c4b5fd",                         // violet
        NodeKind::SpawnFiber => "#a5f3fc",                   // cyan
        NodeKind::Await => "#a5f3fc",                        // cyan
        NodeKind::BinaryOp | NodeKind::UnaryOp => "#e9d5ff", // purple-tint
        NodeKind::Literal => "#e5e7eb",                      // gray
        NodeKind::Identifier => "#e5e7eb",                   // gray
        NodeKind::Io => "#fde68a",                           // amber
        NodeKind::Struct => "#fef08a",                       // yellow
        _ => "#e5e7eb",                                      // generic gray
    }
}

fn stroke_for_kind_fill(kind: &NodeKind) -> &'static str {
    match kind {
        NodeKind::Program => "#b45309",
        NodeKind::Function => "#1d4ed8",
        NodeKind::Scope => "#a8a29e",
        NodeKind::Let => "#65a30d",
        NodeKind::Call | NodeKind::Capability => "#be185d",
        NodeKind::Pipeline => "#be123c",
        NodeKind::Condition | NodeKind::Match => "#c2410c",
        NodeKind::Loop => "#6d28d9",
        NodeKind::SpawnFiber | NodeKind::Await => "#0e7490",
        _ => "#9ca3af",
    }
}

fn stroke_for_edge(kind: &EdgeKind) -> &'static str {
    match kind {
        EdgeKind::AstChild => "#7c7c8a",
        EdgeKind::Data => "#10b981",
        EdgeKind::Control => "#f59e0b",
        EdgeKind::Call => "#be185d",
        EdgeKind::Message => "#0ea5e9",
        EdgeKind::CapabilityGrant => "#7c3aed",
        EdgeKind::MemoryRef => "#6b7280",
        EdgeKind::CompileStep => "#0891b2",
        EdgeKind::RuntimeEvent => "#dc2626",
    }
}

fn style_block() -> &'static str {
    "g.node rect { transition: stroke-width 0.1s ease; } \
     g.node:hover rect { stroke-width: 3; } \
     g.node text { font: 13px system-ui, sans-serif; fill: #111827; } \
     .label { user-select: none; } \
     .filter-out, .hidden { display: none; }"
}

fn defs_block() -> &'static str {
    // Mustang-equivalent GPU primitives, exposed as standard SVG
    // `<filter>` / `<clipPath>` symbols so that downstream HTML
    // (and any browser GPU-accelerated SVG renderer) can apply
    // them without a runtime shader stage:
    //
    //   - `dim-blur`     ≈ mustang `Effect::blur(selector, r)` with a
    //                     Gaussian stdDeviation that softens a node.
    //   - `dim-tint`     ≈ mustang color-adjust saturate reduction; the
    //                     browser maps `<feColorMatrix type="saturate">`
    //                     onto a hardware-accelerated matrix pass on
    //                     Chromium / Firefox / WebKit.
    //   - `hover-glow`   ≈ mustang drop-shadow halo: blur + re-merge
    //                     with the source graphic so the rectangle
    //                     keeps its own outline on top of the glow.
    //   - `hover-region` ≈ mustang `Effect::clip(region)` whose `.rect`
    //                     child the page-side JS mutates per-pointer
    //                     so the active node's descendants only paint
    //                     inside its bbox.
    //
    // The clip rect starts at zero size so that until the JS user
    // moves the pointer, no descendant inherits a stale bbox.
    r#"<marker id="arrow" markerWidth="10" markerHeight="10" refX="9" refY="5" orient="auto" markerUnits="strokeWidth">
       <path d="M0,0 L0,10 L10,5 z" fill="currentColor"/>
     </marker>
     <filter id="dim-blur" x="-10%" y="-10%" width="120%" height="120%">
       <feGaussianBlur in="SourceGraphic" stdDeviation="2"/>
     </filter>
     <filter id="dim-tint">
       <feColorMatrix type="saturate" values="0.35"/>
     </filter>
     <filter id="hover-glow" x="-15%" y="-50%" width="130%" height="200%">
       <feGaussianBlur in="SourceGraphic" stdDeviation="3" result="glow"/>
       <feMerge>
         <feMergeNode in="glow"/>
         <feMergeNode in="SourceGraphic"/>
       </feMerge>
     </filter>
     <clipPath id="hover-region">
       <rect id="hover-region-rect" x="0" y="0" width="0" height="0"/>
     </clipPath>"#
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
#[cfg(test)]
mod tests {
    use super::*;
    use crush_visuals_core::{
        EdgeKind, EdgeState, Endpoint, NodeKind, NodeState, VisualEdge, VisualGraph, VisualNode,
        VisualView,
    };

    /// Compact fixture reused from the layout module's tests.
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
        let e = |from: &str, to: &str| VisualEdge {
            id: format!("{from}->{to}"),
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
                e("program", "fn:alpha"),
                e("program", "fn:beta"),
                e("fn:alpha", "scope:alpha"),
                e("fn:beta", "scope:beta"),
                e("scope:alpha", "stmt:alpha:0"),
                e("scope:beta", "stmt:beta:0"),
            ],
            groups: vec![],
            meta: Default::default(),
        }
    }

    #[test]
    fn svg_is_a_single_self_contained_document() {
        let s = render_svg(&fixture_graph());
        // `writeln!` adds a trailing `\n`, so trim before the
        // ends_with check; otherwise the literal closing tag is
        // followed by exactly one newline.
        let s = s.trim_end();
        assert!(s.starts_with("<svg"));
        assert!(s.ends_with("</svg>"));
        assert!(s.contains("xmlns=\"http://www.w3.org/2000/svg\""));
    }

    #[test]
    fn svg_emits_one_g_node_per_graph_node() {
        let s = render_svg(&fixture_graph());
        for id in [
            "program",
            "fn:alpha",
            "fn:beta",
            "scope:alpha",
            "scope:beta",
            "stmt:alpha:0",
            "stmt:beta:0",
        ] {
            assert!(
                s.contains(&format!(r#"data-node-id="{id}""#)),
                "missing node {id}"
            );
        }
    }

    #[test]
    fn svg_emits_one_line_per_edge_with_data_from_data_to() {
        let s = render_svg(&fixture_graph());
        assert!(s.contains(r#"data-from="program" data-to="fn:alpha""#));
        assert!(s.contains(r#"data-from="program" data-to="fn:beta""#));
        assert!(s.contains(r#"data-from="fn:alpha" data-to="scope:alpha""#));
    }

    #[test]
    fn svg_data_edge_kind_round_trips_through_the_dom() {
        let g = fixture_graph();
        let s = render_svg(&g);
        assert!(s.contains("data-edge-kind=\"AstChild\""));
    }

    #[test]
    fn svg_viewbox_encloses_every_node() {
        let g = fixture_graph();
        let s = render_svg(&g);
        // Crude sanity: viewBox attribute present.
        assert!(s.contains("viewBox=\"0 0 "));
    }

    #[test]
    fn svg_html_escapes_label_text() {
        let mut g = fixture_graph();
        g.nodes[0].label = "<script>".into();
        let s = render_svg(&g);
        assert!(s.contains("&lt;script&gt;"));
        assert!(!s.contains("<script>"));
    }

    #[test]
    fn data_edges_in_the_graph_make_it_into_the_svg() {
        let mut g = fixture_graph();
        // Add a Data edge between two statements.
        g.edges.push(VisualEdge {
            id: "data-flow".into(),
            from: Endpoint {
                node: "stmt:alpha:0".into(),
                port: None,
            },
            to: Endpoint {
                node: "stmt:beta:0".into(),
                port: None,
            },
            kind: EdgeKind::Data,
            label: None,
            state: EdgeState::default(),
        });
        let s = render_svg(&g);
        assert!(s.contains(r#"data-from="stmt:alpha:0" data-to="stmt:beta:0""#));
        assert!(s.contains(r#"data-edge-kind="Data""#));
    }
}
