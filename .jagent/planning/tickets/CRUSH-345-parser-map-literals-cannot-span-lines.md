# CRUSH-345 — Parser ends map literals at the newline

| Field | Value |
|-------|-------|
| **ID** | CRUSH-345 |
| **Priority** | P3 |
| **Status** | Done — PR #663 merged 2026-12-04; call arguments followed in CRUSH-771 |
| **Phase** | M2 |
| **Assignee** | unassigned |
| **Dependencies** | none |
| **Estimated effort** | S |

## Problem

A `{ key: value }` map literal cannot span lines: the parser reports
`Expected property name but found newline` at the first line break after `{`,
so every non-trivial map must be written on one line — and a spec/config map
nested two levels deep becomes a 400-character line. Arrays span lines
happily (`[ {...},
      {...} ]` works), and map literals inside array elements work as long as
each individual map is one line.

Found while building `facet` (CLI spec maps) on 0.9.0.

## Reproduction

```bash
cat > /tmp/map.crush <<'EOF'
fn f() {
    return {
        ok: true,
        n: 1
    }
}
fn main() { print(f().ok) }
EOF
crush-run run /tmp/map.crush
# [compile] Parse errors: Expected property name but found newline at line 2, column 13,
#           Unexpected token at line 3, column 11: unexpected token in expression: `:` ...
# (checked on the v0.9.0 release binaries, 2026-10-31)
```

Both `return {` + newline and `let m = {` + newline fail identically; the
single-line form (`return { ok: true, n: 1 }`) is the only one accepted.

## Impact

- Library/package authors must flatten config maps; diffs on multi-line maps
  are unreadable and review-hostile.
- Suggests the lexer/parser treats `Newline` as a hard map terminator (or the
  map parser never consumes newlines), unlike arrays and call argument lists
  which do skip them.

## Success criteria

- [x] `{` … newline … `key: value,` … `}` parses in every expression position
      (let, return, call argument, array element, nested).
- [x] Trailing comma before `}` on its own line is accepted (or rejected with
      a targeted message, consistently for arrays and maps).
- [x] A regression test covers multi-line maps nested inside a multi-line
      array of maps.

## Technical approach

- Inspect `map_literal` parsing in `crates/crush-frontend/src/parser/mod.rs`
  (Pratt prefix for `Token::LBrace`): skip `Token::Newline` where property
  names are expected, mirroring how array/argument parsing skips newlines.
- Check the lexer's newline handling around `LBrace` — if `{` pushes a
  "same-line" mode (struct-literal disambiguation vs `if cond {`), the map-literal
  arm needs an explicit newline-skip that doesn't break block statements.

## Files to modify

- `crates/crush-frontend/src/parser/mod.rs` — map-literal newline handling.
- `crates/crush-frontend/tests/compiler_tests.rs` — multi-line map fixtures.

## Non-goals

- Allowing bare `key: value` object syntax outside braces (JS-walker territory).
- Changes to expression-terminating newline rules elsewhere.

## Resolution (2026-12-04, makalu — PR #663)

Repro re-verified on current `main` `5b12ff96` first (RULES §1): the ticket's
program failed with the four documented parse errors. **Finding while
verifying:** the ticket's premise "arrays span lines happily" no longer held —
on 0.13.0/`5b12ff96`, `[1,` + newline, `[` + newline, and a newline trailing
comma all fail with `unexpected token in expression: newline`. Same-line
trailing commas (`[1, 2,]`, `{a: 1,}`) parse on both. Since the third success
criterion demands multi-line maps inside a multi-line array, both literal
parsers got the same fix.

**Fix** (`crates/crush-frontend/src/parser/mod.rs`): `parse_object_literal`
and `parse_array_literal` now skip newlines (and comments, via the existing
`skip_newlines`) where an element/property is expected and before the
`,`/close decision after each item; the loop re-checks the closer after the
skip, so a trailing comma before `}` / `]` on its own line parses, consistent
for arrays and maps (accepted, matching the pre-existing same-line behavior).
Call argument lists are untouched; statement/block `{` handling is untouched
(the object-literal parser is only reached from expression prefix position).

**Evidence.**

- `crates/crush-frontend/tests/multi_line_map_literals.rs` — 10 tests: the
  repro in return/let/call-argument positions; multi-line maps nested inside
  a multi-line array of maps; trailing commas across lines (map and array);
  an empty map across lines; multi-line arrays of scalars; single-line
  controls for both forms.
- `cargo test -p crush-frontend`: 434 passed, 0 failed.
- `cargo clippy -p crush-frontend --all-targets`: clean.
- e2e (`crush-run`, fix branch): the repro prints `true`; a multi-line array
  of multi-line maps prints `2`; the single-line forms print unchanged.

PR head: `8efd3349` on `agent/makalu/CRUSH-345`.
