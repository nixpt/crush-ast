# CRUSH-725 — Pre-size each call frame's slots from the function's slot count

| Field | Value |
|-------|-------|
| **ID** | CRUSH-725 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | M10 — Performance ceiling |
| **Assignee** | unassigned |
| **Dependencies** | none |
| **Estimated effort** | S |
| **Filed by** | claude — 2026-12-23 review (perf pass), measured at `main` `53807f6` |

## Problem

Every call frame's `FrameSlots` grows its `Vec` from empty, although the number of slots a function uses is known when it is compiled.

## Success criteria

- [ ] The compiler records each function's slot count (manifest `FunctionEntry` or a side table), and CALL allocates the frame at that size.
- [ ] Old programs without the count still run.
- [ ] Measured on `fib` and a call-heavy bench.

## Files to modify

- `crates/crush-vm/src/vm.rs` — `FrameSlots`
- `crates/crush-vm/src/bytecode.rs` — where the count is carried
- `crates/crush-lang-sdk/src/compile.rs` — emit it

## Non-goals

- Changing the inline/`HashMap` split at 256 slots.
