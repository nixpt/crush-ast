# CRUSH-193 — Polyglot marshaling: Python read-modify-write not injected; blocks inside `try` get no marshaling

| Field | Value |
|-------|-------|
| **ID** | CRUSH-193 |
| **Priority** | P1 |
| **Status** | In Progress |
| **Phase** | M1 |
| **Assignee** | unassigned |
| **Dependencies** | none |
| **Estimated effort** | S |
| **Filed by** | claude — 2026-10-09 test-drive sweep, reproduced on `main` `554f077` (debug build) |

## Problem

Both in `crates/crush-lang-sdk/src/compile.rs` `prepare_stmts`:

- `let n = 5` then `@python {\nn = n * 2\n}` → `NameError: name 'n' is not defined`.
  The Python analyzer excludes names that are also bound from `reads`. The JS
  equivalent works.
- `let n = 5` + `try { @python { m = n*2 } print(m) } catch e {}` →
  `Undefined variable: m`; the same code inside `if` works. There is no `TryCatch` arm (~line 170).
- `@bash`/`@python` output loses its trailing newline (`bash 5` and the next print merge).

## Success criteria

- [x] Read-modify-write names are both injected and extracted (Python: `n = n * 2`,
      `n += 1`, `if n > 1: n = 0`; a change no output carries out is warned about).
      Still open for JavaScript: `n += 1` / `n++` as the only use of `n` is not injected.
- [x] `prepare_stmts` recurses into try/catch (and any other block-bearing statement):
      lambdas, `match` arms, `scope`, methods, `semantic_switch`. Tests:
      `crush-lang-sdk/tests/polyglot_block_positions.rs`.
- [ ] Polyglot output newlines preserved.
