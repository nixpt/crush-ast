# CRUSH-745 — Docs that drift from code fail a test; a size budget for AGENTS.md / CLAUDE.md

| Field | Value |
|-------|-------|
| **ID** | CRUSH-745 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | Tooling |
| **Assignee** | unassigned |
| **Dependencies** | none |
| **Estimated effort** | S–M |
| **Filed by** | claude — 2026-12-23 review (study of anomalyco/blood; backlog pass) |

## Problem

Hand-kept counts and lists in docs go stale: the workspace-member count in `CLAUDE.md` / `AGENTS.md` and the README's crate list were wrong until PR #736. Blood fails "drift tests" when docs and code disagree, forbids copying inventories into Markdown (`blood map` / `blood show` read the live index instead), and keeps `AGENTS.md` under a size budget.

## Success criteria

- [ ] A test checks the facts docs state about the workspace (member count, crate list, CLI tools that print `--version`) against `cargo metadata`, and fails with the line to fix.
- [ ] `CLAUDE.md` and `AGENTS.md` stay under an agreed size (they are about 6.6 KB and 7.2 KB today), checked in CI.
- [ ] Where a doc lists something `crush-index` can answer, the doc points at the query instead.

## Files to modify

- `xtask/src/` or `crates/*/tests/` — the drift test
- `CLAUDE.md`, `AGENTS.md`, `README.md`

## Non-goals

- Generating docs from code wholesale.
