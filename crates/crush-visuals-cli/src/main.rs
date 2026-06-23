use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use crush_visuals_core::*;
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
    /// Placeholder for future local GUI/server.
    Serve {
        input: PathBuf,
        #[arg(long, default_value_t = 8787)]
        port: u16,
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
            let graph = demo_source_graph(&input.display().to_string(), &source, view.into());
            write_json(&graph, out)?;
        }
        Command::Dot { input, out } => {
            let source = fs::read_to_string(&input)
                .with_context(|| format!("failed to read {}", input.display()))?;
            let graph = demo_source_graph(&input.display().to_string(), &source, VisualView::Dataflow);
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
        Command::Serve { input, port } => {
            println!("serve mode is not implemented yet");
            println!("input: {}", input.display());
            println!("planned local URL: http://127.0.0.1:{port}");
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

fn demo_source_graph(file: &str, _source: &str, view: VisualView) -> VisualGraph {
    VisualGraph {
        id: Uuid::new_v4().to_string(),
        title: format!("Crush visual graph: {file}"),
        view,
        nodes: vec![
            node("program", NodeKind::Program, "Program"),
            node("read", NodeKind::Call, "read_users()"),
            node("filter", NodeKind::Call, "filter(active)"),
            node("map", NodeKind::Pipeline, "map(|u| {...})"),
            node("sort", NodeKind::Call, "sort(by score)"),
            node("cond", NodeKind::Condition, "users.len() > 0"),
            node("save", NodeKind::Io, "save(users)"),
            node("log", NodeKind::Io, "log(no users)"),
            node("spawn", NodeKind::SpawnFiber, "spawn update_cache"),
            node("await", NodeKind::Await, "await sync_remote"),
        ],
        edges: vec![
            edge("e1", "program", "read", EdgeKind::AstChild, None),
            edge("e2", "read", "filter", EdgeKind::Data, None),
            edge("e3", "filter", "map", EdgeKind::Data, None),
            edge("e4", "map", "sort", EdgeKind::Data, None),
            edge("e5", "sort", "cond", EdgeKind::Control, None),
            edge("e6", "cond", "save", EdgeKind::Control, Some("true")),
            edge("e7", "cond", "log", EdgeKind::Control, Some("false")),
            edge("e8", "program", "spawn", EdgeKind::RuntimeEvent, None),
            edge("e9", "program", "await", EdgeKind::RuntimeEvent, None),
        ],
        groups: vec![
            VisualGroup { id: "pipeline".into(), label: "User pipeline".into(), kind: GroupKind::Scope, nodes: vec!["read".into(), "filter".into(), "map".into(), "sort".into()] },
            VisualGroup { id: "runtime".into(), label: "Runtime events".into(), kind: GroupKind::FiberLane, nodes: vec!["spawn".into(), "await".into()] },
        ],
        meta: Default::default(),
    }
}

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
