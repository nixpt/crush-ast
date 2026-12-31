# CRUSH-728 — Compiler analyses walk CAST directly instead of serialized JSON

| Field | Value |
|-------|-------|
| **ID** | CRUSH-728 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | M10 — Performance ceiling |
| **Assignee** | unassigned |
| **Dependencies** | none; related to CRUSH-106 |
| **Estimated effort** | M |
| **Filed by** | claude — 2026-12-23 review (perf pass), measured at `main` `53807f6` |

## Problem

`rebound_names`, `enter_function_scope` and `boxed_names` serialize each function body to `serde_json::Value` and walk the JSON. PR #740 makes that happen once per body instead of twice, but the serialization and the drop of the trees are still about a fifth of compile time on many small functions. The JSON walk is deliberate: a new node kind can't slip past an analysis unseen.

## Success criteria

- [ ] The analyses walk CAST through a visitor that keeps the same guarantee: adding a CAST node kind fails to compile until every analysis handles it (exhaustive match, no `_ =>` arm).
- [ ] Analysis results are identical on the conformance corpus and `examples/` (compare the produced bytecode).
- [ ] Roughly 20% less compile time on the many-small-functions bench; quote the result.

## Files to modify

- `crates/crush-frontend/src/compiler.rs`
- `crates/crush-cast/` — the visitor, if it lives there

## Non-goals

- Changing CASM's serialized form (CRUSH-106 covers CASM args).
