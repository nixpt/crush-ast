# CRUSH-696 — zandbox containment for polyglot blocks and the wheel

| Field | Value |
|-------|-------|
| **ID** | CRUSH-696 |
| **Priority** | P1 |
| **Status** | Draft PR (prototype and design note, no release) |
| **Phase** | 0.14 |
| **Issue** | [#696](https://github.com/nixpt/crush-ast/issues/696) |
| **Size** | L |
| **Dependencies** | CRUSH-459, CRUSH-460, CRUSH-691, CRUSH-692 |

## Problem

crush's capability model stops at the opcode boundary. A granted `@lang` polyglot block is a real interpreter running with the host's full authority, whatever `--fs-root` or the other grants say, and the opt-in `sandboxed-polyglot` backend (buckets) pins a zandbox release that is affected by GHSA-3f3h-pqxc-9g5q and degrades to no isolation when bwrap is absent (CRUSH-460). Separately, the guest VM runs inside the embedding process in the Python wheel, so a VM crash, a blocked read of the host's stdin, or a long run affects the host.

## Evidence (at origin/main 55f5fa9f)

- crates/crush-vm/src/scheduler.rs: `run_exec_lang_stdout`, the bare `Command::new(binary)` spawn
- crates/crush-vm/Cargo.toml: `sandboxed-polyglot = ["dep:buckets"]`
- crates/crush-vm-py/src/lib.rs: `run_blob` runs the VM in the calling process
- docs/research/CRUSH-ZANDBOX.md: measurements and the closed/open table

## Goal

- crush-vm feature `zandbox-polyglot` (depends on zandbox 0.2 directly, not through buckets): a polyglot block runs in a zandbox sandbox whose profile is derived from the grants the VM resolved for the program. Strict: when the host cannot provide a primitive the block is refused, never run bare.
- crush-vm-py feature `sandbox`: a measured prototype of the guest VM in a zandbox child (`run_blob_sandboxed`, `SandboxedWorker`).
- A design note with the closed and open items, the costs, a short note on crush caps as a general policy language, and the limits of the approach.

## Non-goals

- Merging, releasing or publishing anything
- Changing zandbox or buckets (change requests are listed in the note)
- Host capabilities across the worker boundary (needs an RPC design)
- Non-Linux

## Files

- crates/crush-vm/src/zandbox_exec.rs, lang_exec.rs, scheduler.rs, portable_vm.rs, lib.rs, Cargo.toml
- crates/crush-vm/tests/zandbox_polyglot.rs
- crates/crush-lang-sdk/src/bin/crush-run.rs, Cargo.toml
- crates/crush-vm-py/src/{lib,proto,sandbox}.rs, src/bin/crush-vm-worker.rs, tests/test_sandbox.py
- docs/research/CRUSH-ZANDBOX.md

## Done when

- The note states, per repro class, closed or open, and whether it was run or reasoned
- `cargo test -p crush-vm --features zandbox-polyglot --test zandbox_polyglot` passes on a host with userns, landlock and a delegated cgroup, and skips with a message elsewhere
- Default builds (feature off) are unchanged: `cargo test -p crush-vm --lib exec_lang` passes

## Refs

- CRUSH-20, CRUSH-271, CRUSH-459, CRUSH-460, CRUSH-691, CRUSH-692
- GHSA-3f3h-pqxc-9g5q
