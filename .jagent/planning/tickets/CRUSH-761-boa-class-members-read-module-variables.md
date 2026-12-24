# CRUSH-761 — boa: class members cannot read module-level variables

| Field | Value |
|-------|-------|
| **ID** | CRUSH-761 |
| **Priority** | P2 |
| **Status** | Backlog |
| **Phase** | JS/TS parity spike |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-277 (done) |
| **Estimated effort** | M |
| **Filed by** | rocinante, 2026-12-24, while linking modules (CRUSH-686) |

## Problem

A class member is lifted to a crush function of its own, `Kind::method`, which sees no locals of `main`. Module-level `let`, `const` and `var` are locals of `main`. So a member that reads one, or calls a top-level function that captures one, walks and compiles and then fails when it runs.

```js
const n = 5;
class A { v() { return n; } }
console.log(new A().v()); // node: 5, crush: load from uninitialised slot 1
```

```js
const n = 5;
function g() { return n; }
class A { v() { return g(); } }
console.log(new A().v()); // node: 5, crush: unknown capability: g
```

It is loud, but late and with a message that names neither the variable nor the line. A scratch object or a constant at the top of a file, read by the class below it, is the normal shape in three.js.

## Success criteria

- [ ] A method, constructor, accessor, static member and field initialiser can read a module-level variable and call a function that captures one, and sees later changes to it.
- [ ] The same holds for a variable imported from another file.
- [ ] Anything still not covered is refused while walking, with the variable's name and line.
- [ ] Corpus cases with node's output, in `node_corpus` and `module_corpus`.

## Technical approach

- Smallest first step: refuse while walking, when a member uses a name bound in the module's scope.
- Then give the members the cells. Either pass them as hidden parameters, or keep module variables that a member uses somewhere a lifted function can reach. CRUSH-380 has the same question for Python.

## Non-goals

- The swc lowering.
