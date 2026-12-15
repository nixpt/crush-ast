# CRUSH-691 — Polyglot child processes must not outlive the wall-clock limit

| Field | Value |
|-------|-------|
| **ID** | CRUSH-691 |
| **Issue** | https://github.com/nixpt/crush-ast/issues/691 |
| **Priority** | P2 |
| **Status** | Backlog |
| **Phase** | Polyglot runtime |
| **Assignee** | unassigned |
| **Dependencies** | — |
| **Estimated effort** | M |
| **Found by** | gorkhali (CRUSH-PYHOST security review, #684) |

## Problem

Hardening: polyglot child processes and the wall-clock limit.

When a polyglot block's process tree outlives the timeout kill (for example a detached descendant still holding the output pipe), the run can last far beyond its wall-clock quota. This affects the CLI and the wheel's subprocess mode.

Work:
- Join the stdout/stderr reader threads with a deadline, then drop the pipes.
- Contain descendants: `PR_SET_CHILD_SUBREAPER`, a cgroup, or a pidfd sweep. A process group alone is not enough.

Relevant code: `crush-vm/src/scheduler.rs` reader joins.

Found in the CRUSH-PYHOST security review by **gorkhali** (see #684).

## Success criteria

- [ ] Reader threads joined with a deadline; the run ends within the wall quota plus a small grace
- [ ] Descendants contained (subreaper / cgroup / pidfd sweep); test with a detached descendant

## Notes

Detailed reproductions are kept in the private review (not in this repo). Blocks the first crush-vm PyPI release
where noted in docs/research/CRUSH-PYHOST.md.
