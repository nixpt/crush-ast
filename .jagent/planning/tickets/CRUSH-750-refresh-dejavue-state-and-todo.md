# CRUSH-750 — Refresh `.dejavue/state.md`, `.dejavue/handoff.md` and `.jagent/TODO.md`

| Field | Value |
|-------|-------|
| **ID** | CRUSH-750 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | Repo notes |
| **Assignee** | unassigned |
| **Dependencies** | none |
| **Estimated effort** | S |
| **Filed by** | claude — 2026-12-23 review (backlog pass) |

## Problem

`.dejavue/state.md`, `.dejavue/handoff.md` and `.jagent/TODO.md` stop at 2026-10-31 and describe 0.8/0.9; `main` is 0.15.5. `MILESTONES.caison` is current (2026-12-21), and the open GitHub issues are the real backlog signal, so an agent that reads these notes first starts from a two-month-old picture.

## Success criteria

- [ ] Each file either describes the current state (version, milestones, where the backlog lives) or is reduced to a pointer at `MILESTONES.caison`, `BACKLOG-INDEX.md` and the issue tracker.
- [ ] `.jagent/TODO.md` entries that became tickets or issues point at them (for example CRUSH-343).

## Files to modify

- `.dejavue/state.md`, `.dejavue/handoff.md`, `.jagent/TODO.md`

## Non-goals

- Rewriting the history in `.dejavue/decisions.md`.
