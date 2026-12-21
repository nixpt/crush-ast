# CRUSH-zorro-26 — AOT Rust/C read missing values as `null` where the VM errors (silently wrong)

| Field | Value |
|-------|-------|
| **ID** | CRUSH-zorro-26 |
| **Priority** | P0 |
| **Status** | In review (PR open, makalu 2026-12-04) |
| **Phase** | JS/TS parity spike |
| **Assignee** | makalu |
| **Dependencies** | none (found by the CRUSH-zorro-4 harness, #198) |
| **Estimated effort** | M |
| **Filed by** | vega — 2026-10-15, from the JS/TS parity harness's AOT baseline |

## Problem

The parity harness (CRUSH-zorro-4, #198) found programs that the **VM rejects loudly** but that **AOT Rust and
AOT C run silently wrong**. From the outputs, the AOT runtimes read an undefined name, an uninitialised slot,
an out-of-range index or a missing field as `null` (and leave rest/spread unexpanded) where the VM raises an error:

| program | node | VM | AOT Rust + C |
|---|---|---|---|
| `console.log(NaN === NaN)` | `false` | loud ("uninitialised slot") | `true` |
| `let u; console.log(u, [1][5], ({}).x)` | `undefined undefined undefined` | loud | `null null null` |
| `console.log('a', 1, true, null, undefined)` | `a 1 true null undefined` | loud | `a 1 true null null` |
| `const o={a:{b:5}}; console.log(o?.a?.b, o?.x?.y)` | `5 undefined` | loud | `5 null` |
| `function s(...xs){return xs.length} console.log(s(1,2,3))` | `3` | loud | `0` |
| `const a=[1,2]; const b=[...a,3]; console.log(b.length, b[2])` | `3 3` | loud | `2 null` |

**Update 2026-10-15 (after #199):** the bug is now visible in a program that used to be loud.
`function g(a, b = 10) { return a + b } console.log(g(1))` prints `1` on AOT Rust and C (node: `11`). The
missing argument is read as `null`, and #199's correct JS `+` treats `null` as 0. Before #199, `1 + null`
errored. It's tracked in `js_parity.rs`'s silent list under this ticket. As `js.*` semantics land, more of
these AOT null-reads will surface the same way, which raises the urgency of this ticket.

**Update 2026-10-15 (CRUSH-zorro-18):** the swc lowering now refuses default parameters at walk time. The VM already failed on them ("stack underflow"), so this removed the `fn_default_param` / `fn_default_param_more` pins from `RUST_SILENT`. The boa lowering supports defaults by adapting calls, so it passes no missing argument. The backend class remains, and so does its sibling CRUSH-zorro-54 (an unassigned local read as `null`): AOT must error wherever the VM does.

Also, **the two AOT backends disagree with each other**:
`console.log('1' == 1, 0 == '', 2 != '2')` gives node `true true false`, VM and AOT Rust `false false true`,
and AOT C `false false false`.

This breaks the exact-or-loud bar at the **backend** level, for every frontend, not only JS. Any language whose
lowering reaches these paths can get a silently wrong answer from AOT where the VM would have refused.

## Success criteria

- [ ] For each case above, AOT Rust and AOT C either match the VM's behaviour (the same error, as a non-zero
      exit with a message) or refuse at compile time. Never a silent `null`/`0`.
- [ ] Root-cause each class in the codegen (load of an undefined local/slot, index out of range, missing map
      field, rest/spread, NaN equality) and fix it at the runtime-helper level, so every frontend benefits.
- [ ] AOT Rust and AOT C agree with each other on every comparison operator. Add a cross-backend
      differential test over a small operator matrix (int/float/str/bool/null, `== != < <= > >=`).
- [ ] The harness's AOT `KNOWN_SILENT` entries for these programs move to match or loud.
- [ ] Check the Python parity corpus (`python_parity.rs`) and the other walker corpora for the same class.

## Notes

- Inferred from outputs, not yet traced in the codegen (per the harness author).
- Related: `enter_try` is unsupported on AOT, so try/catch/finally is loud there. That's fine under the
  bar, but worth a ticket of its own if AOT should support exceptions.
- Owner: whoever owns `crates/crush-aot/src/{codegen,codegen_c}.rs` runtime helpers. Not JS-walker work.

## Dispatch

Work in a worktree under `crush-ast/.jagent/worktrees/<you>` (a sibling of the `buckets` symlink). The
harness is `crates/crush-aot/tests/js_parity.rs` (after #198 lands); reproduce each row there and with a
minimal Crush program, since the bug is backend-level. Gates: `cargo test -p crush-aot`,
`CRUSH_GC_STRESS=1 cargo test -p crush-aot`, `python_parity`, clippy. Commit trailer
`Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Ready-for-review PR; don't merge.

## Resolution (2026-12-04, makalu — PR open)

Re-probed every class on current `main` (`cf27f5ca`) first (RULES §1) — the
live ground truth was narrower than the ticket's table, and one row had
already been fixed by later work:

- `let u;` + read: **all three engines print `null`** today (the swc lowering
  stores an explicit null; zorro-54 made unassigned loads loud) — no AOT
  divergence left.
- `({}).x` missing field: **all three print `null`** (the VM's GET_FIELD on
  maps is lenient-null, #74/#77) — no divergence left.
- The comparison matrix (`== != < <= > >=` over int/float/str/bool/null):
  **the VM, AOT Rust and AOT C already agree** on every cell, including the
  old C-backend disagreement (`2 != '2'` now `true` everywhere) — fixed by
  the later js-ops work, not by this ticket.
- The live class was the **array-index family**: `[1][5]` (out-of-range
  read), `('ab')[5]` (string, same bounds error), `[1]['x']` (non-Int
  index), `a[5] = 2` (out-of-range set) and non-array receivers (`5[0]`,
  `null[0]`) — the VM raises `array index out of range: N (len M)` /
  `array index must be int, got T` / `type error: expected array, map, or
  string, got T`, and both AOT backends silently produced `null` (reads) or
  silently dropped the write (sets). Negative indices WRAP on the VM
  (`[1][-1]` is the last element) and already wrapped on AOT.

**Fix** — at the runtime-helper level, so every frontend benefits:

- AOT Rust (`codegen.rs` runtime helpers): `arr_index(idx, len)` mirrors
  `need_array_index` + `wrap_index` (Int required, `-len..len`, loud with the
  VM's own error text); `value_type_name` for the messages;
  `index_receiver_loud(expected, got)` for the receiver refusals. The ARR_GET
  (opcode + cap), ARR_SET (opcode + cap) and index-op arms now go through
  them; the map arms keep `map_index`/`map_index_set` (loud, matching the
  VM's subscript contract) and the lenient GET_FIELD contract is untouched.
- AOT C (`codegen_c.rs` runtime template): `_value_type_name`,
  `_crush_type_error`, `_arr_index`, `_str_char_count` +
  `_str_char_at_index` (the old `_str_char_at` returned null on out of
  range); the same four arms rewritten.

**Evidence.**

- `crush-aot/tests/zorro26_backend_contract.rs` (3 tests): every index family
  is loud on Rust AND C with the VM's error text (and the negative-wrap
  control stays matching); the 150-cell comparison matrix agrees across VM,
  AOT Rust and AOT C; `misc_undefined` is loud on both backends with the
  VM's bounds error.
- `js_parity.rs`: `misc_undefined` moved from `RUST_SILENT`/`C_SILENT` to
  `RUST_LOUD`/`C_LOUD` (the lists now hold no silently-wrong entry); the
  remaining node divergence (undefined-vs-null VALUES) is CRUSH-zorro-12's.
- `python_parity.rs`: no silent list existed; the suite passes (exit 0).
- `cargo test -p crush-aot`: full suite exit 0; `CRUSH_GC_STRESS=1 cargo
  test -p crush-aot`: 0 failures; clippy `-D warnings` (pinned 1.100.0):
  exit 0.
