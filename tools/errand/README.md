# errand

crush-ast's repo-hygiene task runner on Crush — the replacement for `xtask`
(P1 of the errand design, 2026-12-04; decisions D1–D4 by the captain: name
`errand`, home `tools/errand/`, setup-crush as its own action repo, release
pin `0.13.0`).

## Run it

From the repo root, with a crush 0.13.0 `crush-run` on `PATH`:

```sh
crush-run run --fs --process --os-sandbox=off --allow-unsandboxed-exec tools/errand/src/errand.crush -- list
crush-run run --fs --process --os-sandbox=off --allow-unsandboxed-exec tools/errand/src/errand.crush -- run <task>
crush-run run --fs --process --os-sandbox=off --allow-unsandboxed-exec tools/errand/src/errand.crush -- ci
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
- `tasks/conformance.crush` — the conformance corpus gate, a port of
  `xtask/src/conformance.rs` (P2). See *Conformance* below.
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

- `conformance_tests.crush` — the annotation parser against the xtask rules
  and one end-to-end run per outcome over `fixtures/conformance/` (pass,
  expected error, output mismatch, xfail that fails, xfail that unexpectedly
  passes, caps fs/time, unknown caps entry, no annotations, budget), with
  the harness `crush-run` as the runner under test.

Run them with `errand run selftest` (or via `errand ci`).

## Conformance

`errand run conformance -- --runner <crush-run>` runs the conformance corpus
(`examples/crush` and `crates/tree-sitter-crush`, non-recursive, `.crush`
files, sorted) through a **runner under test** and asserts the annotations in
each file. It replaces `cargo run -p xtask --bin conformance`, which stays
until P3.

```sh
cargo build -p crush-lang-sdk --bin crush-run        # the runner under test
crush-run run --fs --process --os-sandbox=off --allow-unsandboxed-exec tools/errand/src/errand.crush -- \
  run conformance -- --runner target/debug/crush-run
# one file, with the per-file lines on stderr:
... run conformance -- --runner target/debug/crush-run --verbose examples/crush/fibonacci.crush
```

Anything after `run <task> --` is appended to the task's manifest args.
Options: `--runner <bin>` (default `crush-run` from `PATH`), `--root <dir>`,
`--corpus <dir>` (repeatable; the manifest supplies the two corpus dirs),
`--known-failures <file>`, `--verbose`; positional files replace the corpus.

**Harness vs runner under test.** The crush-run that executes the task is the
pinned release (`[errand] crush` in `errands.caison`); the runner is a
different binary, normally built from the tree under review. That is why the
task is `ci: false`: `errand ci` (the Rust-free `hygiene` job) has no runner
to test. The CI `conformance` job builds `crush-run` from the PR, installs
the harness with setup-crush and runs the line above.

**Per file** (same rules as the Rust runner): the annotations
`// expect: `, `// expect-error: `, `// expect-exit: `, `// xfail: `,
`// caps: ` and `// budget: ` are matched after trimming leading
whitespace, as literal prefixes with the trailing space. A file with no
`expect`, `expect-error` or `expect-exit` is skipped. The runner is invoked as
`<runner> run --max-steps <budget, default 1000> --max-output 1048576
[--fs --fs-root <root>] [--time] <file>`, with only the caps the annotation
names (`stdlib` is a no-op, any other value is an error). Output is the
runner's stdout, error text its stderr, failure a non-zero exit. `expect-error`
needs a failure whose text contains the substring; `expect` needs a success
and exactly the expect lines joined with newlines plus a trailing newline;
`xfail` inverts, and an unexpected pass is a REGRESSION.

**`expect-exit` parity.** The Rust runner parses `// expect-exit: N` but never
asserts it: the annotation only makes a file non-skipped (and, with no
`expect` lines, demands empty output). This port keeps that on purpose;
asserting it would turn a parity gate into a behaviour change.

**Step and engine parity.** `crush-run run` and the Rust runner both execute
on PortableVm with the same step counter: the minimal passing `--max-steps`
for a loop program (312) and for `examples/crush/fibonacci.crush` (1948) is
identical in both, and the same budget-less file fails with
`instruction quota exceeded (1000)` in both.

**Known failures.** `conformance-known-failures.txt` lists files that fail on
main (`path | #issue | signature | reason`), like `ticket-id-allowlist.txt`
does for ticket IDs; the examples themselves are not edited to add `xfail`
lines. A listed file is excused only for the recorded failure: the signature
must be a substring of the failure text (the error text, or the
expected-vs-actual report), otherwise it is a FAIL ("fails differently"). A
listed file that passes, has lost its annotations or has vanished from the
corpus is a REGRESSION until its line is removed, and a failure that is not
listed fails the task. A missing or malformed list file is a harness error
(exit 2). Do not add a file to silence a new failure.

**Divergences from the Rust runner** (none affects the current corpus):

- `sys.exit(n)`: crush-run turns it into process exit `n`, so `sys.exit(0)`
  is a pass here, while the Rust runner reports `VmError::Exit` as an error
  (and `sys.exit(3)` after printing is a failure here with an empty reason).
  No corpus file calls `sys.exit`.
- The error text is the runner's whole stderr, so `io.eprint` output and
  compile warnings can satisfy an `expect-error:` substring that the Rust
  runner (which sees only the error) would never have matched.
- A runner that exits non-zero with no stdout and no stderr is treated as
  broken (crush-run always prints a diagnostic when a program fails): the task
  stops with exit 2 instead of counting a crash as an xfail or expected-error
  pass. `--runner false` demonstrates it.

**Output.** Counts (`pass`, `pass (expected error)`, `xpass (known failure)`,
`FAIL`, `REGRESSION`, `skipped (no annotations)`, plus `known failure
(listed)`), failures on stdout, one NDJSON diagnostic per failure on stderr
(`E-CONF`, the 7-field shape of `diag.crush`). Exit 1 on any FAIL or
REGRESSION, 2 when the runner cannot start or an option is unknown.

## Known Crush limits worked around

- #626 — absent map keys throw, and 0.13.0 has no `has_key`: manifest
  fields that may be missing are read through a try/catch `field()`
  helper; everything else touches only keys that are known to exist.
- #634 — a local may not share a function's name.
- #652 — there is no read-only fs grant yet, so fs tasks get full `--fs`
  (design D6: file `--fs-read-only` upstream).
- Host-cap errors are fatal even inside try/catch (ruling 5, #464), so
  `dejavue.crush` filters non-JSON lines before `json.parse` runs, and
  `conformance.crush` asks `fs.exists` before reading the known-failures file.
- The import loader reads through the fs sandbox: a task's `-L` directory
  must live inside its `--fs-root` (the launcher roots tasks at the repo,
  and the test suites root their sub-exec at `tools/errand`).
- `regex.test` answers `1`/`0`, not a bool: comparing it with `== false`
  never matches, so `conformance.crush` branches on its truthiness.
- Returning `[true, <string>]` from one branch and `[false, ""]` from another
  is a compile error (`Conflicting return types`): helpers return maps.
- A spawn failure from `process.exec` is not an error: it returns
  `exit_code: -1` with the OS message in `stderr`, so the conformance task
  probes the runner with `--version` first.
- Errand tasks and suites run with the default step budget unless the
  launcher raises it; `selftest` runs the suites at the default 1M steps, and
  the conformance suite fits (about 36 sub-runs of a few hundred steps).
