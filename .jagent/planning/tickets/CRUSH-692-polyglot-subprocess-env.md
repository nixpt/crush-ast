# CRUSH-692 — Subprocess polyglot: python3 -I, minimal env, fresh cwd

| Field | Value |
|-------|-------|
| **ID** | CRUSH-692 |
| **Issue** | https://github.com/nixpt/crush-ast/issues/692 |
| **Priority** | P2 |
| **Status** | Backlog |
| **Phase** | Polyglot runtime |
| **Assignee** | unassigned |
| **Dependencies** | — |
| **Estimated effort** | S |
| **Found by** | gorkhali (CRUSH-PYHOST security review, #684) |

## Problem

Hardening: the environment that subprocess polyglot blocks run in.

Today a block's child process inherits the parent's full environment and working directory, and `python3 -c` puts the working directory on `sys.path`.

Work:
- Run Python blocks with `python3 -I`.
- `env_clear()` plus a small allowlist; the block's declared inputs are passed explicitly.
- Run each child in a fresh temporary working directory.
- State plainly in the `--polyglot` help that fs grants do not apply to polyglot blocks: a block runs with the user's own authority.

Found in the CRUSH-PYHOST security review by **gorkhali** (see #684).

## Success criteria

- [ ] Python blocks run with -I; a module in the cwd is not importable
- [ ] Child env is cleared to an allowlist plus declared inputs
- [ ] Child cwd is a fresh temp dir
- [ ] --polyglot help states fs grants do not confine blocks

## Notes

Detailed reproductions are kept in the private review (not in this repo). Blocks the first crush-vm PyPI release
where noted in docs/research/CRUSH-PYHOST.md.
