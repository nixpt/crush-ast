# CRUSH-615 — Route the JS `Map`/`Set` host helpers onto shared map builtins where semantics allow

| Field | Value |
|-------|-------|
| **ID** | CRUSH-615 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | M6 (JS parity) |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-347 (the `has_key` / `map_get` builtins) |
| **Estimated effort** | M |

## Problem

`crush-lang-js` lowers JS `Map.prototype.get/set/has/delete/…` and the `Set`
family to hidden compiler-owned helpers (`__js_map_get`, `__js_map_has`,
… — `crush-lang-js/src/lower/host.rs`, the `HostFns` block ~442-500). Those
helpers carry full JS semantics: keys of ANY type (identity-keyed objects),
insertion order, `NaN` keys, `Map`/`Set` as distinct shapes.

CRUSH-347 added string-keyed builtins `has_key(m, k)` and
`map_get(m, k, default)` on every engine. The question raised during the
CRUSH-347 ruling: can `__js_map_get`/`__js_map_has` sit on the new builtins?

## Why not now (the finding, 2026-12-04)

No — not without a semantics decision. The new builtins are string-keyed
(`map_key_string` rejects non-string keys loudly) and there is no JS `Map`
value shape to receive them; routing `.get`/`.has` onto them would silently
change JS programs that use object/function keys or `NaN`. The JS helpers
also serve `Set` (a different shape). This is the CRUSH-zorro-12/17 JS
values-and-builtins territory, not a mechanical rerouting.

## Possible shape (when picked up)

1. Decide the JS `Map` value model first (zorro-17's builtins work): a
   distinct runtime shape vs a plain Crush map with a key-encoding rule.
2. If a string-keyed subset is chosen for `Map`, lower `.get(k)` /
   `.has(k)` for the cases the builtins cover exactly (string keys) and
   keep the hidden helpers for the rest — or refuse loudly, never silently.
3. Parity bar stays: VM exact vs `node`, AOT exact-or-loud.

## Non-goals

- Changing the new `has_key` / `map_get` contract (CRUSH-347's ruling).
- Touching `m.field` / `m[k]` postures.
