# CRUSH-723 — VM strings as shared values: `Value::Str(String)` → `Rc<str>` or a small-string type

| Field | Value |
|-------|-------|
| **ID** | CRUSH-723 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | M10 — Performance ceiling |
| **Assignee** | unassigned |
| **Dependencies** | none (easier after PR #740) |
| **Estimated effort** | L |
| **Filed by** | claude — 2026-12-23 review (perf pass and memory-model study), measured at `main` `53807f6` |

## Problem

Strings are owned values in the VM, so every `LOAD` or clone of a string copies it. In the memory-model measurements, most of the time spent in `Value::clone` is string copies (map keys, string loads), not refcounting: clone plus alloc/free/copy is 15.8% of instructions on a map-update loop and 15.9% on a string concat-and-compare loop.

## Success criteria

- [ ] String values are cheap to clone (`Rc<str>`, or a small-string type with an `Rc` spill), with copy-on-write where a string is mutated in place (PR #740's in-place `concat_values` must keep working).
- [ ] Every `Value::Str` match across crush-vm and crush-lang-sdk compiles and behaves the same; output and error text unchanged.
- [ ] Measured on the string, map and array benches before and after.

## Technical approach

- Start with `Rc<str>` plus `Rc::make_mut`-style append for the unique case; measure before trying a small-string representation.
- Map keys can share the same representation, so key lookups stop allocating.

## Files to modify

- `crates/crush-vm/src/vm.rs` — `Value`
- `crates/crush-vm/src/arithmetic.rs`, `scheduler.rs`, `portable_vm.rs` — string ops
- `crates/crush-lang-sdk/src/` — host caps that build or read strings

## Non-goals

- Interning every string.
