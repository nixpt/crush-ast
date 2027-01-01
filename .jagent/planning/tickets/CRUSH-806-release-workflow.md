# CRUSH-806 — Bump and tag every merge in CI

| Field | Value |
|-------|-------|
| **ID** | CRUSH-806 |
| **Issue** | tags stopped at v0.16.8: merges since #862 went through GitHub's merge button, which bumps nothing |
| **Priority** | P1 |
| **Status** | In review |
| **Phase** | Release |
| **Assignee** | agent |
| **Dependencies** | none (the v0.16.9..v0.16.26 tag backfill is done separately, by hand) |
| **Estimated effort** | S |

## Problem

- The version bump ran only inside a local merge tool. Every PR merged with GitHub's button (#861,
  #862, #863–#873, #748, #860, #739, #752, #753) got no bump, no tag and no CHANGELOG section, so the
  version stayed at 0.16.8.
- The shared bump script that tool used misses two crush-ast cases: the renamed dependency
  `crush-walker-core-no-tree-sitter = { package = "crush-walker-core", … }` (its pin stays on the old
  version, which breaks `cargo package`), and `follow-workspace = true` in crush-vm-py (CRUSH-482).
- It never refreshed the excluded crates' lockfiles (CRUSH-780's open item).

## Resolution

- `scripts/bump-version.py`: a crush-ast-only bump. It moves the `[workspace.package]` version, every
  member pin (renamed deps included), crush-vm-py's version, and our crates in all three `Cargo.lock`
  files. Members with a version of their own (xtask) and crush-web are left alone. It adds a CHANGELOG
  section with the merged PR titles, checks that no pin is left behind and that `cargo metadata
  --locked` accepts every lock, then commits, tags and pushes.
- The next version is computed from the higher of Cargo.toml and the newest tag, so it can't mint an
  existing tag after the backfill.
- `.github/workflows/release.yml` runs it on every push to main: patch by default, minor when a merged
  PR has the `release:minor` label, any bump by hand through workflow_dispatch. It retries when main
  moves mid-run, and dispatches `artifacts.yml` for a `vX.Y.0` tag (a GITHUB_TOKEN push starts nothing).

## Success criteria

- [x] A plain merge on today's main gives v0.16.9: 30 files, no 0.16.8 pin left, `--locked` passes.
- [x] After the backfill, a plain merge gives v0.16.26 and a `release:minor` PR gives v0.17.0, whose
      section takes the `[Unreleased]` entries.
- [x] A merge landing mid-run: the push is refused, nothing is tagged on origin, attempt 2 lands.
- [x] A run on a main that already ends in the bump does nothing.
- [ ] First real run after merge, checked on GitHub. The first one (after #879) stopped before
      committing: `--offline` can't resolve on a runner with an empty cargo cache. Fixed by dropping it.
      The second (after #880) stopped too: the runner's newer `nixpt/buckets` had added `ring` to a
      path crate's dependencies, so main's own Cargo.lock was already out of date and `--locked`
      refused it before any version change. The check now lets cargo resolve each workspace and fails
      only if cargo disagrees with the bump on our own crates' versions; other drift warns.
- [x] The `release:minor` label exists on the repository.
- [ ] v0.17.0 has its GitHub Release. Its first `artifacts.yml` run failed on the same `ring` drift: the
      tag's Cargo.lock was stale against the newest `nixpt/buckets`, and `--locked` refused the CLI
      build. `artifacts.yml` and `publish.yml` now refresh Cargo.lock for our path crates first, and stop
      if a registry package would change. Run `artifacts.yml` again for v0.17.0 after this merges.
