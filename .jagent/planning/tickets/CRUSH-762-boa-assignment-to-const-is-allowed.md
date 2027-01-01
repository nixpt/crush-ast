# CRUSH-762 — boa: assigning to a `const` is allowed

| Field | Value |
|-------|-------|
| **ID** | CRUSH-762 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | JS/TS parity spike |
| **Assignee** | unassigned |
| **Dependencies** | none |
| **Estimated effort** | S |
| **Filed by** | rocinante, 2026-12-24, while linking modules (CRUSH-686) |

## Problem

`const K = 3; K = 4; console.log(K);` prints `4`. Node throws `TypeError: Assignment to constant variable.` The same goes for `K++` and for a `const` assigned from a function. The program prints a value it should never have, without a word.

## Success criteria

- [ ] An assignment, `++`, `--` or loop target that names a `const` is refused with its name and line, or throws the same `TypeError` when it runs.
- [ ] A parameter or `let` that shadows the `const` still assigns.

## Technical approach

- `Lower::assigned` (`lower/stmt.rs`) already refuses an import, a function and a class. Record which bindings are `const` in `Scopes`, next to `classes`, and refuse them there.
- Refusing is stricter than JS, where the error happens only if the line runs. A program that relies on that is rare.

## Non-goals

- The swc lowering.
