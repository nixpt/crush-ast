# CRUSH-770 — Two statements on one line need no separator, so an operator in the wrong place is dropped silently

| Field | Value |
|-------|-------|
| **ID** | CRUSH-770 |
| **Priority** | P2 |
| **Status** | Backlog |
| **Phase** | Correctness spine |
| **Assignee** | unassigned |
| **Dependencies** | none; related to CRUSH-343, CRUSH-378 |
| **Estimated effort** | S |
| **Filed by** | rocinante — 2026-12-23, while closing CRUSH-343 |

## Problem

After a complete statement the parser accepts another one on the same line with nothing between them.
A unary-only operator, or a missing operator, then starts a new expression statement whose value is
thrown away. The program runs and gives a wrong result (release criterion L4).

`return` has a second form of it: `is_expression_start` does not list `~`, so `return ~a` is a bare
`return` followed by an unreachable `~a` (the same shape as #253).

## Reproduction

Measured at `main` `53807f6f` with `crush-run run`:

```crush
let a = 3
let b = a ~ 10
print(b)          // prints 3; so does `let b = a 10`

fn f(a) { return ~a }
print(f(5))       // prints null, expected -6
```

## Success criteria

- [ ] `return ~a` returns `~a`, and a test walks every token `parse_primary` can start with through
      `return` so the two lists cannot drift again.
- [ ] A statement that ends without a newline, `;`, `}` or end of file is a parse error naming the
      token that follows it.
- [ ] Every `.crush` program in the repo still parses, or is fixed in the same PR.

## Technical approach

- Add `Token::BitNot` to `is_expression_start` (one line; can land alone).
- Check for a separator in `parse_block` / `parse_program` after `parse_statement`. Statements that end
  in a block (`if`, `while`, `for`, `fn`) need none.
- The separator rule refuses programs that parse today, so it is a language change for the maintainer
  to approve before the 1.0 freeze.

## Files to modify

- `crates/crush-frontend/src/parser/mod.rs` — `is_expression_start`, `parse_block`, `parse_program`

## Non-goals

- Requiring semicolons at the end of a line.
