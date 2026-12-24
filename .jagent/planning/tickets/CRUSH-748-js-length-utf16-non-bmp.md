# CRUSH-748 — JS `.length` of a string with a non-BMP character counts characters, not UTF-16 units

| Field | Value |
|-------|-------|
| **ID** | CRUSH-748 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | JS/TS parity spike |
| **Assignee** | unassigned |
| **Dependencies** | none; related to CRUSH-zorro-14 (PR #739 makes the methods use UTF-16 indices) |
| **Estimated effort** | S |
| **Filed by** | claude — 2026-12-23 review (backlog pass, while building PR #739) |

## Problem

`'😀'.length` is 2 in node and 1 on Crush. The JS walkers lower `.length` to the native `len` (`length_of` in `crates/crush-lang-js/src/lower_common.rs`), which counts characters. PR #739 makes the string methods use UTF-16 code-unit indices as node does, so `.length` now disagrees with `slice`, `charCodeAt` and `at` on the same string. It is silently wrong, and no corpus program covers it.

## Reproduction

```js
console.log('😀'.length, 'a😀b'.length);
```

node prints `2 4`; Crush prints `1 3`.

## Success criteria

- [ ] `.length` on a JS string counts UTF-16 code units on the VM and both AOT backends (or AOT is loud).
- [ ] `.length` on arrays and on native Crush strings is unchanged.
- [ ] A node-corpus program with non-BMP characters covers `.length`, `slice` and `at` together.

## Technical approach

- Lower string `.length` through the same `js.method` capability (or a `js.length` helper) that knows UTF-16; arrays keep `len`. When the receiver's type is unknown at lowering time, dispatch on the value at run time.

## Files to modify

- `crates/crush-lang-js/src/lower_common.rs` — `length_of`
- `crates/crush-vm/src/` / `crates/crush-lang-sdk/src/` — wherever `js.method` lives after PR #739

## Non-goals

- Changing native Crush `len()`.
