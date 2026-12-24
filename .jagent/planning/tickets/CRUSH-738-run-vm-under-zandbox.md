# CRUSH-738 — `crush run --os-sandbox`: run the VM itself in a zandbox child as a kernel backstop

| Field | Value |
|-------|-------|
| **ID** | CRUSH-738 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | Capabilities |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-737 (shared profile builder) |
| **Estimated effort** | L |
| **Filed by** | claude — 2026-12-23 review (zandbox review) |

## Problem

The VM's capability gate is only as strong as the VM and every host-cap implementation. On Linux the kernel can back it up: landlock judges the file actually opened, seccomp limits syscalls, a network namespace removes the network. zandbox only sandboxes a child it spawns, so the way in is a supervisor that re-executes `crush run` inside a sandbox.

## Success criteria

- [ ] `crush run --os-sandbox` re-executes `crush run --inner` through `zandbox::Command`, with landlock set to `--fs-root` plus the granted scopes, seccomp from the grant set, and a network namespace unless a net capability is granted.
- [ ] The VM's own checks are unchanged; output, exit status and transcripts pass through the supervisor.
- [ ] Plugins and FFI libraries, JIT (`mmap`/`mprotect`), GPU devices, transcript and output paths are handled or refused by name.
- [ ] `--os-sandbox` refuses (rather than silently running unsandboxed) where the host can't provide it.

## Files to modify

- `crates/crush-lang-sdk/src/bin/crush-run.rs` — supervisor and `--inner`
- the shared profile builder from CRUSH-737

## Non-goals

- Making it the default.
- Per-dependency limits (one process per program, so CRUSH-733 stays a VM-level check).
