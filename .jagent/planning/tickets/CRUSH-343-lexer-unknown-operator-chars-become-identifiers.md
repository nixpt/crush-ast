# CRUSH-343 — Lexer: an unknown operator character becomes an identifier

| Field | Value |
|-------|-------|
| **ID** | CRUSH-343 |
| **Priority** | P2 |
| **Status** | Done — the identifier fallback went with CRUSH-378 (#655); characters pinned and errors sharpened 2026-12-23 |
| **Phase** | Correctness spine |
| **Split from** | CRUSH-75 (whose lambda half is done) |

## Problem

`crush-frontend`'s lexer turns a character it has no token for into `Token::Ident` — e.g. a lone `&`
(`crates/crush-frontend/src/parser/lexer.rs:1123`: `// Single & as ident for now`). So a typo or an
unsupported operator becomes a confusing *semantic* error instead of a lexical one:

```crush
let a = 3
let b = a & 1
print(b)
```

```text
[compile] Undefined variable: &
```

It fails loudly (not silently wrong), but the message points at the wrong problem.

## Done when

- [x] Every character with no token is a lexer error naming it and its position, e.g.
      `unexpected character '&' at line 2, column 11` (or `&` is given a real meaning, if bitwise
      operators are wanted — a language decision, not this ticket's).
- [x] A test per formerly-ident-ified character.

## Resolution (2026-12-23, rocinante)

Re-ran the reproduction on `main` `53807f6f` first (RULES §1). It no longer reproduces: `bd7aa115`
(#655, CRUSH-378) gave `&`, `^` and `~` real tokens and removed the `// Single & as ident for now`
fallback, so the program above prints `1`. `a &= 10`, which used to assign to a variable called `&`
(#450), is a parse error naming the unsupported compound assignment.

What was left, done here:

- Nothing pinned the rule. `crates/crush-frontend/tests/unknown_characters.rs` now covers each
  formerly-identified character, every position an unknown one can appear in, and the rule over all of
  Unicode: a lone character lexes as an identifier only if it is a letter or `_`.
- The error printed the raw character, so a zero-width space, a byte-order mark or a control character
  showed as nothing, and a pasted en dash looked like a minus. It now quotes the character, adds the code
  point outside ASCII, and gives only the code point when there is nothing to see:

```text
Unexpected token at line 2, column 11: Unexpected character: `$`
Unexpected token at line 2, column 11: Unexpected character: `–` (U+2013)
Unexpected token at line 2, column 11: Unexpected character: U+200B
```

Found while checking, filed separately: CRUSH-770 (`return ~a` returns null; `let b = a ~ 10` drops
the `~ 10`). Those characters lex correctly; the parser runs two statements together.
