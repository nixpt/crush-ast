# CRUSH-727 — CLIs: skip freeing the program at process exit

| Field | Value |
|-------|-------|
| **ID** | CRUSH-727 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | M10 — Performance ceiling |
| **Assignee** | unassigned |
| **Dependencies** | none |
| **Estimated effort** | S |
| **Filed by** | claude — 2026-12-23 review (perf pass), measured at `main` `53807f6` |

## Problem

Dropping the compiler's JSON trees and the program at the end of `crushc` (and other one-shot CLIs) is a visible share of wall time on big inputs: dropping `serde_json::Value` trees was 18% of compile instructions on a 3,000-function file after PR #740. The process is about to exit, so the work is wasted.

## Success criteria

- [ ] `crushc`, `crush-compile` and `crush-run` (compile path) hand their large structures to `std::mem::forget` (or exit without dropping them) at the end of `main`, after all output is flushed.
- [ ] Library entry points are unchanged; this is only in the binaries.
- [ ] Measured: wall time on the 3,000 and 6,000 function benches.

## Files to modify

- `crates/crush-lang-sdk/src/bin/crushc.rs`, `crush-run.rs`, `crush-compile.rs`

## Non-goals

- Leaking anything in long-lived embedders.
