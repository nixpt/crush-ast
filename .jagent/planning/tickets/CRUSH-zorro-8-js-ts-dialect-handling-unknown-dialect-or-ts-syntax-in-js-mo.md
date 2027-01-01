# CRUSH-zorro-8 — TS: strip types with the swc parser and feed the boa lowering; loud on bad extensions

| Field | Value |
|-------|-------|
| **ID** | CRUSH-zorro-8 |
| **Priority** | P0 |
| **Status** | Partially done (extension handling, loud syntax errors; TS-strip into the boa lowering remains) |
| **Phase** | JS/TS parity spike |
| **Assignee** | nixp |
| **Dependencies** | CRUSH-250 |
| **Estimated effort** | S |
| **Filed by** | vega — 2026-10-15 JS/TS parity spike (baseline measured on main `5f223a9`) |

## Problem

`js_to_cast(src, ext)` takes a **file extension**: `ts`/`tsx`/`mts` select swc's TypeScript syntax (backend/swc.rs:7-25), anything else ES. With ext `"ts"`, TypeScript works (types stripped). But `const n: number = 7; console.log(n);` with ext `"typescript"` or `"js"` **prints `null`**: neither a result nor a parse error. Also: `cts` isn't mapped to TS, and the walker registry's `SubprocessWalker` writes the source to `walker_N.tmp` (crush-frontend/src/language_walkers.rs:138-145), so `js_walker` sees ext `tmp` and parses **TypeScript as ES**.

## Success criteria

- [x] TypeScript syntax under an ES extension is a loud parse error with the location, never a `null` program.
- [x] An unknown extension is a loud error naming the accepted set (`js mjs cjs jsx ts tsx mts cts`).
- [x] `cts` parses as TypeScript.
- [x] The walker registry passes the real extension through (e.g. `walker_N.ts`), so a `.ts` file walked via `language_walkers` is parsed as TS.
- [x] A regression test for each case.

## Resolution (2026-10-30, `agent/nixp/CRUSH-zorro-8`)

`crates/crush-lang-js/src/lib.rs`:

- `JsLowering::for_ext` now accepts exactly `js mjs cjs jsx ts tsx mts cts`
  (`cts` is TypeScript) and **refuses an unknown extension** naming that set.
  Before, every unrecognised extension was treated as plain JS, so a `.ts` file
  reached as `.tmp` (or a typo like `typescript`) parsed TypeScript as ES.
- The `JsFrontend`/`JsAdapter` extension lists gained `.cts`/`jsx`.

`crates/crush-frontend/src/language_walkers.rs`: `SubprocessWalker::parse`
carries the filename to `walk`, which names its temp file `walker_N.<ext>` — a
`.ts` walked through the subprocess path keeps its dialect instead of getting a
`.tmp` name.

`crates/crush-lang-js/src/backend/swc.rs`: `cts` is parsed as TypeScript.

### Evidence

- `crates/crush-lang-js/src/lib.rs::tests::unknown_extension_is_refused_and_cts_is_typescript`
  (verified RED: reverting the unknown-extension arm fails it).
- `cargo test --workspace --lib --tests`: 2580 passed, 0 failed.

## Resolution, part 2 (2026-12-31): TypeScript in a `.js` file is a syntax error

`const n: number = 7; console.log(n);` in a `.js` file printed `null`. The note that swc's ES parser
strips the annotation was wrong: it reports an error, recovers with `const n` (no initialiser) and drops
the rest of the statement. `backend/swc.rs` never looked at `take_errors()`, so the recovered tree ran.

`backend/swc.rs` now refuses the first error, recovered or not, with swc's message, the line and the
column, and says to name the file `.ts` when the source parses as TypeScript. This covers every
recoverable error (`const a;`, `let a = 1 let b = 2`, `1__0`, `await` outside an async function), in
`.ts` files too.

A module is parsed first, and module code is strict, so some errors are only errors there. A file that
isn't `.mjs`/`.mts` and fails as a module is parsed as a CommonJS script, as node does: a top-level
`return`, `010` and `var public = 1` are accepted.

### Evidence

- `crates/crush-lang-js/tests/syntax_errors_test.rs` (all three tests fail without the fix).
- 83 one-line `.js` programs compared with `node --check`. Node accepts and we now refuse:
  `if (c) function f() {}` (swc has no Annex B support for it). Node refuses and we still accept, because
  swc's parser doesn't check it: redeclarations (`const a = 1; const a = 2`, `let a; var a`), and two
  `__proto__` keys in one object literal.

## Remaining

- **TS-strip.** TypeScript still goes through the swc lowering; the technical approach below (blank out
  the type spans, feed the boa lowering) is not done.

## Technical approach

- Under `ts` (an optional feature, never in the browser default build): parse with the swc parser crush already depends on, collect the spans of type-only syntax, replace them with whitespace (position-preserving, like node's strip-only mode), then hand the text to the boa lowering. One lowering for JS and TS.
- Constructs strip-only can't handle (enum, namespace, parameter properties) stay loud here; CRUSH-zorro-21 decides which to support.
- The `null`-program and `.tmp`-extension bugs below are fixed on whichever path is live when this lands.

## Files to modify

- `crates/crush-lang-js/src/{lib.rs,backend/}` (TS preprocessor)
- `crates/crush-lang-js/Cargo.toml` (`ts` feature)
- `crates/crush-frontend/src/language_walkers.rs`

## Non-goals

- New TS features (CRUSH-zorro-21).

## Dispatch

**The bar (from the spike, `.jagent/planning/research/2026-10-15-JS-TS-parity-spike.md`):** the crush VM prints byte-for-byte what `node` prints; the AOT Rust/C backends are exact **or fail at compile time**; nothing is ever silently wrong. Every case you fix lands as a corpus program under the harness (CRUSH-zorro-4) with a `.out` generated by real `node`.

**Parser decision (owner, 2026-10-15): option B.** JS gets one frontend in crush-ast, a new `boa_parser` 0.22 lowering with a scope/semantic pass (**CRUSH-250**, widened; it absorbs bozo's BOZO-M7-1 design). swc stays only to strip TypeScript types (CRUSH-zorro-8). `lower_swc.rs` is frozen for `.js` apart from making silent constructs loud (CRUSH-zorro-23).

- Work in a worktree under `crush-ast/.jagent/worktrees/<you>` (a sibling of the `buckets` symlink; deeper paths break the build).
- Reference implementation: `node` on PATH (v26; TypeScript runs with built-in type stripping). Never hand-write a `.out`.
- `crates/crush-lang-js/src/lower_swc.rs` is shared by most tickets. Until CRUSH-zorro-11 lands, keep edits local to the area you own and merge `origin/main` often; after it lands, add entries to the builtin/method table instead of new match arms.
- Gates before the PR: `cargo test -p crush-lang-js -p crush-lang-sdk -p crush-aot`, the walker set, and clippy. A new loud error must say what isn't supported, never "load from uninitialised slot".
