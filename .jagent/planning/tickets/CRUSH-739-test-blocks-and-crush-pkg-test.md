# CRUSH-739 — `test "name" { … }` blocks and `crush-pkg test`, with swappable host services

| Field | Value |
|-------|-------|
| **ID** | CRUSH-739 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | Tooling |
| **Assignee** | unassigned |
| **Dependencies** | none |
| **Estimated effort** | L |
| **Filed by** | claude — 2026-12-23 review (study of anomalyco/blood) |

## Problem

Crush has no test construct. Suites are programs that call `crush-run` as a subprocess (for example `tools/errand/tasks/selftest.crush`). Blood has `test "name" { … }` blocks, and tests replace the real file system, clock, stdio and random with in-memory or fixed ones (`provide { MemFs }`, `Clock.Fixed`, `Stdio.Capture`, `Random.Fixed`) without mocks. Most of the Rust side already exists in Crush: `crates/crush-lang-sdk/src/fs_backend.rs` has `MemFs`.

## Success criteria

- [ ] The grammar and parser accept `test "name" { … }` at the top level; normal builds leave tests out.
- [ ] `crush-pkg test` (and `crush-run test file.crush`) runs each test in its own VM with safe defaults: `MemFs`, a fixed clock, captured stdio and seeded random. A test opts into a real service explicitly.
- [ ] A failing assertion names the test, file and line; `--json` output for CI; exit status non-zero on failure.
- [ ] `--filter NAME` runs a subset.
- [ ] The errand selftest suite moves to `test` blocks as the first real user.

## Files to modify

- `crates/tree-sitter-crush/grammar.js` and `crates/crush-frontend/src/parser/` — syntax
- `crates/crush-pkg/src/main.rs` — the command
- `crates/crush-lang-sdk/src/` — fixed clock, captured stdio, seeded random backends beside `MemFs`

## Non-goals

- Property tests (CRUSH-740), deterministic scheduling (CRUSH-741), per-test budgets (CRUSH-742).
- Running only the tests a change can reach (a later step on `crush-index`).
