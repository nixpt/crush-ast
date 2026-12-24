# CRUSH-751 — crush-debug flag parity with crush-run; `TermGuard::install` re-chains hooks on every call

| Field | Value |
|-------|-------|
| **ID** | CRUSH-751 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | Tooling |
| **Assignee** | unassigned |
| **Dependencies** | PR #738 (fixes the rest of #731) |
| **Estimated effort** | S–M |
| **Filed by** | claude — 2026-12-23 review (#731 leftovers not done in PR #738) |

## Problem

PR #738 makes crush-debug honour `--cap` and installs TermGuard in crush-pkg and crush-repl. Two parts of #731 are left:

- crush-debug still lacks `--tcp`, `--tcp-listen`, `--term`, `--codebase`, `--gpu` and `--max-wall-ms`, which crush-run has.
- `TermGuard::install` chains the panic and signal hooks again on every call, so a long-lived process that installs it twice runs the restore twice.

## Success criteria

- [ ] crush-debug accepts the same run flags as crush-run, ideally from one shared argument struct so they can't drift again.
- [ ] `TermGuard::install` is idempotent; a test installs it twice and checks the hook runs once.

## Files to modify

- `crates/crush-lang-sdk/src/bin/crush-debug.rs`, `crush-run.rs`
- `crates/crush-lang-sdk/src/term.rs` — `TermGuard`

## Non-goals

- New debugger features.
