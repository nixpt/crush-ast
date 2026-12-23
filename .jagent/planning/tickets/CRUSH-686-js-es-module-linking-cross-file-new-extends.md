# CRUSH-686 — JS ES-module linking: `new`, `extends` and calls of an imported or namespace-member class

| Field | Value |
|-------|-------|
| **ID** | CRUSH-686 |
| **Priority** | P1 (rank 1 blocker in CRUSH-276) |
| **Status** | Backlog |
| **Phase** | JS/TS parity spike |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-110 (module loading), CRUSH-277 (done: classes on COSM) |
| **Estimated effort** | L |
| **Filed by** | panini — 2026-12-15, from the CRUSH-276 re-measure (GitHub issue #686) |

## Problem

The boa lowering knows only classes declared in the same file. Anything that crosses a file refuses:

- `new A()` where `A` came from `import { A } from "./a.js"` refuses with "`new A` where `A` is a binding here … not the class of that name".
- `new T.Group()` where `T` is `import * as T from "three"` refuses with "`new` of anything but a class name".
- `class B extends A` with an imported `A` walks, then fails to compile: `B: unknown parent kind \`A\` (cosm::unknown_parent)`.
- `export { x } from "./y.js"` and `export * from …` refuse (the swc side of this is CRUSH-383).

JS `import` lowers to a CAST `Import` of a *Crush* module (`stmt.rs`, `ImportStatement::CrushModule`), which the compiler looks up as a `.crush` file (CRUSH-110). A `.js` file imported by a `.js` file is never loaded, so the walker has no class to resolve against. CRUSH-277 records the same limit: cross-module class identity "is name-based until CRUSH-110 gives modules real bindings".

## Evidence

Measured at `main` `55f5fa9f` with the CRUSH-276 harness, boa lowering. Files whose first blocker is this:

- maya-engine `4b4adcb` (37 files): 9 (`engine/CameraRig.js:11`, `engine/Engine.js:41`, `engine/core/Assets.js:10`, `engine/core/Physics.js:53`, `engine/core/Effects.js:12`, `engine/core/GameObject.js:11`, `engine/core/Scene.js:12`, `games/demo.js:15`, `games/meadow.js:18`), plus the `export … from` pair `engine/core/exports.js` and `index.js`.
- three.js r180 `src/math` and `src/core` (46 files): 15 imported-class `new`, 2 more that walk and then fail with `unknown parent kind`, 2 `super.copy()` refusals ("no ancestor of `X` defines `copy`").
- The 2026-11-06 audit counted 11 maya files for "new of a host, imported or non-local class"; no ticket was filed for it.

Repro (two files, boa lowering, walking `b.js`):

```js
// a.js
export class A { constructor() { this.v = 1; } }
// b.js
import { A } from "./a.js";
export function f() { return new A().v; }
```

## Success criteria

- [ ] A relative `.js` import is resolved, walked and linked with the importing file, so `new A()` and `class B extends A` resolve to the imported Kind.
- [ ] Kind identity across files does not collide: two files may each declare a class of the same name (per-module Kinds, #523 / V4, or an equivalent qualified name).
- [ ] `export { x } from "./y.js"` and `export * from "./y.js"` re-export the binding on boa.
- [ ] A bare specifier (`three`, `three/addons/…`) is not silently ignored: either it maps to a declared host module, or it refuses by name. `new T.Group()` on a namespace import resolves to the host module's class or refuses with the module name.
- [ ] A maya-derived two-file case is added to the boa harness list; the CRUSH-276 counts are re-measured in the same PR.
- [ ] Nothing new is silent: an unresolvable import stays a loud `unsupported(…)`.

## Technical approach

- Decide where linking lives: in the walker (resolve, walk and merge CAST modules before lowering) or in the compiler's import system (`import-system.md`), where CRUSH-110 already works. The walker needs the other file's class table at lowering time, which argues for linking first, lowering second.
- Bare specifiers are a product decision, shared with CRUSH-687: a host module is a capability namespace, not a file.

## Non-goals

- Running three.js (see CRUSH-276 non-goals).
- The swc lowering.

## 2026-12-23 review notes (claude)

three.js r180, all 710 `src/*.js`, walked and compiled per file with the CRUSH-276 harness on boa at `53807f6` (nothing run): 141 compile. First blockers in the other 569: `new` of a class from another file 177, method call on a class value 121 (CRUSH-zorro-44), parent class from another file (`cosm::unknown_parent`) 56, `undefined` 31 (CRUSH-zorro-12), Map/Set 23, `Math.PI` 14, string/array methods 11. This ticket covers 233 of the 569 (177 + 56), the largest single lever for three.js and maya-engine. Unchanged by PR #739, because the 11 method files hit another blocker next.
