# CRUSH-724 — Compiler peephole pass and superinstructions for common loop shapes

| Field | Value |
|-------|-------|
| **ID** | CRUSH-724 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | M10 — Performance ceiling |
| **Assignee** | unassigned |
| **Dependencies** | none; pairs with CRUSH-720 |
| **Estimated effort** | M |
| **Filed by** | claude — 2026-12-23 review (perf pass), measured at `main` `53807f6` |

## Problem

One iteration of `while i < n { … i = i + 1 }` is 13 VM steps today. Sequences like `LOAD x; PUSH k; LT; JZ` and `LOAD i; PUSH 1; ADD; STORE i` repeat in every loop.

## Success criteria

- [ ] A peephole pass after code generation fuses the most common sequences (compare-and-branch on a local and a constant, increment a local) into superinstructions, or rewrites them into fewer existing ones.
- [ ] 20–30% fewer steps on loop benches is the expected range; quote the measured result.
- [ ] Every engine that runs CVM1 handles the new opcodes, or the pass is off for that target; the differential harness stays green.
- [ ] `--stats` step counts change only where the pass applies, and the change is noted in the CHANGELOG (step quotas count steps).

## Technical approach

- Find the top sequences by counting instruction pairs and triples over `examples/` and the conformance corpus first.
- New opcodes go through the load-time opcode walk like every other.

## Files to modify

- `crates/crush-lang-sdk/src/compile.rs` or a new pass beside it
- `crates/crush-vm/src/bytecode.rs`, `scheduler.rs`, `portable_vm.rs`

## Non-goals

- A general optimizer (CRUSH-60 covers JIT passes).
