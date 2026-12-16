# CRUSH-685 — Walker-emitted `str.byte_len` traps `UnknownCap` on a bare VM; no check of walker output against the engine's caps

| Field | Value |
|-------|-------|
| **ID** | CRUSH-685 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | M6 (walker parity) |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-486 (adds `str.byte_len` to the VM core caps) |
| **Estimated effort** | S (fix the instance), M (the catalog check) |

## Problem

The Rust walker lowers `s.len()` on a `&str`/`String` to the capability
`str.byte_len`, deliberately: Rust's `len` is the UTF-8 byte length, while
Crush's `len()` counts characters (`crates/crush-lang-rust/src/values/mod.rs`
~line 647, #632). That is correct. The failure is where it runs.

`str.byte_len` is defined only as `StrByteLenCap` in the SDK stdlib
(`crates/crush-lang-sdk/src/stdlib.rs:439`). It is not in the `crush-vm` caps
table (`crates/crush-vm/src/caps.rs` has `str.len` only; CRUSH-486 is the
ticket that adds `str.byte_len` there). So a program the walker accepts runs
or traps depending on the host, with a run-time error rather than a
load-time one.

## Repro (found in CRUSH-PYHOST stage 2, `crush_vm` wheel, PR #684)

```python
import crush_vm
blob = crush_vm.compile_walked("rust", 'fn main() { let s = "Hello"; println!("{}", s.len()); }')
crush_vm.blob_caps(blob)   # (['conv.text', 'io.print', 'str.byte_len'], same)
crush_vm.run_blob(blob)    # RuntimeError: CVM1 trap: UnknownCap("str.byte_len")
crush_vm.run_capsule(blob, ["io.print", "conv.text", "str.byte_len"])  # prints 5
```

`run_blob` builds a bare VM (no stdlib registered); `run_capsule` registers the
SDK stdlib. The blob itself is identical and declares the cap, so the mismatch
is only discoverable by running it. (Stage 1/2 of CRUSH-PYHOST first read this
as "the walker emits a call the VM does not define"; that overstated it: the
cap exists, the engine in use did not register it.)

## Question for the owner

Should walker output be checked against the target engine's capability
registry before it runs? Options:

1. Preflight in `run_blob`/`Runtime`: every declared cap that is neither
   granted nor ambient-and-registered fails at load with a message naming the
   cap and the missing registry (the wheel's `run_capsule` already does a
   preflight for `missing_grants`; `run_blob` does not).
2. A walker-side test: each cap name a walker can emit is asserted present in
   the VM core table or in `effects::catalog()` (a one-line table test per
   walker; catches a rename such as CRUSH-486 landing under another name).
3. Land CRUSH-486 and make the `str.byte_len` cap a core cap, so the instance
   disappears; options 1-2 are the general fix.

## Goal

`"Hello".len()` in Rust source gives 5 on every engine that can run a walked
program, or fails before execution with a message that names `str.byte_len`
and says which registry lacks it. The decision on options 1-3 is recorded.

## Non-goals

- Changing `len` to count characters for Rust (the byte semantics is right).
- The Rust COSM work (see `docs/research/CRUSH-PYHOST.md` section 9).

## Done when

- The repro above prints 5 under `run_blob`, or fails at load, per the owner's choice.
- A test pins the choice (walker emits `str.byte_len`; engine X resolves or refuses it).

## Refs

- CRUSH-486, CRUSH-467 (ruling 3), #632
- PR #684 (CRUSH-PYHOST), `docs/research/CRUSH-PYHOST.md` sections 8.2 and 9.1
