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

This repo is designed as a standalone visual layer that can later be embedded inside `crush-debugger`, Exosphere, Vortex, or a web/desktop GUI.

## MVP goals

```text
crush-visuals graph examples/sample.crush --view hybrid --out graph.json
crush-visuals dot examples/sample.crush --out graph.dot
crush-visuals serve examples/sample.crush
crush-visuals trace examples/sample.trace.json --out timeline.json
```

## Workspace layout

```text
crush-visuals/
├─ crates/
│  ├─ crush-visuals-core/   # graph model, adapters, layout hints
│  ├─ crush-visuals-cli/    # CLI frontend
│  └─ crush-visuals-egui/   # desktop GUI prototype
├─ schemas/                 # JSON schemas for graph + trace formats
├─ examples/                # sample Crush programs and traces
├─ docs/                    # design specs
└─ assets/                  # mockups and visual references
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

Initial scaffold. Core schema, CLI, examples, and docs are included. Parser/runtime integration is intentionally stubbed behind adapter traits.
