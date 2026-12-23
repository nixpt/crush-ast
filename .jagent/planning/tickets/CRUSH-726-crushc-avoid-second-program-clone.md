# CRUSH-726 — crushc: drop the second whole-program clone before annotation checks

| Field | Value |
|-------|-------|
| **ID** | CRUSH-726 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | M10 — Performance ceiling |
| **Assignee** | unassigned |
| **Dependencies** | PR #740 (removes the first clone, in `lower_and_check`) |
| **Estimated effort** | S |
| **Filed by** | claude — 2026-12-23 review (perf pass), measured at `main` `53807f6` |

## Problem

`crushc` clones the whole program before `enrich_cast` for the annotation checks. On a 3,000-function file `Program::clone` was about 7% of compile instructions before PR #740 removed the other clone; this one is worth about 3% more.

## Success criteria

- [ ] The annotation checks borrow the program, or run before it is consumed, with no clone.
- [ ] Bytecode output is byte-identical (`cmp`) on the generated big-file benches.

## Files to modify

- `crates/crush-lang-sdk/src/bin/crushc.rs`

## Non-goals

- Other compile-time work (see CRUSH-106, CRUSH-728).
