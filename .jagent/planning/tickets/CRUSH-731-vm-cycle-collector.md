# CRUSH-731 — Reclaim reference cycles in the scheduler VM and PortableVm (trial-deletion cycle collector)

| Field | Value |
|-------|-------|
| **ID** | CRUSH-731 |
| **Priority** | P2 |
| **Status** | Backlog |
| **Phase** | M7 — Runtime hardening |
| **Assignee** | unassigned |
| **Dependencies** | none. Related: CRUSH-121 (FastVM/JIT arena GC), CRUSH-251 (JS object model; its design note asks for this choice), CRUSH-235 / CRUSH-689 (memory quota) |
| **Estimated effort** | M |
| **Filed by** | claude — 2026-12-23 review (memory-model study; the study's write-up is still in progress) |

## Problem

The default engines free values by reference counting (`Rc`), which never frees a cycle. The design notes accept that until CRUSH-121 (`cosm_rt.rs:49`, object-model.md §8). Cycles are common in ordinary code: a self-recursive closure holds its own cell, JS class instances with parent pointers, `o.self = o`, `a.push(a)`, Kinds with their methods. A one-shot `crush-run` is short-lived, but an embedder or server that runs many programs in one process keeps every cycle.

## Success criteria

- [ ] Cycles among arrays, vectors, sets, lists, maps, cells, functions and records are freed on the scheduler and PortableVm.
- [ ] A mistake can only keep garbage alive, never free a live value (no root scanning).
- [ ] One collection runs when a run ends, so embedders get the memory back between programs.
- [ ] Tests for each cycle shape above, under a stress mode that collects at every instruction.
- [ ] Measured: cost on cycle-free benches (fib, arrays, maps, closures) and memory on cycle-heavy loops.

## Technical approach

- CPython-style trial deletion over containers registered as `Weak` when they are made: count references between registered containers, keep everything whose `strong_count` is higher (held from outside) and what it reaches, and clear the rest so refcounting frees them.
- Collect between instructions when the registry has doubled since the last collection (at least 10,000 entries), via one safepoint check in `run_from`'s step loop.
- Switches for tests and diagnosis: off, stats, stress (environment variables or `Quotas` fields).
- A prototype exists (not pushed): `crates/crush-vm/src/cycles.rs`, about 330 lines, with one-line registrations in `Value::new_*`, `MAKE_CLOSURE`, `CELL_NEW` and record construction. Expect a small conflict with PR #740's `run_from` loop.
- Why not a tracing GC (CRUSH-121's direction): it must find every root, including values held on the Rust stack by host capabilities, other green threads and embedders; trial deletion needs no roots.

## Files to modify

- `crates/crush-vm/src/cycles.rs` (new)
- `crates/crush-vm/src/vm.rs` — `Value::new_*` registrations
- `crates/crush-vm/src/scheduler.rs`, `portable_vm.rs` — safepoint, end-of-run collection
- `crates/crush-vm/src/cosm_rt.rs` — record construction

## Non-goals

- FastVM and JIT (CRUSH-121).
- Removing refcounting (see CRUSH-732 for compile-time refcount elision).
