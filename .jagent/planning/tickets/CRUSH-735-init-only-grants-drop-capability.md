# CRUSH-735 — Init-only grants: let a running program give up a capability

| Field | Value |
|-------|-------|
| **ID** | CRUSH-735 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | Capabilities |
| **Assignee** | unassigned |
| **Dependencies** | none; touches CRUSH-721 and CRUSH-733 |
| **Estimated effort** | S–M |
| **Filed by** | claude — 2026-12-23 review (exosphere's `phase = "init-only"` grants) |

## Problem

A common pattern is: read config, then handle untrusted input. Today a program keeps every grant for the whole run. exosphere let a manifest mark a grant `phase = "init-only"` and dropped it on `init-complete`, but only in the daemon's record, so the running VM never actually narrowed. Crush can do it properly.

## Success criteria

- [ ] A VM-side `caps.drop("fs.read")` (name to settle) removes a capability for the rest of the run; later calls fail with the ordinary refusal.
- [ ] Optionally, manifest entries marked init-only are dropped automatically after a declared setup point.
- [ ] Dropping only narrows: nothing can add a capability back.
- [ ] Works with the cached capability verdicts of CRUSH-721 (for example a generation counter checked on the fast path) and with per-package limits (CRUSH-733).
- [ ] If the run is also under an OS sandbox (CRUSH-738), the OS layer narrows too (a second landlock restrict).

## Files to modify

- `crates/crush-vm/src/scheduler.rs`, `portable_vm.rs`, `vm.rs`
- `crates/crush-lang-sdk/src/` — the capability
- `crates/crush-pkg/src/manifest.rs` — init-only marking

## Non-goals

- exosphere's daemon-side registry.
