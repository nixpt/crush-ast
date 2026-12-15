# CRUSH-688 — boa: destructuring loop heads (`for (const [k, v] of m)`)

| Field | Value |
|-------|-------|
| **ID** | CRUSH-688 |
| **Priority** | P2 |
| **Status** | Backlog |
| **Phase** | JS/TS parity spike |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-287 (done), CRUSH-zorro-17 (Map iteration) |
| **Estimated effort** | S |
| **Filed by** | panini — 2026-12-15, from the CRUSH-276 re-measure (GitHub issue #688) |

## Problem

`for (const [k, v] of m) {}` and `for (const {a} of xs) {}` refuse with "a destructuring loop variable is not supported". CRUSH-287 listed destructuring loop heads as out of scope ("stay loud") and no follow-up ticket was opened.

## Evidence

Measured at `main` `55f5fa9f`, boa lowering, re-run on two one-line files:

```js
export function f(m)  { let s = 0; for (const [k, v] of m)  { s += v; } return s; }   // line 1, column 52
export function g(xs) { let s = 0; for (const {a} of xs)     { s += a; } return s; }  // line 1, column 51
```

First blocker for maya-engine `engine/Registry.js:15` (`for (const [id, entry] of this.entries)`), 1 of 37.

## Success criteria

- [ ] Array and object patterns in a `for…of` / `for…in` head lower on boa, with the same semantics as CRUSH-287's declarations (missing element → `undefined`/null).
- [ ] Nested patterns and defaults follow whatever CRUSH-287 does for declarations.
- [ ] Both repros above match node in the parity harness.
- [ ] `catch` parameters and destructuring *assignment* stay loud unless taken here explicitly.
