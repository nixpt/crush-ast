# CRUSH-746 — Optional `needs` annotations: a function declares its capabilities, the compiler checks the claim

| Field | Value |
|-------|-------|
| **ID** | CRUSH-746 |
| **Priority** | P5 |
| **Status** | Backlog |
| **Phase** | Capabilities |
| **Assignee** | unassigned |
| **Dependencies** | none; per-function results already exist in `cap_inference.rs` |
| **Estimated effort** | M |
| **Filed by** | claude — 2026-12-23 review (study of anomalyco/blood) |

## Problem

Blood functions declare what they touch (`fn f() -> T needs { std.sys.Fs }`). Crush is dynamic, so this can't be a type, but a documented, checked claim is still useful for reviewers and for per-dependency limits: `crush-vm/src/cap_inference.rs` already computes capability use per function over reachable code.

## Success criteria

- [ ] `fn f() needs { fs.read, net.http } { … }` (syntax to settle) parses; functions without it are unchanged.
- [ ] The compiler compares the claim with what `cap_inference` finds for the function and its callees, and reports use beyond the claim (warning first, error under a strict flag).
- [ ] `crush-pkg check --json` includes declared vs inferred per function.

## Files to modify

- `crates/tree-sitter-crush/grammar.js`, `crates/crush-frontend/src/parser/`
- `crates/crush-vm/src/cap_inference.rs`
- `crates/crush-pkg/src/capcheck.rs`

## Non-goals

- Run-time enforcement per function.
