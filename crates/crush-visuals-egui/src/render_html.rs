//! Self-contained HTML + embedded SVG + vanilla-JS viewer.
//!
//! Wraps [`render_svg`] with five layers of interactivity, four
//! of which emulate mustang's GPU effect surface without taking
//! on a Rust-side rendering runtime:
//!
//! 1. **Click-to-collapse** — clicking a node toggles visibility
//!    of its descendants (rooted in the node). The HTML script
//!    walks the parent → child index built from `data-from` /
//!    `data-to` attributes emitted by [`render_svg`].
//! 2. **Label filter** — a search box in the header *blurs and
//!    dims* any node whose label doesn't match (case-insensitive
//!    substring). Non-matches get a `<feGaussianBlur stdDeviation="2">`
//!    and a `<feColorMatrix type="saturate">` reduction so the
//!    matched sub-tree stays the focus while context remains
//!    visible.
//! 3. **Hover-to-highlight** — CSS-only `g.node:hover rect` adds
//!    a thicker stroke; the page-side JS additionally drops a
//!    `<filter id="hover-glow">` merge (blur + SourceGraphic) and
//!    mutates `<rect id="hover-region-rect">` inside
//!    `<clipPath id="hover-region">` so the active node paints
//!    inside its own bbox only (mustang-equivalent `Effect::clip`
//!    semantics).
//! 4. **`Effect::blur` (mustang equivalent)** — `<filter id="dim-blur">`
//!    applied to `g.node.dim` / `g.node.collapsed` via the SVG
//!    `filter` property. Browser GPUs accelerate `<feGaussianBlur>`
//!    so this runs entirely on the renderer side.
//! 5. **`Effect::clip` (mustang equivalent)** — JS-bound dynamic
//!    `<clipPath>` that follows the hovered node's rect; the
//!    descendants of the active group bind through `clip-path: url(#hover-region)`
//!    so anything that bleeds outside the bbox never reaches the
//!    canvas, matching `Effect::clip(region)`'s "secure regional
//!    clipping" guarantee.
//!
//! No external assets are referenced (no CDN, no script tag
//! pointing elsewhere). The output is a single string suitable
//! for serving as `text/html` or writing to a `.html` file on
//! disk.

use crate::render_svg::render_svg;
use crush_visuals_core::VisualGraph;
use std::fmt::Write;

/// Render `graph` to a self-contained HTML document.
pub fn render_html(graph: &VisualGraph) -> String {
    let svg = render_svg(graph);
    let title = html_escape(&graph.title);
    let view_label = view_label(graph);
    let node_count = graph.nodes.len();
    let edge_count = graph.edges.len();
    let mut out = String::new();

    writeln!(out, "<!DOCTYPE html>").unwrap();
    writeln!(
        out,
        "<html><head><meta charset=\"utf-8\"><title>{title}</title><style>{}</style></head>",
        html_style(),
    )
    .unwrap();
    writeln!(
        out,
        "<body><header><h1>{title}</h1><p class=\"meta\">view: <code>{view_label}</code> · {node_count} nodes · {edge_count} edges</p><input id=\"filter\" placeholder=\"filter by label...\" autocomplete=\"off\" spellcheck=\"false\"/></header>",
    ).unwrap();
    writeln!(out, "<main>{svg}</main>").unwrap();
    writeln!(
        out,
        "<script>{script}</script>",
        script = interactivity_script()
    )
    .unwrap();
    writeln!(out, "</body></html>").unwrap();
    out
}

fn view_label(graph: &VisualGraph) -> &'static str {
    use crush_visuals_core::VisualView;
    match graph.view {
        VisualView::Hybrid => "hybrid",
        VisualView::AstMindMap => "ast_mind_map",
        VisualView::Dataflow => "dataflow",
        VisualView::CompilerPipeline => "compiler_pipeline",
        VisualView::RuntimeTopology => "runtime_topology",
        VisualView::VmBoard => "vm_board",
        VisualView::MemoryGraph => "memory_graph",
        VisualView::CapabilityTree => "capability_tree",
        VisualView::Timeline => "timeline",
    }
}
fn html_style() -> &'static str {
    // .dim / .collapsed: blur+opacity dim — mustang `Effect::blur`
    //   + color-adjust equivalent. .hidden: click-to-collapse hides
    //   the subtree (kept around for the click handler); .highlight:
    //   merge of the source graphic with a feGaussianBlur "glow" +
    //   a clipped bbox so anything that bleeds outside the hovered
    //   rect never paints.
    r#":root { color-scheme: light dark; }
body { margin: 0; font: 14px/1.4 system-ui, sans-serif; background: #fafafa; color: #111827; }
header { background: #1f2937; color: #e5e7eb; padding: 12px 16px; display: flex; flex-direction: column; gap: 4px; }
header h1 { margin: 0; font-size: 16px; font-weight: 600; }
header .meta { margin: 0; font-size: 12px; opacity: 0.75; }
header code { background: #374151; padding: 1px 4px; border-radius: 3px; }
header input { background: #374151; color: #e5e7eb; border: 1px solid #4b5563; padding: 4px 8px; border-radius: 4px; min-width: 240px; font: inherit; }
main { padding: 16px; overflow: auto; }
svg { display: block; background: #fff; border: 1px solid #e5e7eb; border-radius: 6px; max-width: 100%; height: auto; }
g.node rect { transition: stroke-width 0.1s ease, opacity 0.1s ease, filter 0.1s ease; cursor: pointer; }
g.node:hover rect { stroke-width: 3; }
g.node.collapsed > rect, g.node.collapsed > text { opacity: 0.5; }
g.node.collapsed { filter: url(#dim-blur); }
g.node.dim { opacity: 0.4; filter: url(#dim-blur); }
g.node.dim text { fill: #64748b; }
g.node.dim rect { stroke: #94a3b8; }
g.node.dim rect, g.node.dim line { filter: url(#dim-tint); }
g.node.hidden { display: none; }
g.node.highlight rect { stroke: #f59e0b; stroke-width: 3; }
g.node.highlight { filter: url(#hover-glow); }
g.node.highlight > * { clip-path: url(#hover-region); }
"#
}

/// Vanilla-JS interactivity. Reads the `data-from` / `data-to`
/// attributes emitted by [`render_svg`] to walk the parent →
/// child index without re-shipping the graph as JSON.
fn interactivity_script() -> &'static str {
    r#"(function () {
  var childrenByParent = {};
  document.querySelectorAll('line[data-from][data-to]').forEach(function (line) {
    var p = line.getAttribute('data-from');
    var c = line.getAttribute('data-to');
    (childrenByParent[p] = childrenByParent[p] || []).push(c);
  });

  function descendants(id) {
    var out = [];
    var seen = {};
    var stack = [id];
    while (stack.length) {
      var cur = stack.pop();
      var kids = childrenByParent[cur] || [];
      for (var i = 0; i < kids.length; i++) {
        var k = kids[i];
        if (seen[k]) continue;
        seen[k] = true;
        out.push(k);
        stack.push(k);
      }
    }
    return out;
  }

  function findNode(id) {
    return document.querySelector('.node[data-node-id="' + cssEscape(id) + '"]');
  }

  function cssEscape(s) {
    return String(s).replace(/"/g, '\\\\"');
  }

  document.querySelectorAll('.node').forEach(function (g) {
    g.addEventListener('click', function () {
      g.classList.toggle('collapsed');
      var hide = g.classList.contains('collapsed');
      var id = g.getAttribute('data-node-id');
      descendants(id).forEach(function (cid) {
        var child = findNode(cid);
        if (child) child.classList.toggle('hidden', hide);
      });
    });
    g.addEventListener('mouseenter', function () {
      applyHoverClip(g);
      g.classList.add('highlight');
    });
    g.addEventListener('mouseleave', function () {
      g.classList.remove('highlight');
    });
  });

  var hoverRect = document.getElementById('hover-region-rect');
  function applyHoverClip(g) {
    if (!hoverRect) return;
    var rect = g.querySelector('rect');
    if (!rect) return;
    hoverRect.setAttribute('x', rect.getAttribute('x') || '0');
    hoverRect.setAttribute('y', rect.getAttribute('y') || '0');
    hoverRect.setAttribute('width', rect.getAttribute('width') || '0');
    hoverRect.setAttribute('height', rect.getAttribute('height') || '0');
  }

  var input = document.getElementById('filter');
  if (input) {
    input.addEventListener('input', function () {
      var q = (input.value || '').trim().toLowerCase();
      document.querySelectorAll('.node').forEach(function (n) {
        var label = (n.querySelector('text') ? n.querySelector('text').textContent : '');
        var match = !q || (label || '').toLowerCase().indexOf(q) !== -1;
        n.classList.toggle('dim', !match);
      });
    });
  }
})();"#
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
    fn html_is_self_contained_doctype_to_closing_tag() {
        let s = render_html(&fixture_graph());
        // `writeln!` adds a trailing `\n`, so trim before the
        // ends_with check; otherwise the literal closing tag is
        // followed by exactly one newline.
        let s = s.trim_end();
        assert!(s.starts_with("<!DOCTYPE html>"));
        assert!(s.ends_with("</html>"));
    }

    #[test]
    fn html_embeds_the_svg_inline() {
        let s = render_html(&fixture_graph());
        // The inline SVG must be present (single doc, no <img src>…).
        assert!(s.contains("<svg"));
        assert!(!s.contains("<img"));
        assert!(!s.contains(".js\""));
    }

    #[test]
    fn html_includes_the_filter_input() {
        let s = render_html(&fixture_graph());
        assert!(s.contains("<input id=\"filter\""));
        assert!(s.contains("placeholder=\"filter by label...\""));
    }

    #[test]
    fn html_embeds_a_script_for_click_to_collapse() {
        let s = render_html(&fixture_graph());
        assert!(s.contains("<script>"));
        // Click handler attached to .node groups.
        assert!(s.contains("addEventListener"));
        assert!(s.contains("data-from"));
        assert!(s.contains("data-to"));
        assert!(s.contains("classList.toggle('collapsed')"));
    }

    #[test]
    fn html_embeds_a_filter_input_handler() {
        let s = render_html(&fixture_graph());
        assert!(s.contains("getElementById('filter')"));
        assert!(s.contains("'input'"));
    }

    #[test]
    fn html_renders_graph_title_in_header() {
        let mut g = fixture_graph();
        g.title = "My AST Mind Map".into();
        let s = render_html(&g);
        assert!(s.contains("My AST Mind Map"));
    }

    #[test]
    fn html_html_escapes_the_title() {
        let mut g = fixture_graph();
        g.title = "<script>alert(1)</script>".into();
        let s = render_html(&g);
        assert!(!s.contains("<script>alert(1)</script>"));
        assert!(s.contains("&lt;script&gt;"));
    }

    #[test]
    fn html_reflects_node_and_edge_counts_in_meta() {
        let g = fixture_graph();
        let s = render_html(&g);
        assert!(s.contains("7 nodes"));
        assert!(s.contains("6 edges"));
    }

    // ─── Mustang-equivalent GPU effect primitives (emitted via the
    // SVG `<defs>` block from `render_svg`). These are the
    // browser-equivalent of mustang's `Effect::blur`,
    // `Effect::color_adjust` and `Effect::clip` and are the reason
    // we no longer silently *hide* filter non-matches. ───

    #[test]
    fn html_embeds_mustang_dim_blur_filter() {
        let s = render_html(&fixture_graph());
        assert!(
            s.contains(r#"<filter id="dim-blur""#),
            "mustang blur equivalent: feGaussianBlur filter symbol expected"
        );
        assert!(
            s.contains("feGaussianBlur"),
            "the dim-blur filter should be backed by an feGaussianBlur primitive"
        );
    }

    #[test]
    fn html_embeds_mustang_dim_tint_filter() {
        let s = render_html(&fixture_graph());
        assert!(
            s.contains(r#"<filter id="dim-tint""#),
            "mustang color_adjust equivalent: feColorMatrix filter symbol expected"
        );
        assert!(
            s.contains(r#"feColorMatrix"#),
            "the dim-tint filter should use a color-matrix primitive"
        );
    }

    #[test]
    fn html_embeds_mustang_hover_glow_filter() {
        let s = render_html(&fixture_graph());
        assert!(
            s.contains(r#"<filter id="hover-glow""#),
            "mustang drop-shadow equivalent: hover-glow filter symbol expected"
        );
        assert!(
            s.contains("feMerge"),
            "hover-glow should re-merge the source graphic over the blur"
        );
    }

    #[test]
    fn html_embeds_mustang_hover_region_clip_path() {
        let s = render_html(&fixture_graph());
        assert!(
            s.contains(r#"<clipPath id="hover-region">"#),
            "mustang Effect::clip equivalent: clipPath symbol expected"
        );
        assert!(
            s.contains(r#"id="hover-region-rect""#),
            "the clipPath should expose a mutable rect the JS updates on hover"
        );
    }

    #[test]
    fn html_css_dim_rule_present() {
        let s = render_html(&fixture_graph());
        assert!(
            s.contains("g.node.dim {"),
            "non-matching nodes should get the .dim CSS class with blur+opacity"
        );
        assert!(
            s.contains("filter: url(#dim-blur)"),
            ".dim should pull blur from the mustang-equivalent filter"
        );
    }

    #[test]
    fn html_css_collapsed_gets_blur_filter() {
        let s = render_html(&fixture_graph());
        assert!(
            s.contains("g.node.collapsed {"),
            "collapsed nodes should still apply a blur+d opacity"
        );
    }

    #[test]
    fn html_css_highlight_routes_through_hover_glow_and_clip() {
        let s = render_html(&fixture_graph());
        assert!(
            s.contains("filter: url(#hover-glow)"),
            ".highlight must apply mustang-equivalent hover glow"
        );
        assert!(
            s.contains("clip-path: url(#hover-region)"),
            ".highlight must route through the mustang-equivalent clipPath"
        );
    }

    #[test]
    fn html_js_toggles_dim_class_for_filter_nonmatches() {
        let s = render_html(&fixture_graph());
        assert!(
            s.contains("classList.toggle('dim'"),
            "filter handler should toggle the .dim class for non-matches"
        );
        assert!(
            !s.contains("classList.toggle('filter-out'"),
            "filter handler should no longer silently HIDE non-matches (replaced by blur+dim)"
        );
    }

    #[test]
    fn html_js_mutates_hover_region_rect_on_mouseenter() {
        let s = render_html(&fixture_graph());
        assert!(s.contains("mouseenter"), "pointer-over handler expected");
        assert!(
            s.contains("mouseleave"),
            "pointer-leave handler expected (we re-clean the highlight on exit)"
        );
        assert!(
            s.contains("'highlight'"),
            "highlight classname expected (we add/remove instead of toggling)"
        );
        assert!(
            s.contains("hover-region-rect"),
            "JS must mutate the hover-region clip rect on pointer enter"
        );
        assert!(
            s.contains("setAttribute('x'") || s.contains(r#"setAttribute("x""#),
            "JS must reshape the clip rect's x/y/w/h on pointer enter"
        );
    }

    #[test]
    fn html_click_to_collapse_remains_intact_alongside_new_effects() {
        // The new effects must not silently remove existing
        // click-to-collapse behavior — verify the unchanged
        // contract still holds.
        let s = render_html(&fixture_graph());
        assert!(s.contains("classList.toggle('collapsed')"));
        assert!(s.contains("classList.toggle('hidden'"));
        assert!(s.contains("getElementById('filter')"));
    }
}
