# CRUSH-748 — JS `.length` of a string with a non-BMP character counts characters, not UTF-16 units

| Field | Value |
|-------|-------|
| **ID** | CRUSH-748 |
| **Priority** | P3 |
| **Status** | Done |
| **Phase** | JS/TS parity spike |
| **Assignee** | rocinante |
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

- [x] `.length` on a JS string counts UTF-16 code units on the VM and both AOT backends (or AOT is loud).
- [x] `.length` on arrays and on native Crush strings is unchanged.
- [ ] A node-corpus program with non-BMP characters covers `.length`, `slice` and `at` together. (`str_length_utf16` covers `.length`; `slice` and `at` are PR #739's, which isn't on `main`.)

## Technical approach

- Lower string `.length` through the same `js.method` capability (or a `js.length` helper) that knows UTF-16; arrays keep `len`. When the receiver's type is unknown at lowering time, dispatch on the value at run time.

## Files to modify

- `crates/crush-lang-js/src/lower_common.rs` — `length_of`
- `crates/crush-vm/src/` / `crates/crush-lang-sdk/src/` — wherever `js.method` lives after PR #739

## Non-goals

- Changing native Crush `len()`.

## Resolution (2026-12-24, rocinante, branch `agent/rocinante/CRUSH-748-js-length-utf16`)

- Reproduced on `main` `53807f6` (0.15.5), both lowerings: `1 3`; now `2 4`.
- `x.length` lowers to a new `js.length` capability on both JS lowerings: a string gives its UTF-16 code units, an array its element count, anything else the same type error `len` gave. The count is `js_core::js_len`, already used by `console.log`'s line breaking and shared with the AOT Rust runtime; AOT C uses its existing twin `_js_len16`.
- Crush's own `len` is unchanged. Array destructuring still guards with `len`: a JS string iterates by character, so `const [a, b] = '😀b'` is `😀`, `b`.
- Cost: a capability call instead of an opcode. A loop that does nothing but `i < a.length` and one array read is about 22% slower (123 → 150 ms for 300,000 iterations, release build).
- FastVM and the JIT have none of the `js.*` capabilities (a JS `if` already needs `js.truthy`), so `.length` is loud there, like the rest.
- Found on the way: `s[i]` still indexes by character. Filed as CRUSH-760.
