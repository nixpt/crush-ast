# Releasing crush-ast

A checklist for cutting a minor (or major) release, `vX.Y.0`. Patch versions are not releases: every merged
PR bumps the workspace by +0.0.1 and tags it, and those tags build and publish nothing.

Roles: the **release lead** prepares the release PR and runs the checks; the **reviewer** reviews it on its
exact head; the **maintainer** merges it and owns everything that goes outside the repository.

## What a release tag does

Merging the release PR with a minor/major bump pushes tag `vX.Y.0`. The tag starts one workflow; publishing
is a separate step that a maintainer starts by hand:

| workflow | started by | does | re-run |
|---|---|---|---|
| `artifacts.yml` | the `vX.Y.0` tag push | builds the Linux CLI archive and the `crush-web` browser package, attaches them and `SHA256SUMS` to the GitHub Release | `gh workflow run artifacts.yml --ref main -f tag=vX.Y.0` |
| `publish.yml` | a maintainer, by dispatch, after step 4 | publishes every already-published workspace crate to crates.io, dependencies first | safe: versions already on crates.io are skipped |

**crates.io versions are permanent.** A tag never publishes by itself; nothing reaches crates.io until a
maintainer dispatches `publish.yml`. If the tag or its artifacts turn out wrong, nothing has reached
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
      Passes when crates.io issues a short-lived token to the workflow.
- [ ] The reviewer's verdict names the exact head that was checked.

## 3. Tag

- [ ] The maintainer merges the release PR with the minor/major bump; the tag `vX.Y.0` is pushed by that merge.
- [ ] Watch `release-artifacts` to the end:
      ```sh
      gh run list --workflow artifacts.yml -L 1
      ```

## 4. After the tag, before publishing

- [ ] The GitHub Release for `vX.Y.0` has the CLI archive, the `crush-web` package and `SHA256SUMS`.
      If the artifacts job failed, fix the cause on main and re-run it by dispatch with the tag; the source is
      always the tag, not main.

## 5. Publish to crates.io (the maintainer)

- [ ] The maintainer decides to publish, then:
      ```sh
      gh workflow run publish.yml --ref main -f tag=vX.Y.0
      gh run list --workflow publish.yml -L 1
      ```
- [ ] crates.io shows `X.Y.0` for each crate in the plan.
- [ ] The release text and any announcement are the maintainer's call.

## If something goes wrong

- **Publish stopped part-way:** re-run `publish.yml` by dispatch with `-f tag=vX.Y.0`. Crates already
  uploaded are skipped.
- **A bad version reached crates.io:** it cannot be replaced. Yank it (`cargo yank --version X.Y.0 <crate>`)
  and ship a fix as the next release.
- **Artifacts failed:** the tag and the crates are fine; fix on main, then re-run `artifacts.yml` for the tag.

## Open decisions

- **Who may start the publish.** Anyone with write access can dispatch `publish.yml`. To limit the upload to
  the maintainer, the publish job can run in a GitHub environment (for example `crates-io`) with the
  maintainer as required reviewer. That is a repository setting; not decided.
