# CRUSH-747 — Spike: Blood programs as a Crush guest through WebAssembly

| Field | Value |
|-------|-------|
| **ID** | CRUSH-747 |
| **Priority** | P5 |
| **Status** | Deferred — user chose "not yet" on 2026-12-23 |
| **Phase** | Polyglot |
| **Assignee** | unassigned |
| **Dependencies** | a real Wasm walker or an embedded Wasm runtime as a capsule runner (`crates/crush-lang-wasm` is a stub; CRUSH-203, CRUSH-246) |
| **Estimated effort** | S (spike), L (integration) |
| **Filed by** | claude — 2026-12-23 review (study of anomalyco/blood) |

## Problem

Blood (anomalyco/blood, MIT, early pre-alpha) is a statically typed language with effect-tracked capabilities. Three ways to run it on Crush were considered, from reading both codebases only:

1. A Rust walker (`crush-lang-blood`): not suggested. Blood's syntax changes with no compatibility before 1.0, and a walker would skip Blood's ownership and effect checks.
2. An exporter written in Blood that writes `.cast.json` after `blood check`, turning each function's `needs {}` into its Crush capability list. Depends on Blood's internal compiler APIs and its authors' interest.
3. **Blood as a Wasm guest**: `blood build --target wasm32`, with Crush capabilities as the module's imports. Keeps Blood's semantics exact.

Mismatches for any route: Blood's value and move semantics vs Crush's shared arrays and maps; `u8`..`u64` with overflow traps vs one integer type; Blood's large std written in Blood.

## Success criteria (spike)

- [ ] In a throwaway container, build a few small Blood programs to Wasm and list the imports they need.
- [ ] A one-page note: which imports map onto Crush capabilities, which don't, and what the Wasm runner would need.

## Non-goals

- Shipping a Blood frontend.
