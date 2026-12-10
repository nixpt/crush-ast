# crush-visuals

Hybrid visual debugger and explorer for Crush.

`crush-visuals` turns Crush source, AST, CAST, CASM, VM traces, memory, fibers, capsules, and capabilities into multiple synchronized visual forms:

- **Mind Map** for AST and scope structure
- **Dataflow / Blueprint** for expressions, pipelines, calls, and transforms
- **Compiler Train Track** for Source → AST → CAST → CASM → VM
- **Runtime City / Topology** for fibers, capsules, IPC, storage, network, and services
- **PCB / Circuit Board** for VM registers, instructions, heap, and low-level execution
- **Timeline** for time-travel debugging
- **Capability Tree** for permission inspection

It lives in the crush-ast workspace (it was the separate `crush-visuals` repo until it was folded in), so it builds against the current CAST and VM: a new language construct that the visual layer doesn't handle fails the build in the same change that adds it. It can still be embedded in `crush-debugger`, Exosphere, Vortex, or a web/desktop GUI.

## Use

From the crush-ast root:

```text
cargo build -p crush-visuals
crush-visuals graph examples/visuals/sample.crush --view hybrid --out graph.json
crush-visuals dot   examples/visuals/sample.crush --out graph.dot
crush-visuals serve examples/visuals/sample.crush        # self-contained HTML Mind Map
crush-visuals trace examples/visuals/sample.trace.json --out timeline.json
```

## Workspace layout

```text
crates/crush-visuals-core/           graph model, adapters, layout hints
crates/crush-visuals-source-bridge/  Crush source -> VisualGraph, via crush-frontend and the CAST tree
crates/crush-visuals-debug-bridge/   crush-debugger events -> ExecutionTrace / VisualGraph
crates/crush-visuals-egui/           self-contained HTML/SVG renderer (no GUI toolkit despite the name)
crates/crush-visuals-cli/            the `crush-visuals` binary: graph, dot, serve, trace
docs/visuals/                        this README, design specs, JSON schemas, mockups
examples/visuals/                    sample Crush program and traces
```

## Visual model

Everything becomes a `VisualGraph`:

```rust
VisualGraph {
    nodes: Vec<VisualNode>,
    edges: Vec<VisualEdge>,
    groups: Vec<VisualGroup>,
    timeline: Option<Timeline>,
}
```

Same graph, different lenses:

```text
AST lens          -> mind map
Expression lens   -> dataflow
Compiler lens     -> train track
Runtime lens      -> city/topology
VM lens           -> PCB/circuit board
Capability lens   -> permission tree
Timeline lens     -> time travel debugger
```

## Status

All four commands work. `graph`, `dot` and `serve` parse real Crush through crush-frontend and walk the CAST tree; `trace` renders a crush-debugger execution trace. The views beyond the AST mind map and dataflow (runtime city, PCB, capability tree) are still design: see [ROADMAP.md](ROADMAP.md) and [VISUAL_MODEL.md](VISUAL_MODEL.md).
