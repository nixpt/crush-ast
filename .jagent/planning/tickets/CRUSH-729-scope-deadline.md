# CRUSH-729 — A deadline on `scope {}` that cancels the scope's threads

| Field | Value |
|-------|-------|
| **ID** | CRUSH-729 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | Concurrency |
| **Assignee** | unassigned |
| **Dependencies** | none; see `docs/design/ASYNC-CONCURRENCY-RFC.md` |
| **Estimated effort** | M |
| **Filed by** | claude — 2026-12-23 review (VM comparison with exosphere's nanovm) |

## Problem

exosphere's nanovm had per-task watchdog deadlines and cancelled children when a parent finished. crush-vm has structured `scope {}`, which drains its children, and a whole-run wall clock, but no way to say "give these tasks 200 ms". Blood's `with_timeout` has the same shape.

## Success criteria

- [ ] `scope(timeout_ms: N) { … }` (spelling to settle in the RFC) cancels every thread started in the scope when the deadline passes, then raises a catchable timeout error at the scope.
- [ ] Cancelling always joins: no thread from the scope outlives it.
- [ ] Works on the scheduler and PortableVm; other engines refuse the operand loudly.
- [ ] Tests: a scope whose child loops forever returns the timeout error; a scope that finishes in time is unchanged.

## Technical approach

- An operand on `SCOPE_BEGIN` (it has none today) carrying the deadline, checked where the scheduler already checks the run's wall clock.

## Files to modify

- `crates/crush-vm/src/bytecode.rs` — `SCOPE_BEGIN` operand
- `crates/crush-vm/src/scheduler.rs`, `portable_vm.rs`
- `crates/crush-frontend/` — syntax
- `docs/design/ASYNC-CONCURRENCY-RFC.md`

## Non-goals

- nanovm's "restart" watchdog action.
