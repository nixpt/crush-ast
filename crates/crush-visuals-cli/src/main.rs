use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use crush_visuals_core::adapters::SourceAdapter;
use crush_visuals_core::*;
use crush_visuals_source_bridge::CrushSourceAdapter;
use std::{fs, path::PathBuf};
use uuid::Uuid;

#[derive(Parser)]
#[command(name = "crush-visuals")]
#[command(about = "Hybrid visual debugger and explorer for Crush")]
struct Cli {
    #[command(subcommand)]
    cmd: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Convert Crush source into a visual graph JSON document.
    Graph {
        input: PathBuf,
        #[arg(long, value_enum, default_value = "hybrid")]
        view: ViewArg,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Convert Crush source into Graphviz DOT.
    Dot {
        input: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Convert a VM execution trace into timeline graph JSON.
    Trace {
        input: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Render Crush source as an interactive HTML Mind Map.
    /// Writes a self-contained HTML+SVG+JS document to <file>.html
    /// (or the `--out` path) that you can open in any browser;
    /// the document has built-in click-to-collapse and a label
    /// filter, with no external assets.
    Serve {
        input: PathBuf,
        #[arg(long, default_value_t = 8787)]
        port: u16,
        #[arg(long)]
        out: Option<PathBuf>,
    },
}

#[derive(Copy, Clone, ValueEnum)]
enum ViewArg {
    Hybrid,
    Ast,
    Dataflow,
    Pipeline,
    Runtime,
    Vm,
    Memory,
    Capabilities,
    Timeline,
}

impl From<ViewArg> for VisualView {
    fn from(v: ViewArg) -> Self {
        match v {
            ViewArg::Hybrid => VisualView::Hybrid,
            ViewArg::Ast => VisualView::AstMindMap,
            ViewArg::Dataflow => VisualView::Dataflow,
            ViewArg::Pipeline => VisualView::CompilerPipeline,
            ViewArg::Runtime => VisualView::RuntimeTopology,
            ViewArg::Vm => VisualView::VmBoard,
            ViewArg::Memory => VisualView::MemoryGraph,
            ViewArg::Capabilities => VisualView::CapabilityTree,
            ViewArg::Timeline => VisualView::Timeline,
        }
    }
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Command::Graph { input, view, out } => {
            let source = fs::read_to_string(&input)
                .with_context(|| format!("failed to read {}", input.display()))?;
            let visual_view: VisualView = view.into();
            ensure_source_view_supported(&visual_view)?;
            let graph = CrushSourceAdapter
                .parse_to_graph(&source, visual_view)
                .map_err(|e| anyhow::anyhow!("crush-visuals graph: {e}"))?;
            write_json(&graph, out)?;
        }
        Command::Dot { input, out } => {
            let source = fs::read_to_string(&input)
                .with_context(|| format!("failed to read {}", input.display()))?;
            // DOT always uses the dataflow view: structural AstChild
            // edges plus the stitched Data edges between consecutive
            // expression-carrying statements are what most clearly
            // shows pipeline / spawn / await flow.
            let graph = CrushSourceAdapter
                .parse_to_graph(&source, VisualView::Dataflow)
                .map_err(|e| anyhow::anyhow!("crush-visuals dot: {e}"))?;
            let dot = to_dot(&graph);
            write_text(&dot, out)?;
        }
        Command::Trace { input, out } => {
            let raw = fs::read_to_string(&input)
                .with_context(|| format!("failed to read {}", input.display()))?;
            let trace: ExecutionTrace = serde_json::from_str(&raw).context("invalid trace json")?;
            let graph = demo_trace_graph(&trace);
            write_json(&graph, out)?;
        }
        Command::Serve { input, port, out } => {
            // Phase 3 / ROADMAP: emits an interactive HTML+SVG
            // document via the source-bridge + egui renderer path.
            // v0 does NOT bind a TCP port or background a server —
            // we write the HTML to disk and tell the user where
            // to open it. The `port` flag stays reserved for the
            // future embedded HTTP server (per VISUAL_MODEL.md).
            let source = fs::read_to_string(&input)
                .with_context(|| format!("failed to read {}", input.display()))?;
            let graph = CrushSourceAdapter
                .parse_to_graph(&source, VisualView::AstMindMap)
                .map_err(|e| anyhow::anyhow!("crush-visuals serve: {e}"))?;
            let html = crush_visuals_egui::render_html(&graph);
            let out_path = out.unwrap_or_else(|| {
                let mut p = input.clone();
                p.set_extension("html");
                p
            });
            fs::write(&out_path, html)
                .with_context(|| format!("failed to write {}", out_path.display()))?;
            let abs = out_path
                .canonicalize()
                .unwrap_or_else(|_| out_path.clone());
            println!("wrote {}", out_path.display());
            println!("open the file directly (file://{}) in a browser, or run `python3 -m http.server {port}` in the same directory and visit http://127.0.0.1:{port}/{}", abs.display(), out_path.file_name().and_then(|n| n.to_str()).unwrap_or("."));
        }
    }
    Ok(())
}

fn write_json<T: serde::Serialize>(value: &T, out: Option<PathBuf>) -> Result<()> {
    let s = serde_json::to_string_pretty(value)?;
    write_text(&s, out)
}

fn write_text(s: &str, out: Option<PathBuf>) -> Result<()> {
    match out {
        Some(path) => fs::write(path, s).context("failed to write output")?,
        None => println!("{s}"),
    }
    Ok(())
}

fn node(id: &str, kind: NodeKind, label: &str) -> VisualNode {
    VisualNode {
        id: id.to_string(),
        kind,
        label: label.to_string(),
        source_span: None,
        ports: vec![],
        state: NodeState::default(),
        data: Default::default(),
    }
}

fn edge(id: &str, from: &str, to: &str, kind: EdgeKind, label: Option<&str>) -> VisualEdge {
    VisualEdge {
        id: id.to_string(),
        from: Endpoint { node: from.to_string(), port: None },
        to: Endpoint { node: to.to_string(), port: None },
        kind,
        label: label.map(str::to_string),
        state: EdgeState::default(),
    }
}

/// The `crush-visuals graph <file.crush>` subcommand is wired to
/// `crush-visuals-source-bridge`, which renders CAST-derived AST
/// nodes + AstChild / Data edges. It can only meaningfully render
/// views that are structurally AST-shaped; the runtime, VM-board,
/// timeline, capability, memory, and compiler-pipeline views
/// belong to other adapters (debug-bridge, egui lens) and would
/// surface an AST-shaped graph under a misleading view label.
fn ensure_source_view_supported(view: &VisualView) -> Result<()> {
    match view {
        VisualView::AstMindMap | VisualView::Dataflow | VisualView::Hybrid => Ok(()),
        other => Err(anyhow::anyhow!(
            "crush-visuals graph does not support --view {:?}; \
             the source bridge only renders ast_mind_map / dataflow / hybrid",
            other
        )),
    }
}

/// Produces a VisualGraph from a debug execution trace. Today a
/// stub render that emits one node per trace event; replaced by
/// `crush-visuals-debug-bridge::DebuggerTraceAdapter` once that
/// crate's VmDriver wiring lands on the `[main]` lane.
fn demo_trace_graph(trace: &ExecutionTrace) -> VisualGraph {
    let mut nodes = vec![node("timeline", NodeKind::GroupHub, "Timeline")];
    let mut edges = Vec::new();
    for (i, ev) in trace.events.iter().enumerate() {
        let id = format!("ev{i}");
        let label = format!("{}ms {:?}", ev.t_ms, ev.kind);
        nodes.push(node(&id, NodeKind::VmInstruction, &label));
        edges.push(edge(&format!("te{i}"), "timeline", &id, EdgeKind::RuntimeEvent, Some(&ev.fiber)));
    }
    VisualGraph {
        id: Uuid::new_v4().to_string(),
        title: format!("Trace: {}", trace.program),
        view: VisualView::Timeline,
        nodes,
        edges,
        groups: vec![],
        meta: Default::default(),
    }
}

fn to_dot(graph: &VisualGraph) -> String {
    let mut out = String::from("digraph crush_visuals {\n  rankdir=LR;\n");
    for n in &graph.nodes {
        out.push_str(&format!("  \"{}\" [label=\"{}\"];\n", n.id, n.label.replace('"', "\\\"")));
    }
    for e in &graph.edges {
        let label = e.label.as_deref().unwrap_or("");
        out.push_str(&format!("  \"{}\" -> \"{}\" [label=\"{}\"];\n", e.from.node, e.to.node, label));
    }
    out.push_str("}\n");
    out
}
