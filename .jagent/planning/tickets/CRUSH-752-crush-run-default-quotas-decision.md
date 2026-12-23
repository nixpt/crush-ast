# CRUSH-752 — Decide crush-run's default step and wall-clock quotas

| Field | Value |
|-------|-------|
| **ID** | CRUSH-752 |
| **Priority** | P3 |
| **Status** | Backlog — waits on a maintainer decision |
| **Phase** | Tooling |
| **Assignee** | unassigned |
| **Dependencies** | PR #737 (part c of #723: the quota error names the flag that raises it) |
| **Estimated effort** | XS once decided |
| **Filed by** | claude — 2026-12-23 review (#723 parts a and b) |

## Problem

#723 asked three things about crush-run's quotas. PR #737 does part (c): a quota error now says how to lift it (`--max-steps N` or `unlimited`, and the same for `--max-wall-ms`). Parts (a) and (b) are a policy choice: whether the default `max_steps` (1,000,000) and `max_wall_time_ms` (30,000) suit `crush run` on a developer's own scripts, or should differ between `crush run` and embedders.

## Success criteria

- [ ] A recorded decision (in `.dejavue/decisions.md`) on the CLI defaults, with the reasoning.
- [ ] If the defaults change: `Quotas::default` vs CLI defaults are separated so embedders keep conservative limits, docs and `--help` updated, CHANGELOG entry.

## Files to modify

- `crates/crush-lang-sdk/src/bin/crush-run.rs`
- `crates/crush-vm/src/vm.rs` — only if `Quotas::default` changes

## Non-goals

- Fuel accounting (CRUSH-41).
