# CRUSH-760 — JS `s[i]` on a string with a non-BMP character indexes characters, not UTF-16 units

| Field | Value |
|-------|-------|
| **ID** | CRUSH-760 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | JS/TS parity spike |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-748; related to CRUSH-zorro-14 (PR #739: `charAt`, `at` and `charCodeAt` in UTF-16 units) |
| **Estimated effort** | S |
| **Filed by** | rocinante — 2026-12-24, found while fixing CRUSH-748 |

## Problem

`s[i]` lowers to the `index` op, which counts characters, while `s.length` counts UTF-16 code units since CRUSH-748. The two only differ on a string with a character outside the BMP. There, an index past such a character reads the wrong character silently, and an index near the end is out of range.

## Reproduction

```js
const s = 'a😀bc';
console.log(s[3], s[s.length - 1]);
```

node prints `b c`. Crush reads `c` for `s[3]`, then stops with an out-of-range error for `s[4]`.

## Success criteria

- [ ] An index into a JS string counts UTF-16 code units on the VM and both AOT backends.
- [ ] An index that would give half of a surrogate pair is a loud error (a Crush string can't hold one), as PR #739 does for `charAt`.
- [ ] Array, map and object indexing is unchanged, and its cost is measured: the receiver's type isn't known at lowering time.
- [ ] A node-corpus program covers it.

## Technical approach

- A `js.index` capability beside `js.length`: a string goes through UTF-16 units, everything else through the shared `arr_get` implementation.

## Non-goals

- Changing native Crush `s[i]`.
