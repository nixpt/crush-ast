# CRUSH-276 — JS: what still blocks real ES modules (maya-engine as the corpus)

| Field | Value |
|-------|-------|
| **ID** | CRUSH-276 |
| **Priority** | P2 |
| **Status** | Backlog |
| **Phase** | JS/TS parity spike |
| **Assignee** | unassigned |
| **Dependencies** | CRUSH-340 (exports, both lowerings), CRUSH-zorro-18, CRUSH-zorro-20, CRUSH-zorro-44, COSM K3 (JS class slice) |
| **Estimated effort** | L (tracking ticket — the work is in the linked tickets) |
| **Filed by** | muse — 2026-10-20, maya-engine compile audit (after CRUSH-340, then numbered CRUSH-266) |

## Problem

With CRUSH-340 landed, exported declarations survive on both JS lowerings.
The next blockers for a real-world ES-module corpus are measurable. Corpus:
`maya-engine` (`worlds-workspace/maya-engine`), 37 ESM files in `src/`,
4,643 LOC, `three@0.180.0`. After CRUSH-340:

- **swc lowering** (current `.js` default): 3/37 walk; every refusal is loud.
- **boa lowering** (intended default, CRUSH-250 step 6): 1/37 walks
  (`engine/core/Collision.js`).

First blocker per file (swc): class `constructor` (19 files), chained
method calls `a.b.m()` (5), destructuring patterns (2 at top level, more
inside bodies), default parameter values (2), regex literals (1),
`new a.B()` (3), class `extends` (1). On boa the queue is the same plus
higher-order callbacks (`.reduce()`, zorro-20), `Object.*` (zorro-16) and
re-exports (`export … from …`).

## Success criteria

- [ ] Each blocker below either lands via its linked ticket or gets its own
      ticket with a maya-derived corpus case in the relevant parity corpus
      (`node_corpus` / `ts_corpus` / boa harness lists updated in the same PR).
- [ ] maya-engine walk counts (both lowerings) re-measured and recorded here
      whenever one of the linked items lands.
- [ ] No new silent drops: every unhandled construct stays a loud
      `unsupported(...)` refusal (CRUSH-238, CRUSH-zorro-23).

## Queue (in corpus-impact order)

1. **Classes** — `constructor`, `this`, `new`, `extends`: 19+ files.
   Waits for the COSM JS slice by design (`lower/mod.rs`: "Classes, `new`
   and `this` stay loud until COSM's JS slice"; `Construct::JsNew`,
   `Receiver::DynamicThis`, `Resolution::PrototypeChain` already exist in
   `crush-cosm`). Needs a K3 ticket: JS walker emits `CosmModule`, CAST
   `Program` carries it, `new` compiles to CONSTRUCT (zorro-43 ops exist).
2. **Method calls on non-name receivers** (`a.b.m()`, `f().m()`):
   zorro-44 (receiver resolution) on the frontend side; the swc lowering
   refuses at `lower_call_expr` because CAST `Call { function: String }`
   has no receiver operand.
3. **Destructuring declarations/parameters** (`const {a: b} = …`,
   `function f({x})`): refused in both lowerings; maya uses renaming and
   nested patterns (`{bounds_cells: [w, h]}`).
4. **Callbacks / closures as arguments** (`.reduce/.map/.filter`):
   zorro-20.
5. **Default parameters on the swc lowering**: zorro-18 did boa;
   zorro-26 covers swc/AOT divergence — or retire swc for `.js`
   (CRUSH-250 step 6) instead of fixing both.
6. **Regex literals**, **`Object.*`** (zorro-16), **re-exports**
   (`export { x } from …` — also CRUSH-110 module loading), **`new` on a
   member** (`new a.B()`).

## Non-goals

- Running three.js itself in a Crush VM (needs a three/DOM/WebGL host
  capability and CRUSH-110 module resolution — a product decision, not a
  walker gap). This ticket is about *compiling* the modules faithfully.
- Fixing the swc lowering where the boa lowering is the designated
  replacement, unless the step-6 flip slips.

## Audit 2026-11-06

Measured at `495d9995` against maya-engine `4b4adcb` (the last 37-file commit; 4,611 lines against this ticket's 4,643, difference unresolved). The tip `6eeddef` has 52 files.

| Stage | boa 37 | swc 37 |
|---|---|---|
| Walk fully | 3 | 3 (2 hollow) |
| Reach CASM/CVM1, walker door | 2 | 1 |
| Reach CVM1, `crush-run` | 2 | 0 |
| Run faithfully against node | 2 | 1, walker door only |

First blockers on boa (34 files): `new` of a host, imported or non-local class 11; undefined names 5; 8 singletons; the rest 2 each. On swc: class `constructor` 20, method receiver 5, `new` 3. Method default parameters are no longer anyone's first blocker. Follow-ups: CRUSH-381, CRUSH-382, CRUSH-383.

## Re-measure 2026-12-15 (panini)

Measured at crush-ast `main` `55f5fa9f` (v0.13.0), by running the harness below. maya-engine at `4b4adcb`, the last 37-file commit, 4,611 lines, the same corpus as the 2026-11-06 audit. three.js is r180 (`three@0.180.0` from a maya-engine worktree's `node_modules`, read only).

### Method

The original 2026-10-20 audit's method is not recorded in this ticket, so "walks" is defined here and the figures are comparable to it only as far as that definition matches the audit's wording.

- **Walks** = `JsFrontend::with_lowering(ext, Swc | Boa)` run through `crush_walker_core::frontend_pipeline` returns `Ok` on the single file: parse, analyze and lower to CAST with no refusal. One file at a time, so imports are not resolved.
- **Reaches CASM** = `crush_frontend::compile_cast_with_cosm` on that CAST returns `Ok`.
- **First blocker** = the first refusal the walker reports. The boa walker's error carries `line, column`; the swc walker's error has no span, so a swc line number is given only where the construct is findable by pattern (`constructor`, `extends`, `>>>`) and the rest show no line.
- Not measured: running the program (`crush-run`) and comparing it with node. "Walks" is not "runs faithfully".
- A file's *first* blocker hides every later one, so the counts below are head-of-line counts, not a census of constructs.
- The crush 0.13.0 release binaries are not usable for this: `crush run x.js` answers `unsupported file extension: js`. The harness is built from `main`.

Harness (`crates/crush-lang-js/examples/jsmix.rs`, built with `cargo build -p crush-lang-js --example jsmix`; not committed):

```rust
use crush_lang_js::{JsFrontend, JsLowering};
use std::panic::{catch_unwind, AssertUnwindSafe};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let low = args[0].as_str();
    for path in &args[1..] {
        let src = std::fs::read_to_string(path).unwrap();
        let ext = if path.ends_with(".ts") { "ts" } else { "js" };
        let l = if low == "boa" { JsLowering::Boa } else { JsLowering::Swc };
        let r = catch_unwind(AssertUnwindSafe(|| {
            let fe = JsFrontend::with_lowering(ext, l);
            let (_, prog) = crush_walker_core::frontend_pipeline(&fe, &src)?;
            let walk = true;
            let c = crush_frontend::compile_cast_with_cosm(prog).map(|_| ());
            Ok::<_, anyhow::Error>((walk, c))
        }));
        let (walk, comp, err) = match r {
            Ok(Ok((_, Ok(())))) => (true, true, String::new()),
            Ok(Ok((_, Err(e)))) => (true, false, format!("compile: {e:#}")),
            Ok(Err(e)) => (false, false, format!("walk: {e:#}")),
            Err(_) => (false, false, "PANIC".to_string()),
        };
        println!("{}", serde_json::json!({"file": path, "lowering": low, "walk": walk, "compile": comp, "err": err.replace('\n', " | ")}));
    }
}
```

### Before and after

| | 2026-10-20 (muse, after CRUSH-340) | 2026-11-06 audit (`495d9995`) | 2026-12-15 (`55f5fa9f`) |
|---|---:|---:|---:|
| swc: walks, of 37 | 3 | 3 (2 hollow) | 1 (hollow) |
| swc: reaches CASM | not recorded | 1 | 0 |
| boa: walks, of 37 | 1 | 3 | 3 |
| boa: reaches CASM | not recorded | 2 | 2 |

Reading it:

- CRUSH-277 to 292 merged between 2026-10-21 and 2026-10-29, so they were already in the 2026-11-06 measurement. The 1 to 3 jump on boa is those landings; 3 to 3 since is expected: every ticket the brief lists as landed has a merge date on or before 2026-10-29 (CRUSH-293 is partly done and its variadic-ABI follow-up is open), and no later change to this queue was found. The head-of-line blocker has moved, though: classes (`constructor`, `this`, `new` of a local class) no longer block any boa file.
- swc fell from 3 to 1. HYPOTHESIS, not checked: the two "hollow" swc walks of the audit are now refused loudly; the one left, `engine/core/Collision.js`, walks but fails to compile (`Undefined variable: dx`). swc is the lowering CRUSH-250 step 6 retires, so no ticket was filed for it.
- The same measurement on maya-engine's tip (`d16eb85`, 57 files): swc 1/57, boa 3/57. Same three files; the 20 new files do not change the picture.

### Per file, all 37 (swc and boa)

| # | file | swc | swc first blocker | boa | boa first blocker (file:line) |
|---|---|---|---|---|---|
| 1 | `app/boot.js` | no | a destructuring pattern (app/boot.js:—) | no | exporting a generator or async declaration, or a default-exported declaration |
| 2 | `engine/CameraRig.js` | no | a class `constructor` (engine/CameraRig.js:9) | no | `new OrbitControls` where `OrbitControls` is a binding here (a parameter, variable, function or import), not the class of that name (engine/CameraRig.js:11) |
| 3 | `engine/Engine.js` | no | a class `constructor` (engine/Engine.js:37) | no | `new FrameStore` where `FrameStore` is a binding here (a parameter, variable, function or import), not the class of that name (engine/Engine.js:41) |
| 4 | `engine/FixturePlayer.js` | no | a class `constructor` (engine/FixturePlayer.js:6) | walk only | compile (single file): import of `./Protocol.js` not resolved — not a walk blocker |
| 5 | `engine/Hud.js` | no | a class `constructor` (engine/Hud.js:5) | no | `document`, which is not defined (engine/Hud.js:5) |
| 6 | `engine/Input.js` | no | a class `constructor` (engine/Input.js:11) | no | the method `.addEventListener()` (a method call on this value waits for CRUSH-277/zorro-44) (engine/Input.js:21) |
| 7 | `engine/Layer.js` | no | a class `constructor` (engine/Layer.js:9) | no | `DEFAULT_LAYERS`, which is not defined (engine/Layer.js:9) |
| 8 | `engine/Protocol.js` | no | class inheritance (`extends`) (engine/Protocol.js:4) | no | `Number.isInteger()` (CRUSH-zorro-17 (Number)) (engine/Protocol.js:10) |
| 9 | `engine/Realism.js` | no | calling a method on anything but a plain name (`a.b.m()`, `"s".m()`, `f().m()`) (engine/Realism.js:—) | no | `new URLSearchParams`: only a class declared in this module constructs yet (engine/Realism.js:17) |
| 10 | `engine/Registry.js` | no | a class `constructor` (engine/Registry.js:5) | no | a destructuring loop variable (engine/Registry.js:15) |
| 11 | `engine/Transport.js` | no | a class `constructor` (engine/Transport.js:4) | no | `fetch`, which is not defined (engine/Transport.js:4) |
| 12 | `engine/core/ActionMap.js` | no | a class `constructor` (engine/core/ActionMap.js:6) | no | `.some()` (CRUSH-zorro-20 (callbacks)) (engine/core/ActionMap.js:20) |
| 13 | `engine/core/Assets.js` | no | a class `constructor` (engine/core/Assets.js:16) | no | `new GLTFLoader` where `GLTFLoader` is a binding here (a parameter, variable, function or import), not the class of that name (engine/core/Assets.js:10) |
| 14 | `engine/core/Collision.js` | walk only | compile: Undefined variable: dx | walk + CASM | — |
| 15 | `engine/core/Component.js` | no | a class `constructor` (engine/core/Component.js:12) | no | `.get()` (CRUSH-zorro-17 (Map/Set)) (engine/core/Component.js:18) |
| 16 | `engine/core/Effects.js` | no | a class `constructor` (engine/core/Effects.js:7) | no | `new` of anything but a class name (`new a.B()`, `new f()()`) (engine/core/Effects.js:12) |
| 17 | `engine/core/Events.js` | no | a class `constructor` (engine/core/Events.js:4) | no | calling a method on anything but a plain name (`a.b.m()`, `"s".m()`, `f().m()`) (engine/core/Events.js:7) |
| 18 | `engine/core/GameObject.js` | no | a class `constructor` (engine/core/GameObject.js:9) | no | `new` of anything but a class name (`new a.B()`, `new f()()`) (engine/core/GameObject.js:11) |
| 19 | `engine/core/Loop.js` | no | a class `constructor` (engine/core/Loop.js:6) | no | `performance.now()` (engine/core/Loop.js:18) |
| 20 | `engine/core/Physics.js` | no | a class `constructor` (engine/core/Physics.js:20) | no | `new SpatialHash` where `SpatialHash` is a binding here (a parameter, variable, function or import), not the class of that name (engine/core/Physics.js:53) |
| 21 | `engine/core/Scene.js` | no | a class `constructor` (engine/core/Scene.js:9) | no | `new` of anything but a class name (`new a.B()`, `new f()()`) (engine/core/Scene.js:12) |
| 22 | `engine/core/SceneManager.js` | no | a class `constructor` (engine/core/SceneManager.js:5) | no | `new Error`: only a class declared in this module constructs yet (engine/core/SceneManager.js:12) |
| 23 | `engine/core/Spatial.js` | no | a class `constructor` (engine/core/Spatial.js:5) | no | `.set()` (CRUSH-zorro-17 (Map/Set)) (engine/core/Spatial.js:22) |
| 24 | `engine/core/Time.js` | no | a class `constructor` (engine/core/Time.js:6) | walk + CASM | — |
| 25 | `engine/core/exports.js` | no | a module re-export (`export { … } from …`) (engine/core/exports.js:—) | no | a re-export (`export … from …`) |
| 26 | `engine/scatter.js` | no | bitwise operator `>>>` (JS 32-bit semantics, #425) (engine/scatter.js:4) | no | a bitwise operator (JS 32-bit semantics, #425) (engine/scatter.js:8) |
| 27 | `games/biomes.js` | no | calling a method on anything but a plain name (`a.b.m()`, `"s".m()`, `f().m()`) (games/biomes.js:—) | no | `BIOME_PALETTES`, which is not defined (games/biomes.js:39) |
| 28 | `games/bodies.js` | no | calling a method on anything but a plain name (`a.b.m()`, `"s".m()`, `f().m()`) (games/bodies.js:—) | no | `.catch()` (out of scope: async/Promise) (games/bodies.js:17) |
| 29 | `games/cafe.js` | no | a default parameter value (`x = …`) (games/cafe.js:—) | no | `STRUCTURE_BUILDERS`, which is not defined (games/cafe.js:13) |
| 30 | `games/city.js` | no | calling a method on anything but a plain name (`a.b.m()`, `"s".m()`, `f().m()`) (games/city.js:—) | no | `Object.assign()` (CRUSH-zorro-16 (Object.*)) (games/city.js:27) |
| 31 | `games/decor.js` | no | a destructuring pattern (games/decor.js:—) | no | array spread (`[...a]`) (games/decor.js:20) |
| 32 | `games/demo.js` | no | `new` on anything but a plain name (`new a.B()`) (games/demo.js:—) | no | `new` of anything but a class name (`new a.B()`, `new f()()`) (games/demo.js:15) |
| 33 | `games/effects.js` | no | `new` on anything but a plain name (`new a.B()`) (games/effects.js:—) | no | `Object.assign()` (CRUSH-zorro-16 (Object.*)) (games/effects.js:9) |
| 34 | `games/labels.js` | no | a regular expression literal (games/labels.js:—) | no | `.replace()` (CRUSH-zorro-14 (string methods)) (games/labels.js:4) |
| 35 | `games/meadow.js` | no | `new` on anything but a plain name (`new a.B()`) (games/meadow.js:—) | no | `new` of anything but a class name (`new a.B()`, `new f()()`) (games/meadow.js:18) |
| 36 | `games/race.js` | no | a default parameter value (`x = …`) (games/race.js:—) | no | `.toUpperCase()` (CRUSH-zorro-14 (string methods)) (games/race.js:18) |
| 37 | `index.js` | no | a module re-export (`export { … } from …`) (index.js:—) | no | a re-export (`export … from …`) |

`engine/FixturePlayer.js` walks on boa; its single-file compile fails only because `./Protocol.js` is not resolved, which is not a walker blocker.

### Boa first blockers, ranked by files blocked

| Rank | Files | First blocker | Ticket |
|---:|---:|---|---|
| 1 | 9 | `new X` / `new THREE.X()` of a class that is imported or a namespace member (`CameraRig`, `Assets`, `Physics`, `Engine`, `Effects`, `GameObject`, `Scene`, `demo`, `meadow`) | **CRUSH-686** (new) |
| 1 | 9 | builtin methods and statics still `Planned`: `Object.assign` 2 (CRUSH-zorro-16), `.get`/`.set` on a Map 2 and `Number.isInteger` 1 (CRUSH-zorro-17), `.replace`/`.toUpperCase` 2 (CRUSH-zorro-14), `.some` 1 (CRUSH-zorro-20), `.catch` 1 (async, out of scope) | existing tickets |
| 3 | 4 | host globals and host classes: `document` (Hud), `fetch` as a value (Transport), `performance.now()` (Loop), `new URLSearchParams` (Realism) | **CRUSH-687** (new) |
| 4 | 3 | an exported function or default parameter reads a module `const` (`Layer`, `biomes`, `cafe`) | CRUSH-381 (existing, Backlog) |
| 4 | 3 | export forms: `export … from` 2 (`exports.js`, `index.js`), `export async function` 1 (`boot.js`) | `export … from` joins CRUSH-686; async is out of scope |
| 4 | 3 | syntax: destructuring loop head 1 (`Registry`), `>>>` 1 (`scatter`), array spread 1 (`decor`) | CRUSH-688 (new), CRUSH-zorro-12 / CRUSH-378, CRUSH-293 non-goal / CRUSH-zorro-23 |
| 7 | 2 | method call on a receiver that is not a plain name: `this._handlers.get(name).push(fn)` (`Events`), `dom.addEventListener(…)` on a parameter (`Input`) | CRUSH-zorro-44 (existing, Backlog) |
| 8 | 1 | `new Error` (`SceneManager`) | CRUSH-zorro-19 (existing) |
| | 2 | walks and reaches CASM (`Collision`, `Time`) | |
| | 1 | walks (`FixturePlayer`) | |

The audit of 2026-11-06 counted 11 for "new of a host, imported or non-local class". That is rank 1 here plus the two host constructors (`Error`, `URLSearchParams`); the count has not moved because nothing has landed against it, and no ticket existed for it until CRUSH-686.

### swc first blockers, ranked

| Files | First blocker |
|---:|---|
| 20 | class `constructor` |
| 4 | method call on a non-name receiver |
| 3 | `new a.B()` |
| 2 | destructuring pattern; `export … from`; default parameter |
| 1 | class `extends`; `>>>`; regex literal; Collision (walks, then `Undefined variable: dx`) |

### three.js r180 sample

| file | swc | swc first blocker | boa | boa first blocker (file:line) |
|---|---|---|---|---|
| `three/src/math/Vector3.js` | no | a class `constructor` | no | `undefined` as a value (CRUSH-zorro-12 (`undefined` as a value)) (three/src/math/Vector3.js:82) |
| `three/src/math/Matrix4.js` | no | a class `constructor` | no | `undefined` as a value (CRUSH-zorro-12 (`undefined` as a value)) (three/src/math/Matrix4.js:91) |
| `three/src/math/Quaternion.js` | no | a class `constructor` | no | `Number`, which is not defined (three/src/math/Quaternion.js:101) |
| `three/src/math/Euler.js` | no | a class `constructor` | no | `new Matrix4` where `Matrix4` is a binding here (a parameter, variable, function or import), not the class of that name (three/src/math/Euler.js:5) |
| `three/src/math/Box3.js` | no | a class `constructor` | no | the method `.fromArray()` (a method call on this value waits for CRUSH-277/zorro-44) (three/src/math/Box3.js:783) |
| `three/src/core/Object3D.js` | no | class inheritance (`extends`) | no | `new Vector3` where `Vector3` is a binding here (a parameter, variable, function or import), not the class of that name (three/src/core/Object3D.js:12) |
| `three/src/core/EventDispatcher.js` | no | calling a method on anything but a plain name (`a.b.m()`, `"s".m()`, `f().m()`) | no | `undefined` as a value (CRUSH-zorro-12 (`undefined` as a value)) (three/src/core/EventDispatcher.js:33) |

All 7 files refuse on both lowerings. Over `src/math` and `src/core` as a whole (46 files): swc walks 0, boa walks 2 (`interpolants/DiscreteInterpolant.js`, `interpolants/LinearInterpolant.js`, which then fail to compile on their own with `unknown parent kind \`Interpolant\``, the cross-file `extends` case). Boa first blockers over the 46: imported-class `new` 15, `undefined` as a value 9 (CRUSH-zorro-12), non-name receiver 3, bitwise 2, `this` outside a class method 2 (`Timer.js:180`, `ColorManagement.js:47`), `new` of a host class 2, and singletons (`Object.defineProperty`, `Math.PI`, `Math.atan2`, `++` on a property, `performance.now()`).

### New tickets

- CRUSH-686: JS ES-module linking, `new`/`extends`/call of an imported or namespace-member class. Rank 1; 9 of 37 maya files plus the `export … from` pair, 15 of 46 three.js files.
- CRUSH-687: JS host globals (`document`, `fetch`, `performance`, `location`) lower to capability calls. Rank 3, 4 of 37 maya files; also the entry point for `docs/research/CRUSH-JS-NOONOO.md`.
- CRUSH-688: boa destructuring loop heads. 1 of 37; CRUSH-287 left it out of scope with no follow-up ticket.

Not filed, because a ticket already covers it: builtin methods (zorro-14/16/17/20), module consts (CRUSH-381), non-name receivers (zorro-44), `new Error` (zorro-19), `undefined` (zorro-12), bitwise (CRUSH-378).

## Re-measure 2026-12-24 (rocinante, with CRUSH-686)

Boa only. "Single file" is the harness above. "Linked" calls `crush_lang_js::lower::link_file` on each file, which loads and lowers everything it imports, so one refusal anywhere in the graph counts against every file above it. Not measured: running the programs.

| Corpus | single file: walks / reaches CASM | linked: walks / reaches CASM |
|---|---:|---:|
| maya-engine `d16eb85`, 57 files in `src/` | 3 / 2 | 2 / 2 |
| three.js r180, 710 files in `src/` | 206 / 141 | 148 / 146 |

- **maya-engine.** Linking alone unblocks no file yet. 32 of 57 now stop at the import of `three`, a bare specifier, which is refused by name until host modules are decided (CRUSH-687). `Collision.js` and `Time.js` compile either way. `FixturePlayer.js` walked alone and is now stopped by `Number.isInteger()` in the file it imports.
- **three.js.** Judging each file on its own code with its imports' declarations known (a scratch build, not a feature), "`new X` where `X` is a binding here, not the class of that name" falls from 142 files to 13. Most linked failures come from two files near the root of the graph: array spread in `nodes/core/constants.js` and bitwise operators in `math/MathUtils.js` (CRUSH-378).
- **Next in the queue for three.js**, by the same per-file view: a method call on a computed value, 139 files (CRUSH-zorro-44); missing arguments, about 65, and `undefined` as a value, 38 (CRUSH-zorro-12).
