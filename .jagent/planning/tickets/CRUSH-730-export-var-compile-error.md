# CRUSH-730 — `export_var` / `import_var` compile to NOP: make them a compile error

| Field | Value |
|-------|-------|
| **ID** | CRUSH-730 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | M1 — correctness |
| **Assignee** | unassigned |
| **Dependencies** | none |
| **Estimated effort** | XS |
| **Filed by** | claude — 2026-12-23 review (VM comparison with exosphere's nanovm) |

## Problem

exosphere's nanovm had `export_var`/`import_var` for variables shared between tasks. crush-ast's CASM lowering turns `export_var` into `NOP` (`crates/crush-lang-sdk/src/compile.rs:1871`), so a program written against the old semantics compiles and silently does nothing.

## Success criteria

- [ ] `export_var` (and `import_var`, if it reaches the lowering) fails to compile with an error that says it isn't supported and what to use instead.
- [ ] A test pins the error.

## Files to modify

- `crates/crush-lang-sdk/src/compile.rs`

## Non-goals

- Bringing shared variables back.
