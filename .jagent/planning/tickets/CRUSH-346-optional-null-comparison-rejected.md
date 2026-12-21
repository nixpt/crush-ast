# CRUSH-346 — `x != null` is a type error when `x` came from a nullable function

| Field | Value |
|-------|-------|
| **ID** | CRUSH-346 |
| **Priority** | P2 |
| **Status** | In review (PR #662 open, makalu 2026-12-04) |
| **Phase** | M2 |
| **Assignee** | unassigned |
| **Dependencies** | none |
| **Estimated effort** | S |

## Problem

A user function that can `return null` is inferred as `optional<any>`, and the
semantic checker then rejects the only natural way to test it:

```
[type] type error: Cannot compare types optional<any> and null
```

Meanwhile `conv.parse_int(...)` / `conv.to_float(...)` results (also nullable)
compare against `null` fine, so the restriction is specific to inferred
user-function returns. The workaround is to stop returning `null` from helpers
and return 0/1-element arrays or `{ok, value}` maps — which every library then
has to do, and which reads worse.

Found while building `facet` (facet.crush's `__facet_find_long` /
`__facet_find_short` lookups now return `[]` or `[entry]` purely to dodge
this).

## Reproduction

```bash
cat > /tmp/opt.crush <<'EOF'
fn find(entries, name) {
    for e in entries {
        if e.long == name { return e }
    }
    return null
}
fn main() {
    let x = find(["a"], "a")
    if x != null { print("found") } else { print("missing") }
}
EOF
crush-run run /tmp/opt.crush
# [compile] Cannot compare types optional<any> and null
```

Control: `let n = conv.parse_int("x", 10); if n == null { … }` compiles.

## Success criteria

- [x] `== null` / `!= null` are allowed (and narrow) on values of type
      `optional<T>` wherever a host-cap result of the same shape is allowed.
- [x] `if x != null { x.field }` type-checks without a cast.
- [x] Regression tests cover inferred-optional returns, including from
      methods with multiple `return` sites (one null, one value).

## Technical approach

- Find the comparison rule in `crates/crush-frontend/src/semantics.rs` that
  rejects `optional<any>` vs `null` (grep `Cannot compare types`); permit
  `Optional(_) == Null` / `!=` and narrow the bound value in the true branch —
  mirroring whatever path lets `conv.parse_int`'s result through.
- Confirm whether declared/annotated types exist for return values; if so, an
  explicit `-> ?T` may already sidestep this and only inference is broken.

## Files to modify

- `crates/crush-frontend/src/semantics.rs` — comparison + narrowing rule.
- `crates/crush-frontend/tests/` — inferred-optional fixtures.

## Non-goals

- Full sum types / option unwrapping operators (`?.`, `??`).
- Changing what `type_of(null)` reports.

## Resolution (2026-12-04, makalu — PR #662)

Repro re-verified on current `main` `5b12ff96` first (RULES §1): the ticket's
program failed with `[compile] Cannot compare types optional<any> and null`;
the `conv.parse_int` control compiled.

**Fix** (`crates/crush-frontend/src/semantics.rs`):

- The `==`/`!=` comparison rule now allows `optional<T>` vs `null` in either
  operand order; ordering (`<`, `>`, `<=`, `>=`) against `null` stays refused.
- Null-narrowing: in `if x != null { … }` a variable of an inferred-optional
  type is the unwrapped value inside the then-branch; `x == null` mirrors the
  narrowing into the else branch. Applied in both `check_stmt_inner` and the
  return-type inference walk (`collect_return_types_in_order`) — the walk also
  type-checks expressions (this is where the repro's `x.long` first failed:
  "Cannot access field 'long' on non-struct type optional<any>", before the
  statement checker ever ran), so it needs the same narrowing. The narrowed
  binding is defined in a scratch scope and cannot outlive the branch.

**Evidence.**

- `crates/crush-frontend/tests/optional_null_narrowing.rs` — 6 tests: the
  repro (two return sites, one null one value), mirrored operand order
  (`null != x`), field access without a cast in both branches, no leak past
  the branch (a second comparison outside still type-checks), and ordering
  against `null` still refused.
- `cargo test -p crush-frontend`: 457 passed, 0 failed.
- `cargo clippy -p crush-frontend --all-targets`: clean.
- e2e (`crush-run`, fix branch): the repro compiles and runs (its remaining
  runtime error is the repro's own `e.long` on a *string* array — a runtime
  semantic outside this ticket); with map entries,
  `if x != null { print(x.long) }` prints the value and
  `if y == null { … } else { print(y.long) }` prints the else value; the
  `conv.parse_int` control is unchanged.

PR head: `2bf01072` on `agent/makalu/CRUSH-346`.
