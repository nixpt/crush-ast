# CRUSH-689 — Cycle-safe values, VM memory quota, parser depth for binary chains, wall clock inside long instructions

| Field | Value |
|-------|-------|
| **ID** | CRUSH-689 |
| **Issue** | https://github.com/nixpt/crush-ast/issues/689 |
| **Priority** | P1 — release blocker for the crush_vm wheel |
| **Status** | Backlog |
| **Phase** | Runtime hardening |
| **Assignee** | unassigned |
| **Dependencies** | — |
| **Estimated effort** | L |
| **Found by** | gorkhali (CRUSH-PYHOST security review, #684) |

## Problem

Hardening: resource limits for guest programs. Some ordinary programs can exhaust the stack or allocator before any quota applies. This matters most when the VM is embedded in a long-lived host process, such as the crush_vm Python wheel.

Work:
- **Cycle-safe values:** printing, comparing, formatting and converting values to the host (Display/Debug/PartialEq/`value_to_py`) must handle self-referencing arrays and maps. Use a visited set keyed by Rc pointer, or a depth limit that returns a `VmError`.
- **Memory quota:** add a per-run byte budget (`Quotas::max_heap_bytes`). Route string concatenation, `make_range` and array growth through `try_reserve`, so a failed allocation is an error, not an abort.
- **Parser depth:** the nesting cap must also cover long left-associative binary chains (e.g. `a + b + c + ...`). Alternatively, make the affected compiler passes iterative.
- **Wall clock inside long instructions:** a single long-running instruction should observe the run deadline.

Found in the CRUSH-PYHOST security review by **gorkhali** (see #684); detailed repros are kept in the private review.

## Success criteria

- [ ] Printing/comparing/returning a self-referencing array or map yields a VmError, not a crash
- [ ] `Quotas::max_heap_bytes` enforced; failed growth is a VmError (no allocator abort)
- [ ] A 200k-term left-associative chain is a compile error, not a crash (CLI and compile_source)
- [ ] A single long instruction observes the wall-clock deadline
- [ ] Tests on scheduler and PortableVm

## Notes

Detailed reproductions are kept in the private review (not in this repo). Blocks the first crush-vm PyPI release
where noted in docs/research/CRUSH-PYHOST.md.
