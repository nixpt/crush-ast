# BACKLOG-INDEX — the dispatch map (milestone → ticket → dispatch)

> Authored s412 (2026-08-02) per captain's directive: horses build well but don't
> architect, so the architecture happens here, once — a large pre-authored backlog
> where every dispatch-ready ticket has a spec in `tickets/`. The historical
> prompts from `workspace-meta/prompts/crush-backlog/` were imported into the
> matching ticket files as `## Dispatch` sections on 2026-08-24, so the tracked
> ticket is now the self-contained dispatch source. Foreman (or any captain
> session) picks the top unblocked ticket, launches from the ticket's Dispatch
> section, done.
>
> Broad statuses were last triaged at s412 against `HEAD 060d9c5`; the current
> summary corrections below incorporate the later CRUSH-66 resolution, CRUSH-80,
> CRUSH-115/116/117, and the CRUSH-119/120 FastVM/compiler fixes. `RULES.md` still applies at dispatch time:
> **verify the repro before fixing.**
> **2026-10-31 survey:** statuses below were reconciled with the ticket files (the ticket `Status` row is the
> source of truth since `70a34d7`; `TASKS.md` is a rendered, untracked view). See `SURVEY-2026-10-31.md`.
> Sources: `ROADMAP.md` (M5–M11 specs), `research/2026-07-14-crush-ast-opportunities.md`
> (ranked findings), CRUSH-71 audit (in flight, panini), dejavue timeline captures.

## Rust SDK completion lane (CRUSH-xps identity)

Detailed proposal: [xps-8–13 completion spec](designs/rust-parity-xps-8-13.md).
These existing IDs belong to this box's `CRUSH-xps` lane, separate from the
`CRUSH-zorro` and historical numeric ranges. No IDs are re-minted by this update.

| ID | Dispatch state | Specification |
|---|---|---|
| CRUSH-xps-8 | In progress; proven dynamic casts, lengths and bounded unsigned values | [Integer facts, casts and overflow](tickets/CRUSH-xps-8-rust-integer-widths.md) |
| CRUSH-xps-9 | In progress; shared Debug kernel and conservative descriptors | [Typed Debug and macro evaluation](tickets/CRUSH-xps-9-rust-debug-format.md) |
| CRUSH-xps-10 | In Progress — implementation merged in #213 (2026-10-15); review-exit criteria open | [Shared helpers and loop scopes](tickets/CRUSH-xps-10-walker-intrinsics-and-for-loop-semantics.md) |
| CRUSH-xps-11 | In Progress — implementation merged in #213 (2026-10-15); review-exit criteria open | [Scalar closure boundary](tickets/CRUSH-xps-11-rust-closures-exact-or-loud.md) |
| CRUSH-xps-12 | In Progress — implementation merged in #213 (2026-10-15); review-exit criteria open | [Complete bodies and safe value-block refusal](tickets/CRUSH-xps-12-rust-expression-block-lowering.md) |
| CRUSH-xps-13 | Done — combined PR #272 merged 2026-10-16 (shared kernels, typed dispatch, private C bridge) | [Named capability parity on AOT](tickets/CRUSH-xps-13-aot-rust-mapped-capabilities.md) |

Implementation base: 2026-10-15 main `ca5c662`; the SDK stack through #233
and design #237 are merged. The xps-10–12 review entries above retain their
ticket closure gates; implementation merged in #213 does not complete their
new review-exit matrices automatically.

## ID ledger

| Range | Allocation |
|-------|-----------|
| 1–26  | M1-era sweep + platform (done except: 1 near-closeable, 11 verify+close, 21 partially, 22→M8, 23→M4/58) |
| 17    | ⚠ was a COLLISION — parser-errors ticket owns the ID (Done s388); the jit-phase-2-4 file renumbered → **CRUSH-87** |
| 27–34 | M5 (27/28/29/31/32/33 DONE on HEAD; 30 Done by scope ruling 2026-10-16, residue CRUSH-30a; 34 in progress). 31/33/34 each had a superseded s394 spec stub — marked Superseded, kept per RULES |
| 35–58 | M6–M9 (36–38 filed; rest minted s412) |
| 39    | ⚠ ID BURNED — branch `agent/panini-crush/CRUSH-39` holds unrelated Math.* WIP stash; walker→AOT renumbered → **CRUSH-103** |
| 59–63 | M10 (minted s412) |
| 64    | reserved-free (ROADMAP's stale "M11 = 64+" claim) |
| 65–70 | s403–s411 bug tickets (65/67/68/69/70 done; 66 done 2026-08-01) |
| 71    | Design audit + client survey campaign (panini persona-session s412) — **Done 2026-08-02** (merge `787e34e`) |
| 72–78 | Correctness spine: research-doc ranked findings (minted s412) |
| 79–86 | CRUSH-71 opening-survey captures (minted s412) |
| 87    | JIT Phase 2–4 residue (renumbered ex-17; mostly Closed — item #7 + Cranelift GVN/LICM note at crush-jit/src/lib.rs:2452) |
| 88–97 | M9 STDLIB clean-restore shards (minted s412) |
| 98–102| M11 (minted s412; note crates/crush-lang-wasm already exists — 98 is half-done) |
| 103   | Walker→AOT pipeline (ex-39, renumbered) |
| 104   | Publish lane (version.workspace sweep + walker-core publish + `walker`→`crush-walker` rename) |
| 105   | JVM/Android guest bridge (the unfiled CRUSH-21 sub-shard; gates CRUSH-52) |
| 106   | Typed OpCode emission (audit finding #1 — 4–6 allocs/instruction via serde_json) |
| 107   | CAST meta → packed Span (audit finding #2 — contract-coordinated; reshapes CRUSH-74's mechanism) |
| 108   | ~~superseded (CRUSH-169)~~ Reconcile CRUSH-56's restoration source + dedupe against already-wired `crush-lang-sdk` stdcaps (found during `awesome-crush` exploration, s439) |
| 109   | Disambiguate top-level `stdlib/` (polyglot transpiled modules) from CRUSH-56/57's native HostCap restoration work — includes an already-observed string-function naming overlap |
| 110–114 | awesome-crush toolchain findings (buffy): import-is-a-noop (110), semantics-vs-compiler builtin drift (111 — **reinforced 2026-10-16**: walker vector measured, `compile_cast` refuses walker-emitted `make_range` while `Compiler::new().compile` accepts; `walker_intrinsics` covers only `__crush_*__`), dotted builtins → unregistered caps (112), stdlib feature-gated off default (113), `len()` backend divergence (114) |
| 115   | `io.read` — interactive stdin input capability | **Done 2026-08-21** — canonical implementation merged in #52 and released in v0.3.5; verified across CVM1, PortableVM, Rust AOT, C AOT, AOT-C, and the piped `crush-run` source pipeline. |
| 116   | `math.random`/`math.seed` — real numeric RNG | **Done 2026-08-24** — deterministic SplitMix64 stdlib caps, native source pipeline, and JS `Math.random()` lowering merged in v0.3.6. |
| 117   | `conv.chr`/`conv.ord` — character ↔ codepoint | **Done 2026-08-24** — implemented across VM, PortableVM, Rust AOT, C AOT, and AOT-C in v0.3.6. |
| 118   | Prove `io.read` end-to-end with a real interactive demo. Gates: 115 | **Done 2026-10-07** (per ticket). |
| 119   | FastVM array mutation return-value parity | **Done 2026-08-24** — merged via `agent/buffy/CRUSH-119-for-loop` in v0.3.6. |
| 120   | Optimizer self-referential assignment preservation | **Done 2026-08-24** — merged via `agent/buffy/CRUSH-119-for-loop` in v0.3.6. |
| 121–123 | Captured 2026-09-24/25: kitchen GC (121), stdlib convergence W10 (122), conformance per-file timeout (123) |
| 124–136 | GitHub issues #64–#77 (pranix, 2026-10-04): correctness (124–129, 131, 136), polyglot pipeline (130, 132, 133), type-checker design (134, 135). #78 → CRUSH-75 |
| 137 | Scheduler drops `main`'s return value (found during CRUSH-126) |
| 138–139 | Found during CRUSH-125: FastVM reverses call arguments (138), JIT wrong branch on `a && !b` (139) |
| 140–141 | Found during step 3 (CRUSH-130/133): FastVM `ExecLang` sends no variables (140), crushc vs crush-run pipeline differences (141) |
| 142 | JIT `len` / overflow divergences (found while fixing CRUSH-138/139) |
| 143 | Optimizer dropped `if`-branch assignments (found during CRUSH-136) |
| 144 | crush-aotc outside the differential harness; missed #76 string ordering (found during CRUSH-134) |
| 145 | SET_FIELD contract diverged: map literals broken off CVM1 (found during CRUSH-134) |
| 146 | JIT `arr_set` stack contract: `a[i] = v` corrupted the JIT stack (found during CRUSH-135) |
| 179–221 | 2026-10-09 test-drive sweep (claude): security/caps (179–186), frontend + optimizer (187–195; 187 = #37 + #92 pong, 189 = #92 game_of_life), walkers (196–204), bindings/grammar/lint/build (205–210), tooling + conformance (211–212), engine divergence (213–221) |
| 222–223 | 2026-10-09 AOT test drive (claude): unused `crush-aotc` crate (222), AOT C fixed capacities (223); new evidence appended to 214, 216, 217, 220 |
| 224–226 | s476 polyglot test (kai): `use @lang` imports dropped (224), cross-block session design (225), EXEC_LANG skips allowed_caps (226). |
| 227–230 | PR #126 review follow-ups (claude): AOT C memory reclamation (227), dead fallbacks/error helpers (228), three float-to-text copies (229), VM `MAT_MUL` panic (230). 224–226 are #127's. |
| 232–238 | 2026-10-09 use-case review (claude): agent capabilities — declare + preflight (232), pause-to-approve (233), AI-native fail closed (234), memory quota (235); polyglot — sandbox default (236), marshaling gaps (237), walker stubs + doc overclaims (238) |
| 239–242 | 2026-10-09 scripting test drive (claude): stdin EOF vs blank line (239), fs.stat/append (240), stderr + run-summary noise (241), process.exec result type (242) |
| 244–249 | 2026-10-09 CASM↔WASM test drive (claude): crush-web stdlib (244, done), crush-web grant preflight (245), WASM walker keeps only calls (246), .wasm read as UTF-8 (247), export-name mismatch (248), crush-walk-run exit status (249) |
| 266   | Rust ↔ Crush interop audit and Rust crate access (user-directed, gates native extensions on CRUSH-179). The JS exported-declarations ticket that also took 266 (PR #283) is now **CRUSH-340** |
| 271   | Scheduler VM takes an embedder-supplied polyglot executor (PR #269, the first to take the number). The unary ticket below also took 271 and is now **CRUSH-341** |
| 341   | (ex-271) Python/JS walker unary `+` and `~` refused by the compiler: `Unsupported op` on **both** entry points (buffy, 2026-10-16, from PR #263 review; distinct from CRUSH-111 — there the doors disagree, here both refuse; C walker's `__crush_pos__`/`__crush_bit_not__` route already works) |
| xps  | Box-scoped Rust ↔ Crush pipeline: xps-1 manual host-approved plugins; xps-2 phased design; xps-3 shared SDK walker registry; xps-5 exact-or-loud harness (merged #220); xps-13 AOT mapped-capability parity; xps-6 lexical bindings (merged #224); xps-6..12 Rust parity, semantic-analysis, closure, and expression-lowering fixes; xps-4 gated shared-registry CLI dispatch; #213 merged (xps-3 Done; xps-10..12 In Progress on their review-exit criteria) |
| 231 | s476 (kai): CI toolchain pin dead + 24 crates never run tests in CI |
| 340   | (ex-266) JS walker drops the bodies of exported declarations — Done, PR #283 (renumbered by the 2026-10-31 survey) |
| 720–752, 129a | 2026-12-23 review (claude): VM speed (720–728), runtime and concurrency (729–732), capabilities and packages (733–738), testing and tooling (739–746), Blood spike (747, Deferred), JS (748–749), repo notes and CLI (750–752), `print(main())` residue (129a). Allocated by `ticket-id`'s rule: highest ID on every branch, branch name and open PR title was 719 |
| 351+  | Free above the highest allocated ID as of 2026-10-31 (345–350 minted same day). Gaps below 341 are **not** guaranteed free: agents allocate in 29x–31x concurrently, so check branches and PR titles first (PR #291 proposes a `ticket-id` allocator). No per-cap stdlib rewrite tickets will be minted (CRUSH-57 superseded by CRUSH-169) |

## How to dispatch from this index

1. Pick the topmost ticket whose **Gate** column is clear (or whose gate is met).
2. Use the ticket file's `## Dispatch` section. The old
   `workspace-meta/prompts/crush-backlog/CRUSH-NN.txt` files are historical
   sources; their branch/runner/turn metadata has been ported into the tracked
   ticket files.
3. Launch per persona-session or foreman-dispatch-wave. Preferred identity for
   compiler-lane tickets: `panini`; VM-runtime lane: `nimbus`; fastvm: `buffy`;
   bindings/build: `sangam`. Lane boundaries are in each ticket `## Dispatch` section.
4. Every dispatch requires incremental commits (the panini s390 lesson) and
   carries halt-criteria + the nimbus-contract flag where relevant.

## Verify+close quick wins (cheap dispatches, run the repro → flip status)

| ID | What to verify | Note |
|----|----------------|------|
| ~~CRUSH-11~~ | AOT-C string garbling repro | **DONE** — ticket marked Done 2026-08-07; repro independently re-verified 2026-10-16 (differential_aot ok) |
| ~~CRUSH-1~~ | AI opcodes end-to-end | **DONE** — ticket Done (superseded by CRUSH-32, closed `07f64ee`; the 3 NOP AI statements are CRUSH-265) |
| ~~CRUSH-30~~ | exhaustive-match-sites lint | **DONE** (scope ruling 2026-10-16): opt-in wildcard lint E-EXH-001 satisfies intent; residue (narrowing/missing_arms/workspace tracking) minted as CRUSH-30a |
| CRUSH-35 | VISION.md walker table refresh | **Table refreshed 2026-10-16** with per-row *runtime* evidence — corrected after PR #263 review: 4/7 ✅, 1 partial (comprehensions: RHS/`return`/call-arg only), 2 🔴 (tuple unpacking, Uint8Array); ticket stays open, residual now includes tuple-unpacking lowering + the `compile_cast` vs `Compiler` entry-point divergence |

## In flight

| ID | Title | Who | Status |
|----|-------|-----|--------|
| CRUSH-71 | Design audit + client survey + top-win implementation | panini (persona-session s412) | **Done 2026-08-02** — merge `787e34e` |
| CRUSH-66 | `@lang[pypi:/npm:]` deps via buckets | **Done 2026-08-01**; BUCKETS-15 merged and sandbox path verified | no gate |

## Review-wave follow-ups (GitHub issues, 2026-11-12)

The review of PRs #411–#421 merged all eleven, plus #430 (#422), #432 (#423)
and #437 (#424; clippy `--all-targets -D warnings` is now a CI gate, and #438
pins its toolchain). What it found and left open is tracked as **GitHub
issues, not ticket files**:

| Issue | Area | Scope |
|-------|------|-------|
| #425 | Lowering | Bitwise ops in the compiler (an engine-parity decision first: floats, shift counts, the JIT's 48-bit ints, aotc), Python `a[i] += v`, Rust compound-assign double evaluation. In progress (altair). |
| #426 | AOT | `pop` / `chr` gaps from #417 |
| #427 | Errors | try/catch classification follow-ups from #418 (fs-sandbox refusals, unwinder coverage) |
| #428 | Parser | Follow-ups from #413 and #416 (keyword helper duplication, literal callees, render round-trip) |
| #429 | Compiler | Map member calls (#420/#421): receiver-cap key names, drift test, error timing |
| #431 | Repo | `.dejavue/timeline.jsonl` `merge=union` is ignored by GitHub, so each pair of PRs conflicts |
| #433 | FastVM | The host seam reports an allowlist refusal like a failed handler |
| #434 | crush-aotc | Unknown ops compile to a comment instead of being refused (silently wrong) |
| #435 | Compiler | A struct method named `pop`/`push` reroutes every `.pop()`/`.push()` to `call_member` |
| #436 | JIT | May run `str.ord` when the capability isn't granted (needs a repro) |

## Correctness spine (72–78) — dispatch these first

The 2026-07-14 meta-finding: crush-ast repeatedly builds both ends of a feature,
never connects the middle, and has no test that would notice. These tickets ARE
the spine; most later work is gated on 73/77 existing.

| ID | Title | Rank | Gate | Dispatch |
|----|-------|------|------|--------|
| CRUSH-72 | ✅ DONE (s417) — crush-jit silent TAG_NULL catch-all → Unsupported + FastVm fallback | #1 (spec re-verifies vs post-M2 state) | — | ticket `## Dispatch` |
| CRUSH-73 | ✅ DONE (MVP, s417; needs release build for CI) — Conformance corpus + one black-box runner across all four engines | #2 — meta-finding killer | — | ticket `## Dispatch` |
| CRUSH-74 | ✅ DONE (s418) — Source locations wired through AST → casm debug_info | #3 | pairs with CRUSH-79 | ticket `## Dispatch` |
| CRUSH-75 | Lambda syntax unreachable (lexer bare-`\|` shortcut) + lex-error on unknown operator chars | #4 | before CRUSH-82 | ticket `## Dispatch` |
| CRUSH-76 | Parser/lexer/cson fuzz targets | #5 | — | ticket `## Dispatch` |
| CRUSH-77 | Differential harness: all four engines, assert identical | #6 | extends existing crush-diff | ticket `## Dispatch` |
| CRUSH-78 | Memory-model decision (design-first) | #7 | gates CRUSH-62 | ticket `## Dispatch` |

## CRUSH-71 opening-survey captures (79–86)

| ID | Title | Kind | Repo | Dispatch |
|----|-------|------|------|--------|
| CRUSH-79 | ✅ DONE — casm source_map flat-vector: wrong location for multi-fn programs | correctness | crush-ast | ticket `## Dispatch` |
| CRUSH-80 | ✅ DONE — deleted dead `CachedProgram`/`to_cached` remnants and `ecasm.rs`; future real caching remains CRUSH-83 | hygiene | crush-ast | — |
| CRUSH-81 | ✅ DONE — landed via CRUSH-71 (`11f7a1c` + seed-fix `97bd7c4`; 3.4–3.9x on chain shapes) | design/perf | crush-ast | — |
| CRUSH-106 | Typed OpCode emission — kill serde_json on the emit path (audit #1) | design/perf | crush-ast | ticket `## Dispatch` |
| CRUSH-107 | CAST meta HashMap → packed Span + side table (audit #2; nimbus/visuals contract — coordinate; pairs with CRUSH-74) | design/perf | crush-ast | ticket `## Dispatch` |
| CRUSH-82 | Lexer: byte-span tokens + interner | design/perf | crush-ast | ticket `## Dispatch` |
| CRUSH-83 | Compile cache / incremental unit (content-hash casm cache) | design/perf | crush-ast | ticket `## Dispatch` |
| CRUSH-84 | notebook casm_to_assembly unknown-opcode → NOP silently | correctness | crush-workspace/crush-notebook | ticket `## Dispatch` |
| CRUSH-85 | exo-light fabric_executor fakes exit 0 when crush-run missing | correctness | openko-network/openko | ticket `## Dispatch` |
| CRUSH-86 | Dead crush-vm deps: squeeze + crush-visuals-debug-bridge | hygiene | crush-workspace | ticket `## Dispatch` |

## M2 — JIT completion

| ID | Title | Status | Gate | Dispatch |
|----|-------|--------|------|--------|
| CRUSH-87 | JIT Phase 2–4 residue (item #7 + unsolved Cranelift GVN/LICM, lib.rs:2452) — ex-17 | Closed (items 1–6, 8 closed; 7 minor) | CRUSH-72 | ticket `## Dispatch` |
| — | Phases 3–5 tracked in TASKS.md; Phase 6/7 = CRUSH-60/61 (M10) | | | |

## M5 — AI-native compiler layer (NEARLY COMPLETE)

| ID | Title | Status |
|----|-------|--------|
| CRUSH-27 annotation nodes · 28 crush-index v0 · 29 codebase.* caps · 31 dejavue join · 32 AI opcodes · 33 DOM opcodes | | ALL DONE on HEAD (verified s412) |
| CRUSH-30 | @exhaustive-match-sites lint | DONE 2026-10-16 — residue → CRUSH-30a |
| CRUSH-34 | spawn/await/yield wire-up | in progress — Commits 2 (5-tier wiring) + 3 (differential fixture) remain → ticket `## Dispatch` |

## M6 — Walker parity

| ID | Title | Status | Gate | Dispatch |
|----|-------|--------|------|--------|
| CRUSH-35 | Walker-lowering: residual = typed arrays (Uint8Array) + tuple unpacking + comprehension nested positions + VISION.md table refresh (4/7 ✅, 1 partial, 2 🔴 — runtime-verified) | open | — | ticket `## Dispatch` |
| CRUSH-36 | LanguageAdapter unification | partial — Sub-Commit 3 + CLI py/pyw fix remain | — | ticket `## Dispatch` |
| CRUSH-37 | Java walker | partial — skeleton landed, real parsing remains | CRUSH-36 | ticket `## Dispatch` |
| CRUSH-38 | Kotlin walker | open (no crate yet) | CRUSH-37 | ticket `## Dispatch` |
| CRUSH-103 | Walker→AOT for all 12 walkers (ex-39) | open | CRUSH-35 | ticket `## Dispatch` |

## M7 — Runtime hardening (40–48)

| ID | Title | Gate |
|----|-------|------|
| CRUSH-40 | Timeout for remaining blocking caps (CAP_CALL + EXEC_LANG already covered) | — |
| CRUSH-41 | Fuel budgets VM-side (JIT already has fuel; extend Quotas surface) | — |
| CRUSH-42 | Deterministic mode (also de-flakes CRUSH-77) | — |
| CRUSH-43 | Import firewall (spec placement first) | — |
| CRUSH-44 | Snapshot/replay | CRUSH-42 |
| CRUSH-45 | V8 fallback (off-by-default, build-weight analysis required) | — |
| CRUSH-46 | Node.js compat shim | — |
| CRUSH-47 | ~~Embedded RustPython lane~~ — **Declined** 2026-10-15 (owner: parser-only frontends) | — |
| CRUSH-48 | exo.* capability modules | — |

## M8 — Platform (49–53) — GATE CLEARED (CRUSH-26 verified done s412)

| ID | Title | Gate |
|----|-------|------|
| CRUSH-49 | CI multi-OS matrix (mind the warm-cache trap, CRUSH-CI-CACHE-1) | — |
| CRUSH-50 | CI multi-arch matrix | CRUSH-49 |
| CRUSH-51 | AOT target cfg audit (3 sites) | — |
| CRUSH-52 | Android host cap shard | CRUSH-105 (JVM bridge) |
| CRUSH-53 | Installer Pi-class default | — |

## M9 — Convergence + STDLIB (54–58; stdlib restore 56/57/88–97/108 superseded by CRUSH-169)

| ID | Title | Gate |
|----|-------|------|
| CRUSH-54 | Surfer migration waves 1+2 | M5–M7 surface stable |
| CRUSH-55 | ~~Exosphere divergence reconcile~~ — **Closed** 2026-10-12 (ast ⊇ exo; exosphere runtimes retired) | — |
| CRUSH-56 | ~~STDLIB clean-restore tracker~~ — **superseded** (CRUSH-122 + MIGRATION-INVENTORY §2.5) | — |
| CRUSH-57 | ~~STDLIB mock-rewrite tracker~~ — **superseded** (mock families are dead/out, §2.2) | — |
| CRUSH-58 | Nakshatra artifact canonicalization | — |
| CRUSH-88..97 | ~~Clean-restore shards 1–10~~ — **superseded**; real remainder is CRUSH-151..155 | — |

## M10 — Performance ceiling (59–63)

| ID | Title | Gate |
|----|-------|------|
| CRUSH-59 | JIT FastOps closure (current counts re-verified in spec; July's 31/86 has moved) | CRUSH-72, CRUSH-77 |
| CRUSH-60 | JIT Phase 6 optimization passes (GVN refs at lib.rs:2371+ are an UNSOLVED workaround note, not a pass) | CRUSH-59 |
| CRUSH-61 | AOT-from-JIT .so dump (⚠ "M2 Phase 7" commits 9c4d2d5/52c1e07 are a DIFFERENT Phase 7) | CRUSH-60 |
| CRUSH-62 | Conservative→precise GC cutover | CRUSH-78 decision |
| CRUSH-63 | ML GC policy brain PoC (aspirational) | CRUSH-62 |

## M11 — Universal native + WASM (98–102)

| ID | Title | Gate |
|----|-------|------|
| CRUSH-98 | crush-lang-wasm walker→AOT (crate already exists — half-done) | M8 wasm32 lane, CRUSH-103 |
| CRUSH-99 | Cross-language inlining PoC | CRUSH-98 |
| CRUSH-100 | Universal native compile CLI | CRUSH-99 |
| CRUSH-101 | Notebook self-hosting pipeline | CRUSH-98 |
| CRUSH-102 | Notebook cross-language state-sharing CI | CRUSH-101 |

## Captures from building `facet` (345–350) — 2026-10-31

Found while building `facet` (a CLI library in Crush, ../projects/facet).
All six reproduce on the v0.9.0 release binaries (checked 2026-10-31): 345–347 are
language/type-system bugs, 348–350 are crush-pkg bugs.

| ID | Dispatch state | Specification |
|---|---|---|
| CRUSH-345 | Backlog (S) | Map literals cannot span lines: `Expected property name but found newline` — arrays and call args are newline-tolerant, maps are not |
| CRUSH-346 | Backlog (S) | `x != null` is a type error when `x` came from a function that can `return null` (`optional<any>`); host-cap nullables compare fine |
| CRUSH-347 | Backlog (S) | Map subscript on an absent key errors (`expected present map key, got absent key`) while field access returns `null` — contract divergence across both access forms (and AOT) |
| CRUSH-348 | Backlog (S) | `crush-pkg run` ignores `[[dependencies]]` path deps (recompiles the entry alone → `Undefined function: facet_parse`); `build`/bare flow resolve them fine |
| CRUSH-349 | Backlog (S) | `crush-pkg` treats `sys.exit(0)` as `E-RUN` failure and drops output printed before the exit — breaks every CLI `--help`/usage-error path |
| CRUSH-350 | Backlog (S) | crush-pkg's unused-dependency lint flags every dependency used through its functions (it looks for the dependency's *name* in the entry file, which concatenated deps never contain) |

## JS/TS parity spike (2026-10-15 — CRUSH-zorro-4..23)

Design + measured baseline: `research/2026-10-15-JS-TS-parity-spike.md` (54 probes: 15 match, 33 loud,
6 silently wrong). Bar: VM exact vs `node`, AOT exact-or-loud, never silently wrong.

**Parser decided 2026-10-15: option B.** One JS frontend on `boa_parser` 0.22 (CRUSH-250, widened, shared
with bozo); swc only strips TS types.

| Wave | ID | Title | Gate |
|------|----|-------|------|
| 0 | CRUSH-zorro-4 | Harness: feature corpus vs node, TS twin, AOT `js_parity.rs`, both lowerings during migration | — |
| 1 | CRUSH-zorro-23 | Make silently mis-lowered constructs loud on the swc path (incl. blocks, labels, finally) | — |
| 1 | CRUSH-zorro-9, 22, 10 | `js.*` runtime: `+` ToString, `&&`/`||`/`==`, console.log inspect | — |
| 1 | CRUSH-zorro-26 | **AOT Rust/C read missing values as null where the VM errors** (found by the harness; backend-level, P0) | — |
| — | CRUSH-zorro-37 | **Crush `match` ignores struct names** (P0, silent; found in the object-model survey #206) | — |
| — | CRUSH-zorro-38 | **Python walker drops call keyword arguments** (P0, silent; `print(x, end="")`) | — |
| 2 | **CRUSH-250** | The JS frontend: boa 0.22 + scope/semantic pass + builtin table; flip `.js` when ≥ swc | z-4 |
| 2 | CRUSH-zorro-8 | TS: swc blanks types → boa lowering (`ts` feature) | CRUSH-250 |
| 3 | CRUSH-zorro-5, 6, 7, 16, 18 | blocks/scoping, labels, finally, objects, params — in the new lowering | CRUSH-250 |
| 3 | CRUSH-zorro-12..15, 17, 19 | operators, number model (owner decision), strings, arrays, builtins, errors (runtime part may start early) | CRUSH-250 |
| 4 | CRUSH-zorro-20, 21 | closures + callbacks; TypeScript constructs | CRUSH-251 step 3; z-8 |
| — | ~~CRUSH-zorro-11~~ | superseded by CRUSH-250 | — |

Status from the ticket files (2026-10-31 survey): **Done** — zorro-4, 5, 7, 9, 10, 22, 23, 37, 38. **In Progress** —
CRUSH-250, zorro-18. **Backlog** — zorro-6 (loud on boa, decision pending), 8 (open PR #337), 12–17, 19–21, 26 (#243: stays
open for the AOT backend class).

## COSM — the Crush Object Semantic Model, phase K1 (2026-10-15 — CRUSH-zorro-40..44)

Design: `docs/design/object-model.md` (#206). Objects are lowered to declarative Kinds, like code to CAST.
Tickets zorro-40..49 are reserved for COSM.

| ID | Title | Gate |
|----|-------|------|
| CRUSH-zorro-40 | K1.1 `crush-cosm` crate: schema, serde, validation (C3, conformance) | — |
| CRUSH-zorro-41 | K1.2 Crush `impl` / `trait` / `@kind(…)` → COSM | zorro-40 (lowering) |
| CRUSH-zorro-42 | K1.3 CASM + CVM1 carry the kind table; FastVM/JIT/AOT loud | zorro-40 |
| CRUSH-zorro-43 | K1.4 VM: Records, Kinds, member ops, CONSTRUCT, receivers; struct patterns test the Kind (closes zorro-37) | zorro-42 |
| CRUSH-zorro-44 | K1.5 `o.m(x)` resolves on the receiver | zorro-43, zorro-41 |

Status from the ticket files (2026-10-31 survey): zorro-40, 41, 42, 43 **Done** (PRs #211, #214, #219, #222);
zorro-44 Backlog (design PR #290 open).

## Publish lane

| ID | Title | Gate |
|----|-------|------|
| CRUSH-104 | version.workspace sweep + walker-core publish + `walker`→`crush-walker` rename — **Done**, PR #90 merged 2026-10-07; `crush-lang-sdk`, `crush-vm`, `crush-cast` are on crates.io at 0.8.0 (2026-10-30; others not checked) | — |

## CRUSH-71 audit fold-in (s412 — settled)

- Audit ranking (§3.1): #1 serde_json instructions → **CRUSH-106**; #2 empty
  meta HashMap → **CRUSH-107** (and CRUSH-74 should implement spans AS 107's
  packed Span, not by stamping meta); #3 SemanticAnalyzer multi-pass → landed
  (CRUSH-81 ✅ via CRUSH-71, 3.4–3.9x). Perf dispatch order: 106 → 107(+74/79)
  → 83 (compile cache) → 82 (lexer).
- CRUSH-83 vs CRUSH-80: settled — 80 deleted the dead stillborn cache path;
  83 remains the future real compile-cache/incremental-unit design.
- Client matrix confirmed 84–86 and added per-client canary/policy tickets in
  the client repos themselves (VISUALS-7/8/9, NB-025..029, SQUEEZE-7, LSP-1/2,
  VSC-1/2, GUIDE-1/2, WEB-1, polydex O-05).
- Blast-radius ranking (§2) for any casm/cast/value/frontend change: notebook
  casm mapping > visuals cast matches > value-enum split (razor vs bozo) >
  frontend facade — check the matrix before landing breaking changes.

## 2026-12-23 review (720–752, 129a)

Filed from one day of review work (perf pass, VM comparison with exosphere's nanovm, study of anomalyco/blood, zandbox review, memory-model study, backlog pass), measured or read at `main` `53807f6`. Existing tickets that already covered an item got a dated "2026-12-23 review notes" section instead of a new ticket: CRUSH-41, 106, 121, 250, 343, 378, 686, zorro-12, zorro-20, zorro-44. Work already in open PRs #735–#740 has no ticket here.

The numbers 720–752 are ticket IDs from `ticket-id`'s series, not GitHub numbers: GitHub issue or PR #723 (for example) is unrelated to CRUSH-723. In these tickets a `#N` is always a GitHub issue or PR and a `CRUSH-N` is always a ticket. PRs that implement tickets from this batch: #742 (CRUSH-733 stages 1–2), #743 (CRUSH-721), #744 (CRUSH-731).

| ID | Title | Effort | Gate |
|----|-------|--------|------|
| CRUSH-720 | Decode CVM1 once at load (scheduler, PortableVm) | L | PR #740 |
| CRUSH-721 | CAP_CALL: resolve each capability once per run | M | PR #740 |
| CRUSH-722 | Scheduler: run a thread's slice in an inner loop | M | PR #740 |
| CRUSH-723 | VM strings as shared values (`Rc<str>`) | L | — |
| CRUSH-724 | Peephole pass and superinstructions | M | — |
| CRUSH-725 | Pre-size frame slots | S | — |
| CRUSH-726 | crushc: drop the second program clone | S | PR #740 |
| CRUSH-727 | CLIs: skip freeing at exit | S | — |
| CRUSH-728 | Compiler analyses on CAST, not JSON | M | — |
| CRUSH-729 | Deadline on `scope {}` | M | — |
| CRUSH-730 | `export_var` is a compile error, not NOP | XS | — |
| CRUSH-731 | Cycle collector for the scheduler and PortableVm | M | — |
| CRUSH-732 | Compile-time refcount elision (Perceus-style) | L | 731 |
| CRUSH-733 | Capability limits per dependency in crush-pkg | L | stage 3: 4 decisions |
| CRUSH-734 | Required vs optional capabilities; site policy | M | — |
| CRUSH-735 | Init-only grants: drop a capability at run time | S–M | — |
| CRUSH-736 | Per-package virtual filesystem | L | 733 |
| CRUSH-737 | zandbox for `process.exec` children | M | CRUSH-696 |
| CRUSH-738 | `crush run --os-sandbox` | L | 737 |
| CRUSH-739 | `test` blocks and `crush-pkg test` | L | — |
| CRUSH-740 | Property tests with shrinking and replay | M | 739 |
| CRUSH-741 | Deterministic green-thread scheduling for tests | M | 739 |
| CRUSH-742 | Step budgets per test | S–M | 739, 41 |
| CRUSH-743 | Stable diagnostic codes, fixes in `--json` | M | — |
| CRUSH-744 | Compat shims carry an expiry date | S | — |
| CRUSH-745 | Docs drift tests; AGENTS.md size budget | S–M | — |
| CRUSH-746 | Optional `needs` annotations | M | — |
| CRUSH-747 | Spike: Blood as a Wasm guest (Deferred) | S | user said not yet |
| CRUSH-748 | JS `.length` counts UTF-16 units | S | — |
| CRUSH-749 | `js.method` on AOT Rust and C | M | PR #739 |
| CRUSH-750 | Refresh `.dejavue` state/handoff and `.jagent/TODO.md` | S | — |
| CRUSH-751 | crush-debug flag parity; idempotent TermGuard | S–M | PR #738 |
| CRUSH-752 | Decide crush-run's default quotas | XS | maintainer decision |
| CRUSH-129a | `print(main())` still recurses into `fn main` | S | — |
