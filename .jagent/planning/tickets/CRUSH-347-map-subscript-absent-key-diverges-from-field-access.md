# CRUSH-347 — Map subscripting an absent key errors; field access returns null

| Field | Value |
|-------|-------|
| **ID** | CRUSH-347 |
| **Priority** | P3 |
| **Status** | In review (draft PR open, makalu 2026-12-04 — captain ruling implemented) |
| **Phase** | M2 |
| **Assignee** | unassigned |
| **Dependencies** | none |
| **Estimated effort** | S |

## Problem

The two ways to read a map key disagree on a missing key:

- `m.field` (static GET_FIELD on a map) → `null` (confirmed on 0.9.0)
- `m["field"]` / `m[k]` (dynamic subscript, ARR_GET with a string index) →
  `[runtime] type error: expected present map key, got absent key`

So loops that read through computed keys must pre-initialise every key, and
libraries that derive key names at runtime (`"level_" + conv.to_str(i)`)
cannot probe for existence at all. The divergence is invisible in tests that
only use field access.

Found while building `facet`: the parse result map must pre-seed every
declared option key with `null` solely so the dynamic reads in the choices /
required checks don't abort.

## Ruling (captain, 2026-12-04, relayed by vega — supersedes the original recommendation below)

The original recommendation — make both forms return `null` — is **rejected**:
it would turn a typo in a computed key into a silent `null`, the exact
silent-wrong class this repo files P0s for. The ruled contract:

1. `m[k]` on a missing key stays **LOUD** (the catchable KeyError /
   `expected present map key` posture; `map_ops.rs` and the pinned
   `crush200_dict_missing_key_and_int_key_fail_loud` test are untouched).
2. `m.field` on a missing key stays `null` (#74/#77/CRUSH-134; untouched).
3. **New builtins** so code that builds keys at runtime can probe instead:
   - `has_key(m, k) -> bool` — true for a present key, even when its value is null.
   - `map_get(m, k, default)` — the value when `k` is present (even when that
     value is null), else `default`.
   Both on PortableVm, the scheduler, and both AOT backends (Rust + C codegen),
   exact or loud, never silently wrong; the lookup lives in `map_ops.rs`
   (`map_get_or`) / the AOT prelude helpers — not duplicated per call site.
4. Semantics: `map_get` is typed `Any`, so the computed-key probe pattern
   `let v = map_get(m, k, null); if v != null { v.x }` type-checks (works with
   or without CRUSH-346's optional narrowing — #662 was still open when this
   landed; noted to vega).
5. Docs: the README documents dot = lenient (null), bracket = strict (error),
   and `has_key`/`map_get` for computed keys.
6. JS `Map.prototype.get`/`.has` lower to hidden `__js_map_get`/`__js_map_has`
   (crush-lang-js `lower/host.rs`) with full JS key semantics — routing them
   onto the string-keyed builtins would change JS behavior, so that is a
   follow-up: CRUSH-615.

## Success criteria

- [x] `has_key(m, k)` is true/false exactly — true for a present key whose
      value is null; loud (`expected map`) on a non-map receiver; loud
      (`string key`) on a non-string key.
- [x] `map_get(m, k, default)` returns the stored value when `k` is present —
      including a stored `null`, never the default in that case — and
      `default` when absent; loud on the same wrong-shape cases.
- [x] `m[k]` on a missing key still errors on the scheduler and PortableVm
      (and AOT Rust); the pinned Python KeyError test still passes.
- [x] `m.field` on a missing key still returns null (untouched).
- [x] Both builtins work on PortableVm, the scheduler, AOT Rust and AOT C
      with parity tests (`crush-aot/tests/map_probe_parity.rs`), plus sdk
      differential tests (`crush-lang-sdk/tests/map_probe_builtins.rs`).
- [x] `let v = map_get(m, k, null); if v != null { v.x }` type-checks.
- [x] README documents the two postures and the probe builtins.
- [x] JS `Map` routing follow-up filed (CRUSH-615).

## Non-goals

- Insert-on-read (`m[k]` auto-creating entries).
- Changing map literal parsing (CRUSH-345).
- Changing either existing read posture (see the ruling).
- Routing JS `Map`/`Set` helpers onto the string-keyed builtins (CRUSH-615).

## Original recommendation (superseded by the ruling — kept for the record)

Define the contract explicitly and make both forms agree: either
missing-key reads return `null` in both, or both report a catchable
error. (Recommendation was: return `null` for both, matching field access
and the JS/Python walkers' expectations — but check walker reliance
first, since `map_index` is shared.) The walker-reliance check found the
loud posture is deliberate (CRUSH-200, pinned test), which is what went to
the captain.

## Technical approach (as implemented)

- `map_ops.rs`: new `map_get_or(map, key, default)` beside `map_get`; the
  key validation stays `map_key_string`.
- `receiver_builtins.rs`: `has_key` / `map_get` cap arms over the map_ops
  helpers; scheduler + portable route them through the same
  `receiver_builtins::call_cap` list as `arr_get`/`arr_set`; registered in
  `caps.rs` (`argc` pinned, not privileged).
- `crush-frontend`: `has_key` / `map_get` rows in
  `walker_intrinsics::BUILTINS` (Bool / Any) + `compile_call` arms lowering
  to `cap_call` — the `compiler_and_table_agree` test keeps the two in sync.
- `crush-aot` Rust codegen: prelude helpers `map_has_key` / `map_get_or`
  beside `map_index` (loud on non-string keys) + cap_call arms (loud on a
  non-map receiver, like `pop`).
- `crush-aot` C codegen: cap_call arms over the `CrushObject` field scan,
  loud via `_crush_arith_error` on wrong shapes.
