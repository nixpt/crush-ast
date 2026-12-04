# errand

crush-ast's repo-hygiene task runner on Crush — the replacement for `xtask`
(P1 of the errand design, 2026-12-04; decisions D1–D4 by the captain: name
`errand`, home `tools/errand/`, setup-crush as its own action repo, release
pin `0.13.0`).

## Run it

From the repo root, with a crush 0.13.0 `crush-run` on `PATH`:

```sh
crush-run run --fs --process tools/errand/src/errand.crush -- list
crush-run run --fs --process tools/errand/src/errand.crush -- run <task>
crush-run run --fs --process tools/errand/src/errand.crush -- ci
```

`list` prints the tasks and their grants; `run` executes one; `ci` runs
every task whose manifest entry says `ci: true` and exits non-zero when any
fails. CI runs exactly that last line in the `hygiene` job.

## Shape

- `errands.caison` (repo root) — the task manifest, parsed with the ungated
  `caison.parse`. Each `[task.<name>]` declares `about`, `entry` (relative
  to this directory), `args`, `grants`, `fs_root` and flags (`ci`,
  `optional_input`).
- `src/errand.crush` — the launcher. Grants are process-wide in crush-run,
  so one VM cannot give one task less than another; the launcher only reads
  the manifest and re-execs
  `crush-run run <grant flags> --fs-root <task.fs_root> -L tools/errand/src
  tools/errand/<entry> -- <args>`, giving each task exactly its declared
  grants.
- `src/diag.crush` — the 7-field NDJSON record
  (`code, level, file, line, col, message, hint`) in the canonical key
  order pinned by `crates/crush-diagnostics/tests/wire_format.rs`, emitted
  on stderr like every other Crush CLI.
- `tasks/tickets.crush` — the ticket-ID uniqueness check (`check`), a port
  of `xtask/src/ticket_ids.rs`: same ID grammar, same allowlist semantics,
  same clash message; `cargo test -p xtask` parity is asserted by the test
  suite below.
- `tasks/tickets_next.crush` — `next`: the next free `CRUSH-<N>` from the
  working tree, `origin/main`, every remote and local branch (`git
  ls-tree`) and open PR titles (`gh pr list`); gh missing → stderr note,
  git-only fallback. Its own entry because the capability check is static:
  `check` must stay free of `process.exec`.
- `tasks/dejavue.crush` — the `.dejavue/timeline.jsonl` lint: every
  RESOLVED-named event needs a supersession marker within 1 h. A missing
  timeline is *skipped*, said out loud, exit 0 (the timeline is
  gitignored, CRUSH-431).
- `tasks/selftest.crush` — runs the suites in `tests/`.

## Tests

`tests/` holds one crush program per task plus `fixtures/` data:

- `tickets_tests.crush` — the ported `xtask/tests/ticket_ids.rs` cases,
  end-to-end runs against fixture trees, and the **parity gate**: errand's
  check on this repo must agree with `cargo test -p xtask` (clean, and
  every allowlist entry still a real duplicate).
- `dejavue_tests.crush` — the ported lint rules over fixture timelines
  (so CI lints real data instead of skipping, the CRUSH-431 gap).
- `launcher_tests.crush` — list/run dispatch, the next-number pipeline,
  and the grants contract: every task's argv carries exactly its declared
  grants.

Run them with `errand run selftest` (or via `errand ci`).

## Known Crush limits worked around

- #626 — absent map keys throw, and 0.13.0 has no `has_key`: manifest
  fields that may be missing are read through a try/catch `field()`
  helper; everything else touches only keys that are known to exist.
- #634 — a local may not share a function's name.
- #652 — there is no read-only fs grant yet, so fs tasks get full `--fs`
  (design D6: file `--fs-read-only` upstream).
- Host-cap errors are fatal even inside try/catch (ruling 5, #464), so
  `dejavue.crush` filters non-JSON lines before `json.parse` runs.
- The import loader reads through the fs sandbox: a task's `-L` directory
  must live inside its `--fs-root` (the launcher roots tasks at the repo,
  and the test suites root their sub-exec at `tools/errand`).
