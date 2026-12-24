# CRUSH-721 — CAP_CALL: resolve each capability once per run (verdict, spec and handler per constant slot)

| Field | Value |
|-------|-------|
| **ID** | CRUSH-721 |
| **Priority** | P2 |
| **Status** | Backlog |
| **Phase** | M10 — Performance ceiling |
| **Assignee** | unassigned |
| **Dependencies** | PR #740 (the prototype is rebased on it); fits naturally with CRUSH-720 |
| **Estimated effort** | M |
| **Filed by** | claude — 2026-12-23 review (Blood study and perf pass), measured at `main` `53807f6` |

## Problem

A capability call costs about 2,250 machine instructions on the scheduler, against roughly 70 to 90 for an ordinary instruction after PR #740 (callgrind, 100k `math.abs` calls against the same loop without them):

| Part | Instr/call |
|---|---|
| SipHash of the capability name, about four lookups (declared set, `HostCaps::get`, `CapabilitySpec` map, one more) | ~1,000 |
| `effects::Declared` wrapper (`start_async` + `spec`) | ~760 |
| The capability itself (`MathAbsCap`) | ~560 |
| Name `String` clone from the constant pool, args `Vec`, malloc/free | ~300 |
| `wall::remaining_ms_checked` | ~120 |

Capability names in CAP_CALL are always constants, so all of the name-keyed work can be done once.

## Success criteria

- [ ] A per-run table indexed by constant-pool slot caches the permission verdict (allowed, not declared, denied), the built-in spec and the host handler, plus the per-call flags CAP_CALL recomputes today (text cap, index cap, VM built-in).
- [ ] CAP_CALL borrows the name from the constant pool instead of cloning it, and checks permission once, not twice.
- [ ] Runs with an expiring grant (`Quotas::allowed_caps_expiry`) never use cached verdicts, so expiry still takes effect mid-run. Computed names (`polyglot.<lang>`) use the uncached path.
- [ ] Refusal errors read exactly as before.
- [ ] Measured: host-cap call overhead, a built-in-heavy loop and a loop with no capability calls, before and after.

## Technical approach

- Draft PR #743 implements this (stacked on PR #740): a `CapGate` built once per run in a new `cap_gate.rs`, with `dispatch_cap` taking the verdict, spec and handler from the caller. On top of PR #740 it measured host-cap overhead 2,255 → 1,278 instructions per call (−43%), a 2M-call `str.len` loop −6.5% instructions (22–27% less wall time), and +1% instructions on code with no capability calls (within timing noise; the extra instructions are in `run_from`'s loop, not in `execute_one`).
- Next step past the prototype: give each built-in an integer id at load so `dispatch_cap` stops matching strings, and avoid the second dispatch through `effects::Declared` for host caps.
- If CRUSH-735 (dropping a grant at run time) lands, cached verdicts need invalidating, for example with a generation counter checked on the fast path.
- If per-dependency limits (CRUSH-733) reach the VM, the package lookup should be an index into this table (function entry → package via a sorted entry list, then a bitset of allowed caps), not another string hash.

## Files to modify

- `crates/crush-vm/src/scheduler.rs` — CAP_CALL arm, `dispatch_cap` parameters, gate built in `run_from`
- `crates/crush-vm/src/cap_gate.rs` (new) — the table and its tests
- `crates/crush-lang-sdk/src/effects.rs` — the `Declared` double dispatch

## Non-goals

- Changing which capabilities are allowed: verdicts must match the uncached check exactly.
- PortableVm in the first PR (it shares `check_cap_permitted`, so it can follow).
