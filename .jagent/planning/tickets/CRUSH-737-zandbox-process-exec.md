# CRUSH-737 — Confine `process.exec` children with zandbox, derived from the program's grants

| Field | Value |
|-------|-------|
| **ID** | CRUSH-737 |
| **Priority** | P2 |
| **Status** | Backlog |
| **Phase** | Capabilities |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-696 (zandbox for polyglot blocks; PR #720 adds the grant-to-access derivation `polyglot_access`) |
| **Estimated effort** | M |
| **Filed by** | claude — 2026-12-23 review (zandbox review) |

## Problem

Commands started through `process.exec` / `task.start` (`ProcessExecCap`, `crates/crush-lang-sdk/src/host_caps.rs`) run as ordinary child processes, outside any OS sandbox, so the program's grants don't shape what the child can reach. CRUSH-696 puts polyglot blocks under zandbox with a profile derived from the resolved grants; `process.exec` is the other spawn point that should get the same treatment. Decided 2026-12-23 (nix): Crush depends on zandbox directly for `process.exec` and as the fallback when bwrap isn't available, while buckets keeps bwrap for toolchain-provisioned code.

## Success criteria

- [ ] On Linux, behind a feature that is on by default for the CLI, `ProcessExecCap` builds the child with `zandbox::Command` in strict mode.
- [ ] The profile comes from the program's grants: read and write scopes become landlock rules (plus a read-only list of system runtime directories), a private network namespace unless a net capability is granted, environment cleared except `PATH`, `opts.env` and granted variables, all Linux capabilities dropped, user, PID, IPC, UTS and mount namespaces.
- [ ] The grant-to-profile mapping is shared with CRUSH-696 (`polyglot_access`), not written a second time. exo-light's `capsule-contract` (`CapabilitySet` and its zandbox enforcer) already maps grants to Crush caps, WASI and zandbox; reuse its shape.
- [ ] When the host can't provide the sandbox (no user namespaces or landlock), `process.exec` refuses with a clear message unless the user passes an explicit opt-out flag, the way buckets has `--allow-weaker-sandbox`.
- [ ] The existing wall-clock deadline still kills the whole tree (PID namespace plus `PDEATHSIG`).
- [ ] Tests: a command granted read on one directory can read it and nothing else outside the system list; a command with no net grant has no network; skip cleanly where containment is unavailable.

## Technical approach

- Never use zandbox's `readonly_root` for untrusted code: it makes the user's whole home readable.
- Optional cgroup limits when a delegated cgroup v2 parent is configured (same flags as CRUSH-696's `--polyglot-cgroup`).

## Files to modify

- `crates/crush-lang-sdk/src/host_caps.rs` — `ProcessExecCap::call`
- `crates/crush-lang-sdk/Cargo.toml` — feature and zandbox dependency
- `crates/crush-lang-sdk/src/bin/crush-run.rs` — opt-out flag

## Non-goals

- Polyglot blocks (CRUSH-696).
- Running the VM itself under zandbox (CRUSH-738).
- macOS and Windows: the VM checks stay the only layer there.
