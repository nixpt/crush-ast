# CRUSH-687 — JS host globals (`document`, `fetch`, `performance`, `location`) lower to capability calls

| Field | Value |
|-------|-------|
| **ID** | CRUSH-687 |
| **Priority** | P2 |
| **Status** | Backlog |
| **Phase** | JS/TS parity spike |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-252 (a real DOM provider), CRUSH-zorro-44 (method receivers) for the object-shaped part |
| **Estimated effort** | M |
| **Filed by** | panini — 2026-12-15, from the CRUSH-276 re-measure (GitHub issue #687) |

## Problem

A browser-shaped JS file reads host globals that no scope binds, and the boa lowering refuses each one: `document.body`, `document.createElement()`, `fetch` used as a value, `performance.now()`, `location.search`, and `new URLSearchParams(…)`. The builtin table (`lower/builtins.rs`) has a `// ── host ──` section with two rows (`fetch(...)` as a call → `net.http_get`, and `xip.invoke`), so the mechanism for a host-call row exists. There is no DOM row and no clock row, and a host global read as a *value* (`fetchImpl = fetch`, `container || document.body`) has no mechanism at all.

The Crush VM already has DOM opcodes and ten `dom_native.*` gates, but they are stubs that echo (CRUSH-33, CRUSH-252 is the real provider, Backlog), and the JS walker does not emit them.

## Evidence

Measured at `main` `55f5fa9f` with the CRUSH-276 harness, boa lowering. First blocker for 4 of 37 maya-engine files: `engine/Hud.js:5` (`document`), `engine/Transport.js:4` (`fetch` as a default value), `engine/core/Loop.js:18` (`performance.now()`), `engine/Realism.js:17` (`new URLSearchParams`). Also seen: `document.createElement()` at two places in the maya tip, `engine/Input.js:21` (`dom.addEventListener` on a parameter).

Repros:

```js
export function f() { return document.body; }       // `document`, which is not defined
export function g() { return performance.now(); }   // `performance.now()` is not supported
```

## Success criteria

- [ ] A decision recorded for how a host global is spelled in CAST: a capability call per member (`document.querySelector(s)` → `dom.query(s)`) for the procedural subset first, an opaque handle for the node it returns, and a refusal by name for everything else.
- [ ] `performance.now()` and `Date.now()` lower to a clock capability that the grants can withhold.
- [ ] A host global read as a value is either lowered or refused by name (today `fetch` as a value is "not defined" while `fetch(x)` as a call is a row).
- [ ] No grant, no access: a script that uses `dom.*` without the grant fails with the capability's name, not null.
- [ ] Design note `docs/research/CRUSH-JS-NOONOO.md` is the starting point for the DOM subset and the handle model.

## Non-goals

- The whole DOM. The subset in the design note only.
- Event listeners that take a JS closure: that needs callbacks (CRUSH-zorro-20) and a host-to-VM job path (CRUSH-254).
