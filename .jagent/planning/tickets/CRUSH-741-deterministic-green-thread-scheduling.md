# CRUSH-741 — Deterministic, seeded green-thread scheduling and a virtual clock for tests

| Field | Value |
|-------|-------|
| **ID** | CRUSH-741 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | Concurrency |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-739; see `docs/design/ASYNC-CONCURRENCY-RFC.md` |
| **Estimated effort** | M |
| **Filed by** | claude — 2026-12-23 review (study of anomalyco/blood) |

## Problem

Concurrency bugs are hard to reproduce. Blood runs concurrency tests on a deterministic fiber scheduler with a virtual clock. crush-vm's scheduler is already single-threaded round-robin, so a seeded interleaving is a small step.

## Success criteria

- [ ] A test (or `crush-run --schedule-seed N`) picks the next runnable green thread from a seeded generator instead of strict round-robin; the same seed gives the same interleaving.
- [ ] Sleeps and timeouts in tests use a virtual clock that advances when every thread is blocked.
- [ ] A failing interleaving is reported with its seed, and the seed replays it.
- [ ] The RFC records Blood's structured shape (`scope`, `race`, `with_timeout`, cancelling always joins) next to CRUSH-729.

## Files to modify

- `crates/crush-vm/src/scheduler.rs` — runnable-thread choice
- `crates/crush-lang-sdk/src/` — virtual clock backend
- `docs/design/ASYNC-CONCURRENCY-RFC.md`

## Non-goals

- `parallel_map` OS-thread workers.
