# CRUSH-743 — Every diagnostic has a stable code, and `--json` carries a fix where there is one

| Field | Value |
|-------|-------|
| **ID** | CRUSH-743 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | Tooling |
| **Assignee** | unassigned |
| **Dependencies** | none |
| **Estimated effort** | M |
| **Filed by** | claude — 2026-12-23 review (study of anomalyco/blood) |

## Problem

Agents and editors act on diagnostics best when each one has a stable code and a machine-applicable fix. Blood's `--json check` gives sorted diagnostics with stable snake_case codes and a fix for each, and judges diagnostic changes with agent evals. crush-diagnostics has a `code` field on the wire format, but not every diagnostic sets a stable one, and there is no fix field.

## Success criteria

- [ ] An inventory of every diagnostic the frontend, compiler, crush-pkg and the VM emit, each with a stable code; a test fails when a new diagnostic has none.
- [ ] The JSON format gains an optional fix (replacement span and text, or a command such as the line to add to `capsule.toml`), filled where the fix is unambiguous.
- [ ] Output is sorted deterministically.

## Files to modify

- `crates/crush-diagnostics/src/` — wire format
- emit sites in `crush-frontend`, `crush-lang-sdk`, `crush-pkg`

## Non-goals

- Agent evals for wording.
