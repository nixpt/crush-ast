# CRUSH-751 — crush-debug flag parity with crush-run; `TermGuard::install` re-chains hooks on every call

| Field | Value |
|-------|-------|
| **ID** | CRUSH-751 |
| **Priority** | P4 |
| **Status** | In Progress — everything but `--gpu` is done |
| **Phase** | Tooling |
| **Assignee** | rocinante |
| **Dependencies** | PR #738 (fixes the rest of #731) |
| **Estimated effort** | S–M |
| **Filed by** | claude — 2026-12-23 review (#731 leftovers not done in PR #738) |

## Problem

PR #738 makes crush-debug honour `--cap` and installs TermGuard in crush-pkg and crush-repl. Two parts of #731 are left:

- crush-debug still lacks `--tcp`, `--tcp-listen`, `--term`, `--codebase`, `--gpu` and `--max-wall-ms`, which crush-run has.
- `TermGuard::install` chains the panic and signal hooks again on every call, so a long-lived process that installs it twice runs the restore twice.

## Success criteria

- [ ] crush-debug accepts the same run flags as crush-run, ideally from one shared argument struct so they can't drift again. (All but `--gpu`; a test compares the two `--help` texts.)
- [x] `TermGuard::install` is idempotent; a test installs it twice and checks the hook runs once.

## Files to modify

- `crates/crush-lang-sdk/src/bin/crush-debug.rs`, `crush-run.rs`
- `crates/crush-lang-sdk/src/term.rs` — `TermGuard`

## Non-goals

- New debugger features.

## Resolution (all but `--gpu`)

- crush-debug takes `--codebase`, `--term`, `--tcp`, `--tcp-listen` and `--max-wall-ms`, and `--max-steps`
  accepts `unlimited`, all with crush-run's meaning. `takes_the_flags_crush_run_takes` fails when crush-run
  gains a flag crush-debug lacks, so the two can't drift without a decision. A shared argument struct is
  left out: it would rewrite crush-run's arguments while three open PRs edit that file.
- `--term` in a debugger needs one thing crush-run doesn't: a program stopped with raw mode on would leave
  the prompt with no echo and a dead Enter key. `term::suspend_raw` takes raw mode off while the debugger
  reads or writes, and puts it back when the program goes on.
- `TermGuard`: one panic hook per process however many guards there are; the first guard installs the signal
  handlers and the last one puts the previous dispositions back.
- `--gpu` stays open in #731: it needs a GPU to try out, and this was done on a machine without one.
