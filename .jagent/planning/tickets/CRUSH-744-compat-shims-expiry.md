# CRUSH-744 — Compat shims carry an expiry date, checked in CI

| Field | Value |
|-------|-------|
| **ID** | CRUSH-744 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | Tooling |
| **Assignee** | unassigned |
| **Dependencies** | none |
| **Estimated effort** | S |
| **Filed by** | claude — 2026-12-23 review (study of anomalyco/blood) |

## Problem

Retired names stay around with no date for removal: the `crush-cson-shim` crate, the `cson.parse` alias, crush-pkg's legacy `[permissions]` section. Blood's house rule refuses a compat shim unless it carries `compat: expires: YYYY-MM-DD (#issue)` within 30 days, enforced by a checker.

## Success criteria

- [ ] A marker comment (for example `// compat: expires: 2027-03-31 (#NNN)`) on every shim, alias and legacy path.
- [ ] An xtask check, run in CI, fails on an expired marker and lists unmarked known shims.
- [ ] The three shims above get a marker and an issue each, or are removed before 1.0.

## Files to modify

- `xtask/src/` — the check
- `crates/crush-cson-shim/`, `crates/crush-lang-sdk/src/effects.rs` (`cson.parse`), `crates/crush-pkg/src/manifest.rs` (`[permissions]`)

## Non-goals

- Blood's 30-day limit; pick a window that fits the release cadence.
