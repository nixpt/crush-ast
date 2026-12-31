# CRUSH-732 — Compile-time refcount elision and reuse of uniquely owned containers (Perceus-style)

| Field | Value |
|-------|-------|
| **ID** | CRUSH-732 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | M10 — Performance ceiling |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-731 |
| **Estimated effort** | L |
| **Filed by** | claude — 2026-12-23 review (memory-model study; the study's write-up is still in progress) |

## Problem

The question was whether Crush should become "memory safe like Rust". The interpreter is already safe Rust and frees values deterministically, so the part of Rust's model that would still help is removing run-time refcount and copy work. All memory management together (clones, malloc/free, memcpy, `Rc` drops) measured 6–16% of instructions across fib, arrays, closures, maps and strings, so that is the ceiling. Rust-style ownership with a borrow checker would break JS and Python semantics and existing scripts that alias arrays and maps, for that same ceiling.

## Success criteria

- [ ] A liveness pass marks a variable's last use, and the compiler emits a move there instead of a copy plus a later drop.
- [ ] A uniquely owned container is updated in place (push, set) instead of copied.
- [ ] Program behavior is unchanged on the conformance corpus and the differential harness.
- [ ] Measured against the 6–16% ceiling above.

## Technical approach

- Follow Perceus (Koka) / Lean 4: "last use is a move", reuse on unique ownership.
- Keep real ownership opt-in where COSM already has it: `value(move)` Kinds for the Rust frontend and typed code for AOT.

## Files to modify

- `crates/crush-frontend/src/compiler.rs` — liveness and move emission
- `crates/crush-vm/src/bytecode.rs`, `scheduler.rs` — a move form of `LOAD` if needed

## Non-goals

- A borrow checker or ownership annotations for dynamic Crush code.
