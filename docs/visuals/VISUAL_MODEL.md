# Crush Visual Model

`crush-visuals` uses a hybrid structure instead of forcing every program into one metaphor.

## Core idea

A Crush program has several shapes at once:

```text
source code        -> text
AST / scopes       -> mind map / tree
expressions        -> dataflow graph
compiler pipeline  -> train track
runtime topology   -> city / subway / service map
VM internals       -> PCB / circuit board
memory             -> object graph
capabilities       -> permission tree
execution          -> timeline
```

So the debugger should not ask “which one is correct?” It should keep one canonical graph and render it through multiple lenses.

## Hybrid layers

### 1. AST Mind Map

Best for syntax, nesting, scope, declarations, and source navigation.

```text
Program
├── Let users
│   └── Pipeline
├── If users.len() > 0
│   ├── save(users)
│   └── log("no users")
├── spawn update_cache
└── await sync_remote
```

### 2. Dataflow / Blueprint

Best for expressions, pipelines, transformations, and live values.

```text
read_users -> filter(active) -> map -> sort -> condition -> save/log
```

### 3. Compiler Train Track

Best for showing how source becomes executable VM instructions.

```text
Source -> Parser -> AST -> Type Check -> CAST -> CASM -> VM
```

### 4. Runtime City / Topology

Best for Crush capsules, fibers, IO, IPC, storage, networking, and distributed nodes.

```text
Network District  <-> Message Hub <-> Compute District
Storage District  <-> Message Hub <-> Remote District
```

### 5. VM PCB Board

Best for low-level debugging: registers, instruction pointer, heap, flags, CASM blocks.

```text
Registers -> Current Instruction -> Heap / Stack / Flags
```

### 6. Timeline

Best for time travel debugging.

```text
main:        read ---- filter ---- map ---- save
cache fiber:                 spawn ---- update_cache
remote:                         wait ---- recv ---- done
```

### 7. Capability Tree

Best for security debugging.

```text
Capsule main
├── fs
│   ├── read
│   └── write
├── net
│   ├── tcp
│   └── http
└── ipc
    ├── send
    └── recv
```

## Canonical graph

The canonical graph is intentionally generic:

```text
VisualGraph
├── nodes
├── edges
├── groups
└── metadata
```

Renderers decide whether the same node appears as:

- a branch in a mind map
- a blueprint block
- a city building
- a PCB chip
- a timeline event
- a permission node

## Event overlays

Runtime traces are overlays on top of static graphs.

Examples:

- highlight current AST node
- show value entering a dataflow edge
- show VM instruction pointer
- show capability check result
- show fiber blocked/running/waiting
- show heap allocations and frees

## MVP integration points

The actual Crush integration should expose:

```rust
trait CrushAstProvider {
    fn ast_graph(&self, source: &str) -> VisualGraph;
}

trait CrushCastProvider {
    fn cast_graph(&self, source: &str) -> VisualGraph;
}

trait CrushCasmProvider {
    fn casm_graph(&self, source: &str) -> VisualGraph;
}

trait CrushTraceProvider {
    fn execution_trace(&self, run_id: RunId) -> ExecutionTrace;
}
```

## CLI UX

```text
crush-visuals graph main.crush --view ast
crush-visuals graph main.crush --view dataflow
crush-visuals graph main.crush --view hybrid
crush-visuals dot main.crush --out graph.dot
crush-visuals trace run.trace.json --out timeline.json
crush-visuals serve main.crush
```

## Debugger UX

```text
crush debug main.crush --visual
crush debug main.crush --visual=dataflow
crush debug main.crush --visual=timeline
crush debug main.crush --visual=capabilities
```

## Design rule

Use the simplest metaphor for the current question:

| Question | Best view |
|---|---|
| What is this syntax doing? | AST Mind Map |
| Where does this value come from? | Dataflow |
| What did the compiler generate? | Compiler Pipeline / CASM |
| Why is my fiber blocked? | Timeline / Runtime Topology |
| Why was access denied? | Capability Tree |
| What is the VM doing? | PCB Board |
| Who is talking to whom? | Runtime City |
