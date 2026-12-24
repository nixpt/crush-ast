# CRUSH-742 — Step budgets per test or function (`@budget`), instead of wall-clock checks in CI

| Field | Value |
|-------|-------|
| **ID** | CRUSH-742 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | Tooling |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-739, CRUSH-41 |
| **Estimated effort** | S–M |
| **Filed by** | claude — 2026-12-23 review (study of anomalyco/blood) |

## Problem

Wall-clock limits in tests are flaky on shared CI machines. Blood's `@budget(max_steps:, max_heap_allocs:)` limits a function or test by work done, and they replaced wall-clock checks in their own tests with it.

## Success criteria

- [ ] `@budget(max_steps: N)` on a `test` block (and optionally a function) fails the test when exceeded, with the count used.
- [ ] An allocation count is available once CRUSH-235's accounting exists.
- [ ] Deterministic: the same program always uses the same number of steps on the same engine.

## Files to modify

- `crates/crush-frontend/` — the annotation
- `crates/crush-vm/src/vm.rs` — `Quotas` per test

## Non-goals

- Run-wide fuel (CRUSH-41).
