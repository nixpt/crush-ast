# CRUSH-722 — Scheduler: run a slice of one thread's instructions in an inner loop

| Field | Value |
|-------|-------|
| **ID** | CRUSH-722 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | M10 — Performance ceiling |
| **Assignee** | unassigned |
| **Dependencies** | PR #740 |
| **Estimated effort** | M |
| **Filed by** | claude — 2026-12-23 review (perf pass), measured at `main` `53807f6` |

## Problem

After PR #740, `run_from` still does a thread-wake scan and quota bookkeeping between every two instructions, even though a green thread runs a 50-instruction slice before the scheduler switches. Callgrind put about a third of interpreter time in `run_from` itself on a plain loop.

## Success criteria

- [ ] Instructions of one thread's slice run in a tight inner loop; the wake scan and thread switch happen only at slice boundaries, yields, awaits and faults.
- [ ] Step counts, quota errors (including where they fire), the wall-clock check and transcripts are unchanged.
- [ ] 20–40% fewer instructions on loop-heavy benches is the expected range; quote the measured result.

## Technical approach

- Split `run_from` into an outer scheduler loop and an inner per-slice loop that returns on anything other than `Continue`/`Jump`.
- Keep the wall-clock check on its current cadence (every 1024 instructions) inside the inner loop.

## Files to modify

- `crates/crush-vm/src/scheduler.rs` — `run_from`

## Non-goals

- Changing the slice length or scheduling order.
