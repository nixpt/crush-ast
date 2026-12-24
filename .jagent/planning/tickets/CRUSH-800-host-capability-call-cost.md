# CRUSH-800 — Host capabilities declare what a call costs, in steps

| Field | Value |
|-------|-------|
| **ID** | CRUSH-800 |
| **Priority** | P2 |
| **Status** | Done |
| **Phase** | M7 |
| **Assignee** | rocinante |
| **Dependencies** | PR #743 (`CAP_CALL` resolved once per run), which is stacked on PR #740 |
| **Estimated effort** | S |
| **Filed by** | rocinante, 2026-12-23 |

## Problem

`CAP_CALL` counts as one step whatever the host does behind it: a `math.abs` and a multi-megabyte
fetch cost a program the same. An embedder that prices work in steps has no way to say that some of
its capabilities are more expensive than others.

## Success criteria

- [x] `HostCap::cost()` declares a fixed cost per call and a rate for the size of the result. The
      default is free, so existing capabilities, programs and step counts don't change.
- [x] The scheduler and `PortableVm` charge it in `CAP_CALL`, against `Quotas::max_steps`, and report
      it in `VmResult::steps`. Both stop at the same budget.
- [x] The fixed part is charged before the call, so a call the budget can't cover never runs.
- [x] The size part is charged once a result comes back, for a call that parks
      (`HostCap::start_async`) too. A failed call pays only the fixed part.
- [x] Running out is `VmError::StepQuota`, not catchable, as for instructions.
- [x] `crush-lang-sdk`'s effects wrapper forwards the cost of the handler it wraps.

## Technical approach

- `crates/crush-vm/src/host_cost.rs`: `HostCapCost { fixed, per_kib }`, the size of a result in bytes
  (`result_bytes`), and the one `charge` both engines call.
- The rate is per KiB, not per byte: at one step per byte, the smallest whole rate, a 1 MiB result
  would use up the default budget. `per_kib = 1024` is one step per byte.
- A method on `HostCap`, not a field of `HostCapSpec`: a new field would break every embedder that
  builds the struct.

## Files to modify

- `crates/crush-vm/src/host_cost.rs` (new), `host.rs`, `scheduler.rs`, `portable_vm.rs`
- `crates/crush-lang-sdk/src/effects.rs`: `Declared` forwards `cost`

## Non-goals

- Prices for the capabilities `crush-lang-sdk` ships. They all stay free: choosing numbers changes
  how far existing programs get on the default budget, which is a separate decision.
- The `AI_*` and `DOM_*` opcodes, which call their handlers without `CAP_CALL`.
- FastVM, the JIT and AOT, which don't run on `Quotas::max_steps`.

## Resolution

Done 2026-12-23. Tests: `crates/crush-vm/src/tests/host_cost.rs` runs every case on both engines;
unit tests in `host_cost.rs`; the wrapper test is in `crates/crush-lang-sdk/src/effects.rs`.
