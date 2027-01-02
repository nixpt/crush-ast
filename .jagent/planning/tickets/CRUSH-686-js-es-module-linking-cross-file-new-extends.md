# CRUSH-686 — JS ES-module linking: `new`, `extends` and calls of an imported or namespace-member class

| Field | Value |
|-------|-------|
| **ID** | CRUSH-686 |
| **Priority** | P1 (rank 1 blocker in CRUSH-276) |
| **Status** | Done (boa) |
| **Phase** | JS/TS parity spike |
| **Assignee** | rocinante |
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

- [x] A relative `.js` import is resolved, walked and linked with the importing file, so `new A()` and `class B extends A` resolve to the imported Kind.
- [x] Kind identity across files does not collide: two files may each declare a class of the same name (per-module Kinds, #523 / V4, or an equivalent qualified name).
- [x] `export { x } from "./y.js"` and `export * from "./y.js"` re-export the binding on boa.
- [x] A bare specifier (`three`, `three/addons/…`) is not silently ignored: either it maps to a declared host module, or it refuses by name. `new T.Group()` on a namespace import resolves to the host module's class or refuses with the module name.
- [x] A maya-derived two-file case is added to the boa harness list; the CRUSH-276 counts are re-measured in the same PR.
- [x] Nothing new is silent: an unresolvable import stays a loud `unsupported(…)`.

## Technical approach

- Decide where linking lives: in the walker (resolve, walk and merge CAST modules before lowering) or in the compiler's import system (`import-system.md`), where CRUSH-110 already works. The walker needs the other file's class table at lowering time, which argues for linking first, lowering second.
- Bare specifiers are a product decision, shared with CRUSH-687: a host module is a capability namespace, not a file.

## Non-goals

- Running three.js (see CRUSH-276 non-goals).
- The swc lowering.

## Resolution (2026-12-24, rocinante)

`crush_lang_js::lower::link_file(path)` reads a `.js` file and everything it imports and lowers them to one CAST program (`crates/crush-lang-js/src/lower/link.rs`). Linking happens in the walker, first, because the lowering needs the other file's classes and signatures.

- **Order.** Each file is loaded once (by canonical path) and its top-level code runs in JS evaluation order, in the one `main`.
- **Names.** Top-level names of every file but the entry get a fresh crush name, so two files may each declare a `Point`: they are two Kinds. The entry file keeps its names.
- **Bindings.** Default, named and namespace imports, `export { x } from`, `export *`, `export * as ns`, and `export default` of an expression, function or class. `export default A` after `class A` exports the class, so an importer can construct and extend it. An import sees later changes the exporting file makes, as in JS.
- **Refused, by name, with the file:** a bare specifier (`three`), a specifier with no extension or another extension, a missing file or export, an import cycle (shown), a namespace used as a value or shadowed, assigning to an import, and graphs nested deeper than 256.
- **Also loud now:** assigning to a top-level function or a class (`function f() {} f = g;`). It was ignored before, in one file too, because calls and `new` find both by name.
- **Paths.** Looked up from the importing file's real path, symlinks followed, as node does.
- **Opt-in.** The default frontend for `.js` is unchanged. `crush-walk-run --js-lowering boa main.js` links and runs a program.
- **Tests.** `tests/module_corpus/` (six multi-file programs, output from node, on the scheduler and the portable VM), `tests/module_link_test.rs`, and one CLI case. `scene/` is the maya-shaped case: a scene, game objects and components in separate files.

The counts are in CRUSH-276, "Re-measure 2026-12-24".

Not covered here: import cycles and namespace objects as values (no ticket until a program needs them; three.js has cycles), bare specifiers (a product decision, with CRUSH-687), and class members reading module-level variables (CRUSH-761).
