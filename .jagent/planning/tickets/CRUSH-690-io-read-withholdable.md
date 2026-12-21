# CRUSH-690 — io.read / io.read_line withholdable, no process-wide read-ahead, deadline-bounded

| Field | Value |
|-------|-------|
| **ID** | CRUSH-690 |
| **Issue** | https://github.com/nixpt/crush-ast/issues/690 |
| **Priority** | P1 — release blocker for the crush_vm wheel |
| **Status** | Backlog |
| **Phase** | Runtime hardening |
| **Assignee** | unassigned |
| **Dependencies** | — |
| **Estimated effort** | M |
| **Found by** | gorkhali (CRUSH-PYHOST security review, #684) |

## Problem

Hardening: guest reads of process stdin (`io.read` / `io.read_line`).

The registry convention now treats these as **non-ambient**: a host must be able to withhold them.

Work:
- Make `io.read` and `io.read_line` withholdable in every embedding, including `run_capsule` in the crush_vm wheel. Default to empty input there, or expose stdin as an explicit named grant.
- Drop the process-wide read-ahead buffer, so a guest never consumes input the host has not given it.
- Bound each read by the run deadline.
- In the wheel, never block on input while holding the GIL.

Found in the CRUSH-PYHOST security review by **gorkhali** (see #684).

## Success criteria

- [ ] io.read / io.read_line can be denied in every embedding (run_blob, run_capsule, CLI)
- [ ] No process-wide read-ahead: host input not handed to the guest stays readable by the host
- [ ] Reads end at the run deadline
- [ ] Wheel: no blocking read while holding the GIL

## Notes

Detailed reproductions are kept in the private review (not in this repo). Blocks the first crush-vm PyPI release
where noted in docs/research/CRUSH-PYHOST.md.
