# crush-ast

Standalone Crush language toolchain: CAST IR, tree-sitter grammar, polyglot
walkers, compiler frontend, VM runtime (CVM1 / FastVM / JIT / AOT), debugger,
GUI, package manager, installer. Published to crates.io as `crush-lang-sdk` and
friends (the toolchain is **not** the unrelated `crush` crate).

Full contribution rules live in `CONTRIBUTING.md` — read that first for
anything beyond a small fix. This file is the condensed working-context
version for an agent mid-task. (Hand-authored 2026-08-21, not yet generated
via `dejavue export --target codex` — running that later will append a
managed block below this content without clobbering it; see CONTRIBUTING.md.
`CLAUDE.md` carries the same content for Claude specifically.)

## Operating rules (see CONTRIBUTING.md for the full reasoning on each)

- Dependency DAG stays acyclic: `crush-frontend` → `crush-cast` → `casm` →
  `crush-errors`. Never add a back-edge.
- Internal deps use `.workspace = true` with both `path` + `version` in
  `[dependencies]` (not just `path`) — a real dep missing `version` blocks
  that crate from ever publishing to crates.io. Dev-deps are exempt.
- A `[lib]` crate depended on by other in-workspace crates stays
  `crate-type = ["lib"]` — never add `cdylib`/`staticlib` to it (breaks the
  `-C extra-filename` hash Cargo needs when the same crate builds as two
  units, e.g. target-graph + a proc-macro's host-graph copy).
- One capability, one shared implementation, every backend calls into it —
  see `io_print.rs`/`io_read.rs`. `len()` diverging between the VM (errors on
  strings) and the AOT C backend (handles them) is the bug class this
  prevents (CRUSH-114).
- Capability-based security: every VM-external op is an explicit, named,
  opt-in capability (`--cap io.read`) — never ambient.
- Never edit the shared checkout directly — use a worktree
  (`kitchen enter <NAME>` / `kitchen ship --pr` / `kitchen clean`, or a plain
  `git worktree add` if squadron isn't on PATH).
- Never run an example with stdin left open. `examples/crush/blackjack_interactive.crush`
  calls `io.read()`, which blocks forever on an inherited pipe nobody writes to, and that
  hangs the whole agent session. Run examples (singly or in a loop over
  `examples/crush/*.crush`) as `timeout 60 crush-run run … < /dev/null`: at EOF `io.read()`
  returns `""` and the game exits. To play it, pipe the moves in (`printf '10\ns\nq\n' | …`).
  The same goes for any program using `io.read`. Tests must set `Stdio::null()` or piped stdin
  (as `examples_parity.rs` does).
- Ticket IDs: get one with `cargo run -p xtask --bin ticket-id -- next` (it
  counts ticket files, branch names on origin and locally — every worktree —
  and PR titles). CI fails on a duplicate (`xtask/tests/ticket_ids.rs`).
- `.dejavue/timeline.jsonl` is **not tracked** (CRUSH-431): `dejavue` appends to it on
  every event, and two PRs appending at the same offset conflict on GitHub, which does
  **not** apply `merge=union`. It stays on your disk (gitignored); durable decisions go
  in `.dejavue/decisions.md`. `CHANGELOG.md` and the remaining `.dejavue` logs are still
  `merge=union`: a PR whose only overlap is there can show "conflicting" on GitHub while
  a local merge is clean. Merge `origin/main` into the branch locally and push.
  After pulling CRUSH-431, git deletes your local timeline (it was tracked); restore it:
  `git show f5ab5ebb:.dejavue/timeline.jsonl > .dejavue/timeline.jsonl` (any commit before
  the CRUSH-431 merge works). If the pull refuses over local timeline changes, copy the
  file aside, `git checkout -- .dejavue/timeline.jsonl`, pull, then restore the copy
  (append it to the `git show` output if you want both).
- Live-verify before calling something done: compile it, run it against real
  input, check the actual output. Tests passing and CI green are both
  necessary, neither is sufficient — this repo's own history (a trailing-
  return codegen bug, a `@decision` field-name parser hang, the `len()`
  divergence above) was found by agents choosing to run something rather
  than trust that it compiled.

## Build / Test

A plain clone builds: there are no sibling checkouts. `crush-pkg` and `crush-vm`
take `nixpt/buckets` from crates.io as `crush-buckets`; the version is set once,
in the root `Cargo.toml`. To try an unreleased buckets, add this locally and
don't commit it (its version must satisfy the requirement):

```toml
[patch.crates-io]
crush-buckets = { path = "../buckets" }
```

```bash
cargo build                    # default members: everything but crush-gui
cargo test
cargo clippy --all-targets
cargo test -p crush-gui        # needs pkg-config + libfontconfig1-dev
cargo run --bin crushc -- --help
cargo run --bin crush-run -- run my-program.crush
```

`--workspace` includes `crush-gui` (arniko/bliss: Stylo, vello, winit), so CI
runs every `--workspace` step with `--exclude crush-gui` and has a separate
`Test (gui)` job.

Releases: after every merge to main, `.github/workflows/release.yml` runs
`scripts/bump-version.py` (CRUSH-806), which commits `chore(release): vX.Y.Z`
onto main and tags it. Every merged PR is a patch bump (+0.0.1) with a
CHANGELOG section listing the PR titles; a PR labelled `release:minor` makes
the minor bump that cuts a release, tagged `vX.Y.0` (1.0.0 only by running the
workflow by hand with `major`). Only a `vX.Y.0` tag builds the release artifacts
(`artifacts.yml`: Linux binaries + crush-web pkg + `SHA256SUMS`); patch tags
build nothing. No tag publishes to crates.io: a maintainer runs `publish.yml`
by hand for a `vX.Y.0` tag, and the run waits for the maintainer's approval
in the `crates-io` environment (Trusted Publishing; a crate never published before
needs a manual first `cargo publish`). `artifacts.yml` keeps
`workflow_dispatch` for a re-run. See `docs/RELEASE.md`. Never hand-edit the
version in `Cargo.toml`.

## Architecture map

```
source.(crush|py|rs|go|c|js|sh|zig|wasm|...)
  → walker (tree-sitter → CAST, crates/crush-lang-*)
  → CAST (crush-cast — IR: JSON .cast.json, CBOR .castb)
  → crush-frontend (parse/semantics/optimize/compile)
  → CASM (casm — IR: JSON .casm, MessagePack .casmb)
  → CVM1 (crush-vm — bytecode .cvm1; assembly text .cvms)
  → execution: CVM1 PortableVm (crush-vm) | FastVM | crush-jit (Cranelift)
              | AOT C/Rust (crush-aot) | PTX (crush-ptx)
```

Every extension, encoding and version gate: `docs/FILE-FORMATS.md`.

49 workspace members as of 2027-01-02 (`cargo metadata --no-deps`: 47 under
`crates/` plus `xtask` and `tools/vm-bench`; 48 default members — all but `crush-gui`; see
`README.md`'s Repository Structure for the full annotated list). Not members: `crates/crush-web` and `crates/crush-vm-py`
(`exclude`d in the root `Cargo.toml`).

## Examples

`examples/crush/` — 50+ `.crush` programs, from language-feature smoke tests
to full self-playing programs (games, two hosted-language interpreters)
written by several different LLMs given the same prompt. Story + per-model
findings: [`nixpt/awesome-crush`](https://github.com/nixpt/awesome-crush).

## Memory

This repo uses [dejavue](https://github.com/nixpt/dejavue) for persistent
architectural context — decisions, invariants, constraints not derivable
from the code alone. Run `dejavue context` before non-trivial changes,
`dejavue recall <query>` to search, `dejavue decision "<title>" --reason
"..."` to record a real one as you make it. Not on PATH? Use a resolver
such as `jagent-dejavue context`, or install it:
`pipx install git+https://github.com/nixpt/dejavue`. `.jagent/planning/` holds the *what/when*
(ROADMAP, TASKS, `CRUSH-N` tickets) as a separate concern from dejavue's *why*.
