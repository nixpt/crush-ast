# CRUSH-772 — `let x = x + 1` reads null when a closure captures `x`

| Field | Value |
|-------|-------|
| **ID** | CRUSH-772 |
| **Priority** | P3 |
| **Status** | Done — fixed in the CRUSH-771 PR |
| **Phase** | Correctness spine |
| **Assignee** | unassigned |
| **Dependencies** | none; related to CRUSH-251, CRUSH-771 |
| **Estimated effort** | S |
| **Filed by** | rocinante — 2026-12-23, while fixing #634 |

## Problem

A second `let` of a name in the same scope makes a new cell for a captured variable before it runs the
initializer, so the initializer reads the new, empty cell instead of the old value. It fails loudly.

## Reproduction

```crush
fn f(x) {
    let x = x + 1
    return || x
}
print(f(1)())
```

```text
[runtime] type error: expected numeric, got null
```

Expected `2`. Without the closure it works, and so does an inner block (`if c { let x = x + 1 }`), which
CRUSH-771 gives a variable of its own.

## Success criteria

- [x] The program above prints `2` on the scheduler and PortableVm.
- [x] A closure that calls itself by its own name (`let f = |n| … f(n - 1)`) still works, and closures
      made in different loop iterations still keep their own binding.

## Resolution (2026-12-31)

As proposed below. Walker declarations (JS `let` / `const`) keep the cell first: there
`const o = {f: () => o}` captures the new `o`.

## Technical approach

- `Statement::VarDecl` in `crates/crush-frontend/src/compiler.rs` emits `cell_new` before the
  initializer so that a closure can capture its own name. Do that only when the initializer is a
  closure; otherwise evaluate the initializer first, then make the cell.

## Files to modify

- `crates/crush-frontend/src/compiler.rs`
