# CRUSH-129a — A top-level call that wraps `main()` (`print(main())`) still recurses into `fn main`

| Field | Value |
|-------|-------|
| **ID** | CRUSH-129a |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | M1 — correctness |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-129 (residue) |
| **Estimated effort** | S |
| **Filed by** | claude — 2026-12-23 review (hit while writing VM benchmarks), at `main` `53807f6` |

## Problem

CRUSH-129 drops a bare top-level `main()` statement when top-level statements are merged into an explicit `fn main` (`is_bare_main_call` in `crates/crush-frontend/src/parser/mod.rs`). Any other top-level statement that calls `main` is still merged into `main`'s body, so `main` calls itself until the call-depth quota (256) trips.

## Reproduction

```crush
fn main() { return 1 }
print(main())
```

```bash
timeout 60 crush-run run repro.crush < /dev/null
```

Expected: prints `1` (or a compile error naming the stray call). Actual: call-depth quota exceeded.

## Success criteria

- [ ] The repro either prints `1` once or fails to compile with a message that names the top-level call of `main`.
- [ ] Decide and document which: running top-level code as a separate entry that may call `main`, or refusing any top-level reference to `main` when `fn main` exists.
- [ ] Tests for `print(main())`, `let x = main()` and `main()` inside a top-level `if`.

## Files to modify

- `crates/crush-frontend/src/parser/mod.rs`

## Non-goals

- Changing the CRUSH-12 merge for programs that don't reference `main`.
