# CRUSH-771 — Calls across lines, the map-probe hint, and block-scoped `let` (#627, #626, #634)

| Field | Value |
|-------|-------|
| **ID** | CRUSH-771 |
| **Priority** | P2 |
| **Status** | Done — this ticket and its fix land in the same PR |
| **Phase** | Correctness spine |
| **Assignee** | rocinante |
| **Dependencies** | none; builds on CRUSH-345 (#663) and CRUSH-347 (#669) |
| **Estimated effort** | M |
| **Filed by** | rocinante — 2026-12-23, from GitHub issues #626, #627 and #634 |

## Problem

Re-run on `main` `53807f6f` first (RULES §1). Two of the three issues were half done:

- **#627:** list and map literals span lines since CRUSH-345. Call arguments, parameter lists, grouped
  expressions, indexes and an operator at the end of a line inside brackets did not.
- **#626:** `has_key(m, k)` and `map_get(m, k, default)` exist since CRUSH-347. An author who tried the
  names the issue proposes was sent the wrong way (`collections.has_key` → "did you mean
  `collections.keys`?"), and `"a" in m` said only "Expected `)` but found `in`".
- **#634:** reproduced in full, and wider than the report. An inner `let x` overwrote an outer `x`
  silently, for `if`, `while`, `for`, `match`, `catch` and `scope` alike, and changed a function's own
  parameter. A `let helper` in a block hid the function `helper` for the rest of the function; with an
  imported function that was a compile error.

## Success criteria

- [x] Inside `(…)` and `[…]` a line break only separates tokens; a trailing comma is accepted; a `{`
      block inside them still ends its statements at the end of the line.
- [x] An unclosed bracket is still reported on its own line.
- [x] The names #626 proposes point at `has_key` / `map_get`; `in` as an operator says what to call.
- [x] A `let` ends with its block or closure on the scheduler, PortableVm, AOT Rust and AOT C, for
      outer variables, parameters, functions, imported functions and module names.
- [x] No program in the repo changes output except the one that relied on the leak.

## Resolution (2026-12-23, rocinante)

- **Lines:** `join_bracketed_lines` in `crush-frontend/src/parser/mod.rs` drops newlines and comments
  directly inside a closed `(…)` or `[…]` before parsing.
- **Map keys:** `stdlib_names::CONVENTIONAL` gains the four names; the parser refuses `in` after an
  expression by name.
- **Scope:** new pass `crush-frontend/src/scoping.rs`. The checker already had block scope; the engines
  key locals by name. The pass gives an inner binding a storage name of its own (`x__2`) when its name
  also means something else in the function, as the Rust walker does (CRUSH-xps-6). It runs before the
  optimizer, which folds `if true { … }` into the block around it, and again at the start of code
  generation for callers that skip the optimizer; the second run finds nothing to do. Import resolution
  now tracks the same scopes, where it used to treat a local as shadowing an import everywhere in the
  function. Functions lowered from other languages are left alone.

**Behaviour change:** `let` inside a loop or branch no longer updates an outer variable. A program that
wrote `let i = i + 1` to advance an outer `i` must write `i = i + 1`; left as it is, the loop never
ends. `examples/cpu/q6k_dequant_kernel.crush` did this in two loops and is fixed here. Of the 172
`.crush` files in the repo, no other one that runs changed its output, and none compiles to different
CASM. `examples/crush/benchmark.crush` and `calculator.crush` used the same idiom and are fixed too,
though they are `expect-error` examples that have never compiled here.

## Not done here

- `get(xs, i, default)` for arrays, an optional extra in #626: `map_get` takes maps only.
- `key in m` as syntax, optional in #626: a language decision, and the message now names the function.

## Follow-up (2026-12-31, on merging v0.16.8)

Found by reading and by about 3,000 random programs checked against a lexically scoped reference:

- [x] A `@lang` output stored under another name (`x__2`) was recorded by the optimizer as `x`, so a loop
      condition or a later read was folded to a stale constant. Same slip in the "provably an array" pass.
- [x] The scope pass runs twice, and the second run dropped the storage names of `@lang` blocks. It now
      starts from the names the first run gave; a test runs it twice.
- [x] A closure capturing a `catch` or `match` variable over an outer variable of that name became a compile
      error naming `e__2`. These variables are now captured like a `let`, one per run.
- [x] A closure capturing a variable only a `@lang` block declares read an unset slot.
- [x] A range loop variable (`for helper in 0..2`) or `@lang` output named like a function read the function.
- [x] `let helper = helper(1)` in a function's own scope read the unset variable.
- [x] A `@python`, `@javascript` or `@bash` block that reads a variable whose Crush block has ended is a
      compile error; it used to get the leaked value. A name that a `use @lang` import binds is not refused.
- [x] `crush-debug`: `print x` also shows an inner block's `x`, and finds a name only blocks bind. Which one is
      in scope isn't recorded in the debug info, so both are shown.
- [x] CRUSH-772.
