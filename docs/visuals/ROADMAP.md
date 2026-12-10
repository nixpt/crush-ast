# Roadmap

## Phase 0 — Scaffold

- Workspace
- Core graph schema
- CLI skeleton
- Example source and trace
- DOT export
- Design docs

## Phase 1 — Static source graph

- Connect to real Crush parser
- AST mind map output
- Source spans
- Scope tree
- Pipeline/dataflow lowering

## Phase 2 — Runtime trace overlay

- VM event stream format
- Fiber state timeline
- Step/continue/breakpoint events
- Value overlays on nodes and edges
- Capability check events

## Phase 3 — GUI MVP

**Phase 3 ticket:** VISUALS-3 (see [TICKETS/VISUALS-3-phase-3-native-gui.md](../../TICKETS/VISUALS-3-phase-3-native-gui.md)); floor version: `arniko-mustang v0.2.99`; the [boundary doctrine](VISUAL_MODEL.md) applies — mustang receives a finished `vello::Scene`, bliss owns DOM/layout/text-shaping, the only sanctioned path is arniko's `reactive` feature plus `VelloWindowRenderer::set_scene_effects(...)` feeding `MustangCompositor::apply_scene_effects`. No patch that crosses the four-axis constraint (no WGPU submission in egui, no DOM walking in mustang, no layout in arniko, no text-shaping in bliss) is acceptable.

- egui desktop shell
- source pane
- graph pane
- timeline pane
- watch pane
- synchronized selection

## Phase 4 — Crush debugger integration

- `crush debug --visual`
- CASM instruction stream
- VM registers
- heap/stack view
- breakpoints from visual nodes

## Phase 5 — Exosphere/NanoVM integration

- capsule topology
- IPC/message graph
- capability route explorer
- remote Mycelium node view
- distributed trace stitching
