# CRUSH-780 — crush-web: exact `wasm-bindgen` pin, and a CI check that the excluded crates' lockfiles are current

| Field | Value |
|-------|-------|
| **ID** | CRUSH-780 |
| **Priority** | P2 |
| **Status** | In review |
| **Phase** | M6 |
| **Assignee** | rocinante |
| **Issue** | [#619](https://github.com/nixpt/crush-ast/issues/619), [#676](https://github.com/nixpt/crush-ast/issues/676) |
| **Dependencies** | none |
| **Estimated effort** | S |
| **Filed by** | rocinante — 2026-12-23, from the ranked backlog; reproduced on `main` `53807f6f` (0.15.5) |

## Problem

`crates/crush-web` is outside the workspace and has its own `Cargo.lock`.

- **#619:** the lock drifts. At 0.15.5 it still records 13 path crates at 0.15.0, so a clean checkout
  gets a modified lock on the first build and `cargo fetch --locked` refuses to run. The merge-time
  version bump refreshes the root `Cargo.lock` only.
- **#676:** `wasm-bindgen = "0.2"` lets a downstream build, which doesn't use our lock, pick a newer
  runtime than the CLI that generated the glue. The page then fails at `init()`.
- The CI check that existed greps the lock diff for `source`/`checksum` lines. It misses a new path
  crate and a changed dependency list between path crates, both of which break a `--locked` build.

## Reproduction

```bash
cd crates/crush-web && cargo fetch --locked   # error: cannot update the lock file ... because --locked was passed
```

## Success criteria

- [x] `crates/crush-web/Cargo.lock` is current and `--locked` builds and tests pass.
- [x] `wasm-bindgen = "=0.2.126"` in `crates/crush-web/Cargo.toml`.
- [x] CI fails when an excluded crate's lock no longer resolves as committed, and runs crush-web's
      tests with `--locked`.
- [x] The version bump refreshes the excluded crates' lockfiles: `scripts/bump-version.py`, run by
      `release.yml` after every merge (CRUSH-806), moves our crates in all three `Cargo.lock` files and
      checks each with `cargo metadata --locked`.

## Resolution

- `scripts/check-excluded-locks.py` resolves every crate in the root `exclude` list and compares the
  parsed lock with the committed one. Any difference other than a path crate's own version fails.
- A path crate's version lagging is a warning. The bump is made at merge time, after a pull request's
  CI, so an error there would turn every open pull request red after every merge.
- `ci.yml`'s `web` job runs it in place of the grep, then runs `cargo test --locked`.
- `artifacts.yml` keeps its own refresh step: it checks out the release tag's source, and a backfill of
  an older tag would not have the script.

## Follow-up

Done in CRUSH-806: the bump now lives in this repo (`scripts/bump-version.py`) and refreshes the
excluded crates' lockfiles too. Left for later: once a few bumps have run, make the lagging-version
warning in `scripts/check-excluded-locks.py` an error.
