# Releasing crush-ast

A checklist for cutting a minor (or major) release, `vX.Y.0`. Patch versions are not releases: every merged
PR bumps the workspace by +0.0.1 and tags it (`.github/workflows/release.yml`, CRUSH-806), and those tags
build and publish nothing.

Roles: the **release lead** prepares the release PR and runs the checks; the **reviewer** reviews it on its
exact head; the **maintainer** merges it and owns everything that goes outside the repository.

## What a release tag does

Merging the release PR, labelled `release:minor`, makes `release.yml` bump the minor version and push tag
`vX.Y.0`, then start one workflow for it; publishing is a separate step that a maintainer starts by hand:

| workflow | started by | does | re-run |
|---|---|---|---|
| `artifacts.yml` | `release.yml`, right after it pushes the `vX.Y.0` tag (a tag pushed by a workflow starts nothing by itself) | builds the Linux CLI archive and the `crush-web` browser package, attaches them and `SHA256SUMS` to the GitHub Release | `gh workflow run artifacts.yml --ref main -f tag=vX.Y.0` |
| `publish.yml` | a maintainer, by dispatch, after step 4; runs only once the maintainer approves it in the `crates-io` environment | publishes every already-published workspace crate to crates.io, dependencies first | safe: versions already on crates.io are skipped |

**crates.io versions are permanent.** A tag never publishes by itself; nothing reaches crates.io until a
maintainer dispatches `publish.yml` and approves the run in the `crates-io` environment. If the tag or its artifacts turn out wrong, nothing has reached
crates.io yet: fix it on main and cut the next release instead.

## 1. Feature freeze

- After the freeze date only fixes, tests and docs merge.
- The release lead keeps the merge order; dependency updates (`Cargo.lock`) go first, since every other PR
  rebases on them.

## 2. Release candidate (the release PR's head)

Run every check on the exact head that will be merged. If the head moves, run them again.

- [ ] CI green on the head, all required jobs. Note the result of the advisory jobs (aarch64) in the PR.
- [ ] Workspace version: the release PR sets the version the tag will carry, `X.Y.0`. `publish.yml` refuses
      a tag that does not match `version` in the root `Cargo.toml`.
- [ ] `CHANGELOG.md`: the `[Unreleased]` notes are moved under the release heading; anything a user must do
      to upgrade is written there by hand.
- [ ] Advisories, for each lockfile (`Cargo.lock`, `crates/crush-web/Cargo.lock`, `crates/crush-vm-py/Cargo.lock`):
      ```sh
      cargo audit -f <lockfile>
      ```
      Every open advisory is either fixed or listed in the PR with the reason it stays.
- [ ] Yanked crates: `cargo audit` lists them as warnings. A yanked crate in a lockfile still builds, but a
      fresh resolve (`cargo update`, a new contributor without the lockfile) fails. List each one in the PR.
- [ ] `crush-web` lockfile: the artifacts job refreshes `crates/crush-web/Cargo.lock` for the release's path
      crates and **fails if any registry package changes** (this is what broke the v0.15.0 artifacts). Check it
      locally before tagging:
      ```sh
      (cd crates/crush-web && cargo fetch) && git diff -- crates/crush-web/Cargo.lock | grep -E '^[-+](source|checksum) '
      ```
      No output means the release build will pass this step. Any output: update that lockfile in a PR first.
- [ ] Publish plan and package check, no upload:
      ```sh
      python3 scripts/publish-crates.py
      ```
      It prints the crates in publish order and runs `cargo package` on the set. A crate that has never been
      published is left out; its first release is a manual `cargo publish -p <crate>` by the maintainer,
      followed by setting up Trusted Publishing for it on crates.io.
- [ ] crates.io credentials, no publish:
      ```sh
      gh workflow run publish.yml --ref main -f verify_auth=true
      ```
      The run waits for the maintainer's approval in the `crates-io` environment, like a publish. Passes when
      crates.io issues a short-lived token to the workflow.
- [ ] The reviewer's verdict names the exact head that was checked.

## 3. Tag

- [ ] The release PR carries the `release:minor` label before it is merged (or, with no PR to merge, the
      maintainer runs `gh workflow run release.yml --ref main -f bump=minor`).
- [ ] The maintainer merges the release PR; `release.yml` bumps, tags `vX.Y.0` and starts `artifacts.yml`:
      ```sh
      gh run list --workflow release.yml -L 1
      ```
- [ ] Watch `release-artifacts` to the end:
      ```sh
      gh run list --workflow artifacts.yml -L 1
      ```

## 4. After the tag, before publishing

- [ ] The GitHub Release for `vX.Y.0` has the CLI archive, the `crush-web` package and `SHA256SUMS`.
      If the artifacts job failed, fix the cause on main and re-run it by dispatch with the tag; the source is
      always the tag, not main.

## 5. Publish to crates.io (the maintainer)

- [ ] The publish is dispatched from main:
      ```sh
      gh workflow run publish.yml --ref main -f tag=vX.Y.0
      gh run list --workflow publish.yml -L 1
      ```
- [ ] The run waits in the `crates-io` environment. Nothing is uploaded, and no crates.io token is requested,
      until the maintainer approves it (Actions → the run → Review deployments).
- [ ] crates.io shows `X.Y.0` for each crate in the plan.
- [ ] The release text and any announcement are the maintainer's call.

## If something goes wrong

- **Publish stopped part-way:** re-run `publish.yml` by dispatch with `-f tag=vX.Y.0` (it waits for approval
  again). Crates already uploaded are skipped.
- **A bad version reached crates.io:** it cannot be replaced. Yank it (`cargo yank --version X.Y.0 <crate>`)
  and ship a fix as the next release.
- **Artifacts failed:** the tag and the crates are fine; fix on main, then re-run `artifacts.yml` for the tag.

## The `crates-io` environment

`publish.yml` runs its job in the GitHub environment `crates-io`. Repository settings (the maintainer's):

- **Required reviewer:** the maintainer. Every run waits for that approval before its first step.
- **Deployment branches and tags:** `main` only, so a dispatch of an edited `publish.yml` from another branch
  cannot run in the environment.
- **Secrets:** the fallback `CARGO_REGISTRY_TOKEN` is an environment secret of `crates-io`, not a repository
  secret, so only an approved run can read it.
- **crates.io Trusted Publishing:** each crate's configuration names the environment `crates-io`, so crates.io
  issues a token only to an approved run.

The environment must exist with these protections before `publish.yml` runs for the first time: a job that
names an environment that does not exist creates it, unprotected.
