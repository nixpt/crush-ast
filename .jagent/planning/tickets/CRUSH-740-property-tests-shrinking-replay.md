# CRUSH-740 — Property tests: seeds, shrinking and replay tokens

| Field | Value |
|-------|-------|
| **ID** | CRUSH-740 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | Tooling |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-739 |
| **Estimated effort** | M |
| **Filed by** | claude — 2026-12-23 review (study of anomalyco/blood) |

## Problem

Blood runs a test that takes `(seed: u64)` for a few seeds, shrinks a failure, and prints a replay token; failing tokens are kept as regression tests. Crush has seeded random (`math.seed`, CRUSH-116) but nothing that drives a test from it.

## Success criteria

- [ ] A test that takes a seed runs seeds 0 to 7 by default (`--seeds N` for more, `--fuzz 30s` to search).
- [ ] A failure is shrunk and reported with a token; `crush-pkg test --replay TOKEN` reruns exactly that case.
- [ ] Optionally, the token carries the transcript digest so a replay can show it ran the same instructions.

## Files to modify

- `crates/crush-pkg/src/main.rs` — test runner
- stdlib generators for ints, strings, arrays and maps

## Non-goals

- Model checking.
