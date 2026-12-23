# CRUSH-734 — Required vs optional capabilities in the manifest, and a site policy for crush-pkg

| Field | Value |
|-------|-------|
| **ID** | CRUSH-734 |
| **Priority** | P4 |
| **Status** | Backlog |
| **Phase** | Package manager |
| **Assignee** | unassigned |
| **Dependencies** | none; fits with CRUSH-733 |
| **Estimated effort** | M |
| **Filed by** | claude — 2026-12-23 review (what stayed behind when Crush was extracted from exosphere) |

## Problem

exosphere checked each capsule's requested capabilities against a role policy (`policy.yaml`, POLICY-03/04): a denied *required* capability failed the spawn, a denied *optional* one was dropped, and every decision was logged. crush-pkg has one list of capabilities and no way for the person who runs a machine to say what capsules there may have. This matters once crush-pkg capsules run on machines other people manage.

## Success criteria

- [ ] `[capabilities]` can mark entries optional; a program can ask at run time whether an optional capability was granted.
- [ ] A site policy file (path to settle) caps what any capsule on the machine may get; a required capability outside it refuses the run with a clear message, an optional one is dropped and reported.
- [ ] `crush-pkg check` shows required and optional separately.

## Files to modify

- `crates/crush-pkg/src/manifest.rs`, `builder.rs`, `main.rs`
- `crates/crush-vm/src/vm.rs` — `Quotas` from the resolved set

## Non-goals

- Hot reload of the policy.
