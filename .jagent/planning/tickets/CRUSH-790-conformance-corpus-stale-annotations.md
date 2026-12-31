# CRUSH-790 — Conformance corpus: fix the six files that fail on main

| Field | Value |
|-------|-------|
| **ID** | CRUSH-790 |
| **Issue** | https://github.com/nixpt/crush-ast/issues/667 |
| **Priority** | P3 |
| **Status** | Done |
| **Phase** | Correctness spine |
| **Assignee** | rocinante |
| **Dependencies** | none (corpus: CRUSH-73; errand gate: CRUSH-614) |
| **Estimated effort** | S |

## Problem

Six corpus files fail under both conformance runners. They are excused in
`tools/errand/conformance-known-failures.txt`, so the gate is green without
checking them.

## Success criteria

- [x] Each of the six files passes under `xtask` conformance and `errand run conformance`
- [x] `conformance-known-failures.txt` has no entries left for #667

## Resolution

| File | What was wrong | Fix |
|------|----------------|-----|
| `examples/crush/fibonacci.crush` | needs 1948 steps, the default budget is 1000 | `// budget: 2500` |
| `crates/tree-sitter-crush/test_lambda.crush` | the program: `\|` is bitwise or, so `mul(3)` was one argument short; the pipeline is spelled `\|>`, which the tree-sitter grammar doesn't have | `mul(3, 4)` and `print(res)`, expects `15` (`3 \| 12`). Lambdas now run in the corpus, as CRUSH-75 asked |
| `crates/tree-sitter-crush/test_lambda_types.crush` | the program works now | expects `Hello`, `Alice` |
| `crates/tree-sitter-crush/test_match.crush` | the program works now | expects `exact match`, `ten` |
| `crates/tree-sitter-crush/test_struct.crush` | the error text moved | expects the message only |
| `crates/tree-sitter-crush/test_struct_types.crush` | the error text moved; multi-line struct bodies still don't parse (CRUSH-192) | expects the message only |

The two `expect-error` lines hold the message without the stage tag or the
position. The two runners print different tags, and adding the annotation line
itself is what moved the line numbers.

## Non-goals

- Multi-line struct bodies in the parser (CRUSH-192).
- A `|>` pipeline in the tree-sitter grammar.
