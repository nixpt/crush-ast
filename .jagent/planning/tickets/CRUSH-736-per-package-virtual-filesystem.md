# CRUSH-736 — Per-package virtual filesystem: each package gets its own data, cache and read-only code view

| Field | Value |
|-------|-------|
| **ID** | CRUSH-736 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | Capabilities |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-733 (per-package attribution) |
| **Estimated effort** | L |
| **Filed by** | claude — 2026-12-23 review (exosphere's `exo-vfs`, which the migration inventory never listed) |

## Problem

In exosphere, every Crush capsule's `fs.*` calls resolved through `exo-vfs`: each capsule had its own tree with `/app` read-only, `/data`, `/cache` and `/logs` read-write, ephemeral `/tmp` and `/run`, and a few more mounts. crush-ast has `FsBackend` (`DiskFs`, `MemFs`) under one `--fs-root` shared by the program and all its dependencies. `docs/planning/MIGRATION-INVENTORY.md` doesn't mention the VFS.

## Success criteria

- [ ] A new `FsBackend` with a mount table: per package `/data`, `/cache`, a read-only view of the package's own code and an ephemeral `/tmp`.
- [ ] Paths resolve inside each mount with `openat2(RESOLVE_BENEATH)` (or the platform equivalent), and read-only mounts refuse every write path.
- [ ] Each package's mounts follow from its attribution (CRUSH-733); the root keeps today's `--fs-root` behavior unless it opts in.
- [ ] One landlock rule per mount when an OS sandbox is in use (CRUSH-738).

## Technical approach

- Design it fresh on `FsBackend` rather than porting `exo-vfs` code.

## Files to modify

- `crates/crush-lang-sdk/src/fs_backend.rs`
- `crates/crush-pkg/src/` — mount layout per package

## Non-goals

- exo-vfs's encrypted mounts and host projection.
