# CRUSH-749 — `js.method` on the AOT Rust and C backends

| Field | Value |
|-------|-------|
| **ID** | CRUSH-749 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | JS/TS parity spike |
| **Assignee** | unassigned |
| **Dependencies** | PR #739 |
| **Estimated effort** | M |
| **Filed by** | claude — 2026-12-23 review (backlog pass) |

## Problem

PR #739 lowers 30 callback-free JS String and Array methods to one `js.method` capability with node's semantics on the VM. AOT is loud on it for now (listed in `crates/crush-aot/tests/js_parity.rs`), so a JS program that uses those methods runs on the VM and refuses on AOT.

## Success criteria

- [ ] crush-aot (Rust) and crush-aotc (C) implement `js.method` with the same results as the VM: UTF-16 indices, JS whitespace, SameValueZero, `$&` substitutions, cycles in `join`.
- [ ] The AOT JS-parity harness covers every method; the loud entries in `js_parity.rs` go away.
- [ ] One shared implementation per backend family, per the "one capability, one implementation" rule; the Rust side reuses `crates/crush-vm/src/js_core.rs`.

## Files to modify

- `crates/crush-aot/`, `crates/crush-aotc/`
- `crates/crush-aot/tests/js_parity.rs` (the AOT parity list)

## Non-goals

- Callback methods (CRUSH-zorro-20).
