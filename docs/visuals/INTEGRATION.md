# Integration Notes

## With crush-debugger

`crush-debugger` should own stepping, breakpoints, VM control, and trace collection.

`crush-visuals` should own graph transformation, layouts, schemas, and rendering.

Suggested boundary:

```text
crush-debugger
  -> emits DebugEvent / ExecutionTrace
  -> calls crush-visuals-core for graph overlays
  -> embeds crush-visuals-egui or serves web UI
```

## With parser / CAST / CASM

Do not make `crush-visuals-core` depend directly on heavy compiler crates at first.

Instead use adapters:

```rust
pub trait SourceAdapter {
    fn parse_to_graph(&self, source: &str, view: VisualView) -> Result<VisualGraph>;
}
```

Then in the main Crush workspace:

```rust
struct RealCrushAdapter;

impl SourceAdapter for RealCrushAdapter {
    fn parse_to_graph(&self, source: &str, view: VisualView) -> Result<VisualGraph> {
        let ast = crush_parser::parse(source)?;
        Ok(ast_to_visual_graph(ast, view))
    }
}
```

## Event model

Every VM step should optionally carry a `node_id` that maps back to source/AST/CAST/CASM.

```json
{
  "t_ms": 42,
  "fiber": "main",
  "kind": "vm_step",
  "node_id": "map_7",
  "instruction": "MUL R1, R1, 2",
  "values": { "input": 45, "output": 90 }
}
```

This allows the visual UI to highlight the same operation in every lens.
