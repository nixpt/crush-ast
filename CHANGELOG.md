# Changelog

All notable changes to this project are documented here.

Format loosely follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Versioning is [SemVer]. Every merged PR is a patch bump (+0.0.1) with a
mechanical entry appended below at merge time; a release is a minor (or
major) bump, tagged `vX.Y.0`. Hand-written entries are welcome for anything
the mechanical summary won't capture well (a behavioural note, a migration
hint): add them under [Unreleased] and the next bump keeps them.

## [Unreleased]

- test(sdk): the CVM1 opcodes, the CASM instructions that `casm_to_vm` lowers and
  their format versions are held against a committed snapshot, and a change needs
  a note in `api-drift/ledger.jsonl` (CRUSH-804)
- ci(publish): `publish.yml` takes the same `buckets_ref` input as `artifacts.yml`, so a tag can be published
  with the buckets it was made with; v0.17.0 can't load against buckets 0.2.0 (CRUSH-806).
- ci(artifacts): `buckets_ref` needs a branch, a tag or a full commit SHA, and a short SHA is refused in
  `Validate tag` with the reason; `actions/checkout` read the short `bb3694b` as a branch name (CRUSH-806).
- ci(artifacts): `artifacts.yml` takes a `buckets_ref` input to build a tag against the buckets commit its
  `Cargo.lock` was made with, and the root `Cargo.lock` is refreshed for buckets f15c778 (`ring`). v0.17.0's
  binaries failed to build with `--locked` after buckets moved (CRUSH-806).
- build: require `crush-buckets` 0.2.0 (crush-pkg, crush-vm). buckets' main is now 0.2.0 (b57649b), and the
  `^0.1.0` requirement no longer resolved against the sibling checkout that CI and `artifacts.yml` use.
- fix(lang-zsh): vendor the zsh parser (zshrs-parse 0.10.9, MIT) into `crush-lang-zsh`. Every zshrs-parse release on crates.io is yanked, so a fresh `cargo update` or a build without the lockfile failed to resolve, and `crush-lang-zsh` could not be published (#831)

## [0.17.7] - 2027-01-02

- build: take buckets from crates.io, drop the ../buckets checkout

## [0.17.6] - 2027-01-01

- ci(publish): pin buckets for a tag's publish, as artifacts.yml can (CRUSH-806)

## [0.17.5] - 2027-01-01

- ci(artifacts): refuse a short SHA in buckets_ref, say it needs the full one (CRUSH-806)

## [0.17.4] - 2027-01-01

- ci(artifacts): pin buckets for a re-run; refresh Cargo.lock for buckets f15c778 (CRUSH-806)

## [0.17.3] - 2027-01-01

- docs(planning): bring the 1.0 release criteria up to date on freeze day

## [0.17.2] - 2027-01-01

- fix(stdlib): variadic str.format, exact int math.*, JSON null for NaN/inf, Bool str.contains

## [0.17.1] - 2027-01-01

- fix(lang-zsh): vendor zshrs-parse 0.10.9, every crates.io release is yanked (CRUSH-805, #831)

## [0.17.0] - 2027-01-01

- ci(release): every merge to main is versioned again, in CI (CRUSH-806). `release.yml` runs the new
  `scripts/bump-version.py`: patch by default, minor (the `vX.Y.0` release cut) for a PR labelled
  `release:minor`. It also moves crush-vm-py, the renamed `crush-walker-core-no-tree-sitter` pin and
  the excluded crates' lockfiles, which the old merge-time tooling missed.
- feat(js): on the opt-in boa lowering, the `String` and `Array` methods without a callback
  (`indexOf`, `slice`, `splice`, `split`, `replace`, `join`, `sort()`, …) run with node's semantics
  through a new capability, `js.method` (VM only). Class instances passed to them keep their
  identity, a result longer than node's limit is refused before it is built, and an optional
  argument that is `null` or `undefined` is refused where JS treats the two differently.
- perf follow-up to #740 (CRUSH-803): the record behind 0.15.97's speed work, which compiles in
  time linear in the function count (it was quadratic: a 6,000-function file took several seconds
  and now takes about one, with about 20% less peak memory) and cuts the scheduler's per-step cost
  by 18 to 26% per program. A test pins that a non-finite float literal in a closure-capturing
  function is refused at compile time; `add_values` gets its doc comment back from
  `concat_values`. No behaviour change.
- fix(aot,jit): `len` of a number, bool or null is an error, as on the VMs. AOT programs got `0` and the JIT got
  `null`. The JIT also refuses `len` of a struct (#855).
- fix(crush-vm): `VEC_ADD`, `VEC_DOT` and `MAT_MUL` raise an error for an element that isn't a number, for
  lengths that differ and for matrices whose shapes don't fit. They used to read such an element as `0.0` and cut
  the longer operand short (CRUSH-zorro-53). Only hand-written CVM1 assembly reaches these ops today.
- fix(go): `for i := range xs` is refused. It gave the elements, where Go gives the indices; write
  `for i := 0; i < len(xs); i++`.
- fix(js): `catch {}` without a parameter no longer overwrites a variable of the program named `err`.
- fix(js): `if`, `while`, `do … while`, `for`, `?:` and `!` use JS truthiness. `[] ? 1 : 2` gave 2 and
  `if ({})` took the `else`, because conditions used Crush's rule, where empty arrays and maps are falsy.
  Such a condition calls the built-in `js.truthy` unless it is always a boolean (`a < b`, `!x`).
- feat(js): on the opt-in boa lowering, the `String` and `Array` methods without a callback
  (`indexOf`, `slice`, `splice`, `split`, `replace`, `join`, `sort()`, …) run with node's semantics
  through a new capability, `js.method` (VM only). Class instances passed to them keep their
  identity, a result longer than node's limit is refused before it is built, and an optional
  argument that is `null` or `undefined` is refused where JS treats the two differently.
- feat(js): on the opt-in boa lowering, the array methods that take a callback (`map`, `flatMap`,
  `filter`, `forEach`, `find`, `findIndex`, `some`, `every`, `reduce`, `reduceRight`, `sort(cmp)`)
  run as node runs them (VM only). `sort(cmp)` is stable. A new capability, `js.arity`, gives how
  many parameters a function value declares.
- fix(vm): `a[i] = p` and `a.push(p)` store a struct or class instance itself. They stored a copy as
  a plain map, which lost its methods and later changes.
- fix(js): an assignment used as a value gives the assigned value, as in JS. `a = b = 4` left `a` null,
  and `x => (y = x)`, `return z = 1` and `while ((x = next()) != null)` saw null, or the whole object for
  `x = o.n = 7`. Compound assignments (`y += 5`) too, in both JS lowerings.
- fix(aot): `arr_set(xs, i, v)` used as a value gives back `xs` on the AOT backends, as on the VM. They
  left nothing, and the expression around the call lost one of its values.
- feat(js): `crush-walk-run --js-lowering boa main.js` loads the relative `.js`/`.mjs` files the program
  imports and runs them as one program (CRUSH-686): default, named and namespace imports, re-exports,
  live bindings, and `new`/`extends` of an imported class. Bare specifiers (`three`), import cycles and
  assigning to an import, a loop head such as `for (n of …)` included, are refused by name. On the boa
  lowering, assigning to a top-level function or class is refused too; it used to be ignored. The
  default JS frontend is unchanged.
- fix(js): a syntax error in a JS/TS file is refused with its line and column. The parser recovers from many
  errors, and what it recovered ran: `const n: number = 7; console.log(n)` in a `.js` file printed `null`.
  A `.js` file that isn't a valid module may still be a CommonJS script (top-level `return`, `010`), as in
  node; that includes scripts refused before, such as `var public = 1`.
- fix(polyglot): a `@python` / `@javascript` / `@bash` block inside `try` / `catch`, a lambda, a
  `match` arm, `scope` or a method takes its Crush variables in and gives its outputs back, as in a
  function body; it used to fail with "Undefined variable" or lose the change (CRUSH-193). With
  inline lowering such a block is now lowered instead of refused.
- fix(polyglot): a `@python` block that reads a Crush variable before it assigns it (`n = n * 2`,
  `n += 1`, `if n > 1: n = 0`) gets its value instead of a `NameError` (CRUSH-193). If the new value
  is not among the block's outputs, a warning says that the Crush variable keeps the old one.
- fix(frontend): a `let` belongs to its block or closure (#634). An inner `let x` used to overwrite an
  outer `x`, and a `let helper` in one block hid the function `helper` for the rest of the function
  (`int is not callable`, or `Undefined function` for an imported one). **If a loop used `let` to update
  an outer variable** (`while i < n { let i = i + 1 }`), drop the `let`: it now makes a new variable each
  time round, and the loop never ends. A `@python`, `@javascript` or `@bash` block that reads a variable
  whose block has ended is a compile error: declare the variable before that block and assign it inside.
- feat(parser): call arguments, parameter lists, grouped expressions and indexes span lines, with
  trailing commas and comments (#627). List and map literals already did.
- fix(frontend): `collections.has_key` / `collections.get` and the like point at `has_key(map, key)` and
  `map_get(map, key, default)`, and `"a" in m` says to call `has_key` (#626).
- fix(frontend): closures can capture `catch` and `match` variables and `@lang` outputs; `let x = x + 1`
  works when a closure captures the new `x` (CRUSH-772); `for f in 0..n` and `let f = f(1)` work when `f`
  is also a function's name.
- fix(crush-debug): `print x` also shows an inner block's `x`.
- fix(frontend): two `struct` declarations of one name in one file are a compile error naming both
  places; the later one used to replace the earlier in silence (CRUSH-191). A REPL session can still
  declare a struct again on a later line.
- fix(frontend): a bare call `len(…)`, `print(…)`, `range(…)`, `make_range(…)`, `arr_get(…)` or
  `arr_set(…)` in a Crush file that defines a function of that name is a compile error: the call ran
  the builtin and the function was ignored in silence (CRUSH-191). Rename the function. Such a
  function still works as `m.len(x)` from another file, inside its own module, as a value and in
  `spawn`; a variable of the name is still called. An imported module's `len(xs)` is no longer
  checked against the entry file's `fn len`.
- fix(frontend): an annotation block (`@module`, `@invariant`, `@decision`, `@wip`, `@temporary`,
  `@errors { … }`) with its closing `}` missing is a compile error naming where the block opened; it
  used to swallow the statements after it in silence (CRUSH-191). Inside a block, a word that is
  neither a known key nor followed by `:`, a key with no value, and a list with no `]` are errors
  too. Keys on one line may be separated by commas in every block, as in `@module`.

- fix(frontend): block-scoped let, calls across lines, map-probe hint (#634, #627, #626; CRUSH-771)

## [0.16.27] - 2027-01-01

- ci(release): bump and tag every merge to main in CI (CRUSH-806)
- fix(release): the bump's lock check works on a fresh runner (CRUSH-806)
- fix(release): don't let lock drift from ../buckets block the bump (CRUSH-806)

## [0.16.8] - 2026-12-31

- fix(lang-c): C conditions lower to bools so crush-run accepts them (#712)

## [0.16.7] - 2026-12-31

- feat(crush-pkg): report capability use per dependency

## [0.16.6] - 2026-12-31

### Security

- The AOT backends (`crush-aot`, Rust and C, and `crush-aotc`) refuse a program
  that calls a capability its manifest does not declare, naming the capability,
  function and instruction, as CVM1 does (#473). The compiler now declares every
  capability the code it emits calls, builtins such as `arr_set` and
  `make_range` included. Hand-written CASM must list them in
  `manifest.permissions`.
- fix(aot): refuse capabilities the manifest does not declare (#473)

## [0.16.5] - 2026-12-31

- feat(crush-vm): a host capability can declare what a call costs (`HostCap::cost`, CRUSH-800): a
  fixed number of steps, charged before the call runs, plus a rate per KiB of result. The scheduler
  and `PortableVm` charge it against `Quotas::max_steps` and include it in `VmResult::steps`. The
  default is free, so nothing changes for capabilities that declare nothing. A `HostCap` that wraps
  another handler should forward `cost`, as it does `effects`.
- feat(crush-vm): a host capability declares what a call costs (CRUSH-800)

## [0.16.4] - 2026-12-31

- feat(crush-vm): reference cycles are freed (#744). Values are still reference counted; a cycle
  collector (`crush_vm::cycles`, trial deletion) now frees containers that only reach each other,
  such as `a.push(a)`, `m.me = m`, a closure that calls itself through its own captured variable, or
  records and JS objects with parent links. It runs between instructions on the scheduler VM and
  PortableVm, and once when the outermost run on a thread ends. New: `Value::new_func`, `new_cell`,
  `new_record`, `map_from` and `list_from` (build containers through `Value::new_*` so the collector
  sees them), `vm::drop_values`, `cycles::stats()`/`set_enabled`/`set_stress`. `CRUSH_CYCLE_GC=0`
  turns the collector off; `CRUSH_CYCLE_STRESS=1` collects at every instruction (for tests).
  `crush-run --stats` adds `cycles_freed=N` to its `[steps=…]` line when anything was freed.
- feat(crush-vm): free reference cycles with a trial-deletion cycle collector

## [0.16.3] - 2026-12-31

- perf(crush-vm): resolve each capability call's verdict, spec and handler once per run

## [0.16.2] - 2026-12-31

- fix(lock): restore glow 0.16.0 in Cargo.lock

## [0.16.1] - 2026-12-31

- ci(errand): bump setup-crush pin to 0.16.0

## [0.16.0] - 2026-12-31

### Breaking (embedders)

- CAST is 0.2.0; a reader refuses a CAST file with a newer minor (0.x carries no compatibility promise).
- feat(cast)!: refuse a CAST file with a newer minor; CAST_VERSION 0.2.0

## [0.15.99] - 2026-12-31

- crush-vm: `PolyglotRequest::grants` carries the capabilities the program holds for the run, and `polyglot_access` derives from them what a confined `@lang` block may touch (#696). No built-in executor uses it yet.
- crush-vm `sandboxed-polyglot` blocks and crush-pkg script capsules whose toolchain buckets resolves are refused when `bwrap` is not on `PATH`, also in builds against crates.io `crush-buckets` 0.1.0, which would run them unsandboxed.
- CRUSH-696: grants on PolyglotRequest and the grant-to-access derivation

## [0.15.98] - 2026-12-31

- fix(js): `.length` of a string counts UTF-16 code units, as in JavaScript (CRUSH-748):
  `'😀'.length` is 2, not 1. Crush's own `len` still counts characters. JS programs that read
  `.length` now need the `js.*` runtime, which FastVM and the JIT don't have.
- fix(js): .length of a string counts UTF-16 code units (CRUSH-748)

## [0.15.97] - 2026-12-31

- perf: compile in linear time and cut per-step VM overhead

## [0.15.96] - 2026-12-31

- fix(cli): crush-debug honours --cap; --term restores the terminal everywhere (#731)

## [0.15.95] - 2026-12-31

- fix(cli): every tool prints the crate version; doc counts (#732)

## [0.15.94] - 2026-12-31

- vm-bench: a stopped worker takes its compilers with it

## [0.15.93] - 2026-12-30

- fix(python): wheels carry the workspace version (CRUSH-482, #394, #395)

## [0.15.92] - 2026-12-30

- fix(crush-web): pin wasm-bindgen exactly and check excluded lockfiles in CI (CRUSH-780)

## [0.15.91] - 2026-12-30

- fix(frontend): name an unknown character in the lexer error; pin that none lexes as an identifier (CRUSH-343)

## [0.15.90] - 2026-12-30

- test(corpus): fix the six stale conformance annotations (CRUSH-790, #667)

## [0.15.89] - 2026-12-30

- **Breaking:** a string literal with an escape the lexer doesn't know (`"\d"`, `"\$"`, `"\0"`,
  `"\b"`, `"\f"`, a backslash before a line break, …) is now a compile error that names the escape and
  its line and column (#648). It used to drop the backslash and keep the rest, so `"a\qb"` silently
  became `"aqb"`. Write `\\` for a literal backslash. `\xHH` is new (ASCII `\x01`–`\x7F`); the
  supported escapes are `\n \t \r \\ \" \' \xHH \uXXXX \u{X…} \UXXXXXXXX`.
- fix(frontend): refuse unknown string escapes; add \xHH (#648)

## [0.15.88] - 2026-12-30

- fix(crush-run): a quota error names the flag that raises it (#723)

## [0.15.87] - 2026-12-30

### Changed

- Behaviour change (#808): a failure of the network itself under `net.*` /
  `tcp.*` (connection refused or reset, broken pipe, DNS resolution, TLS
  handshake, a response cut short) can now be caught by `try`, like a timeout.
  Uncaught, it still ends the run with the same `<call>: <cause>` message. A
  missing grant, a sandbox denial, a bad argument and an HTTP error status from
  the verbs that fail on one stay fatal.
- API: new variants `HostCapError::Network`, `VmError::CapNetwork` and
  `FastError::CapNetwork`. Exhaustive matches on these enums need a new arm
  (minor release).
- fix(net): a network failure under net.* / tcp.* is catchable (#808)

## [0.15.86] - 2026-12-30

- tools: add `vm-bench` (not published), a capsule-level speed benchmark across the interpreter, portable, FastVM, JIT and AOT engines. It compares stdout byte for byte across them (exit 1 on a mismatch) and has a baseline-vs-branch mode. See `tools/vm-bench/README.md`.
- tools: `vm-bench` timeouts and Ctrl-C now kill the worker's whole process group, so an AOT build leaves no compiler running; the README covers `jit-fallback` rows and how long `compare` takes to build.

- tools: add vm-bench, a capsule speed benchmark across the engines

## [0.15.85] - 2026-12-30

- crush-gui: `crush-gui run app.crush` resolves `import` like `crush-run` (the program's directory, then `CRUSH_PATH`); before, any program with an import was refused.
- fix(crush-gui): resolve imports in crush-gui run

## [0.15.84] - 2026-12-30

- fix(frontend): two modules with the same import path no longer stop a compile with
  `duplicate function "util"` (CRUSH-801). It hit a program using two packages that each have a
  `util.crush`. **Compiled output changes** for such programs only: the second file's functions are
  named `util::2::f` in CASM and CVM1 (`util#2::f` in CASM before, cut to `util` in CVM1).
- fix(frontend): two modules under one import path no longer collide (CRUSH-801)

## [0.15.83] - 2026-12-30

- fix(pkg): `crush-pkg check` counts every function of the package's own in the compiled program,
  not only what one entry function reaches, so a library's `pub fn`s and code `main` never calls can no longer
  use an undeclared capability and pass (#618, #617). A dependency's functions count when the
  package reaches them. New: `crush_vm::capabilities_used_from_roots`.
- fix(pkg): check counts every function of the package's own source (#618, #617)

## [0.15.82] - 2026-12-30

- fix(jit): a capability call with no capability at its index returns `FastError::InvalidCapability`, the same error FastVM returns, not `ExecutionError` with the same text (#472, #436). Hosts that matched the JIT's `ExecutionError` for this case need to match `InvalidCapability`.
- fix(jit): refuse a missing capability with FastVM's InvalidCapability (#472)

## [0.15.81] - 2026-12-30

- AOT: `a.arr_set(i, v)` and `a.arr_get(i)` on a receiver known only at run time raise the VM's
  array-index errors on AOT Rust and AOT C (#447). AOT C used to truncate the index to `int` there,
  so `a.arr_set(4294967296, 7)` overwrote `a[0]`. The other array-write paths already raised.
- fix(aot): array index errors on every AOT write path (#447)

## [0.15.80] - 2026-12-30

- fix(vm): an extra argument to the array built-ins `push`, `append`, `arr_get` or `arr_set` is an
  arity error (#702). The scheduler and PortableVm silently dropped it, so `xs.push(2, 3)` gave
  `[1, 2]`. FastVM and the JIT report the same arity error instead of treating the call as an
  unknown host capability. Push one value per call.
- fix(vm): an array built-in refuses a wrong argument count (#702)

## [0.15.79] - 2026-12-30

- fix(sdk): maps returned by host caps print in the same key order on every run (#770): the
  `ai_native.*`, `concurrency_native.*` and `dom_native.*` stubs (`ok`, `kind`, `echo`, as the
  AOT stubs already do), `net.http_request` results and their `headers` (as the server sent them),
  `db.query` rows (column order) and `text_as_value` (order of the text). They were built through a
  `HashMap`, whose order changes from run to run.
- fix(sdk): host cap result maps keep a fixed key order

## [0.15.78] - 2026-12-30

- docs(cast): the `Scope` docs no longer state the first, lexical limits (#769). A `scope { ... }`
  joins tasks spawned by helpers and lambdas, and a `try` around it catches a child's error. The
  text now also says what is still not covered: spawns made inside a child task, sibling
  cancellation, and child errors when `throw`/`return`/`break`/`continue` leaves the scope.
- docs(cast): Scope is dynamic; drop the lexical v1 limits

## [0.15.77] - 2026-12-30

- chore(milestones): statuses back in the summary; crush-lang-python/js on crates.io

## [0.15.76] - 2026-12-30

- test(sdk): pin struct method names against array member calls (#435)

## [0.15.75] - 2026-12-30

- fix(frontend,js): compare a map with null; JS ?. works on a map and on null (#714)

## [0.15.74] - 2026-12-30

- fix: optimizer mutated vars (#726), crypto.sha256 bytes (#727), @python dedent (#728), crush-diff feature gate (#730)

## [0.15.73] - 2026-12-30

- fix(compiler): unwind try and scope guards in LIFO order on break/continue/return (#725)

## [0.15.72] - 2026-12-30

- fix(vm,jit,aot): compare int == float exactly

## [0.15.71] - 2026-12-30

- test(sdk): update conformance_collections map len expectations for #854

## [0.15.70] - 2026-12-30

- test(sdk): pin parameter passing for arrays, maps and ints (#683)

## [0.15.69] - 2026-12-30

- ci: advisory aarch64 check and core tests on ubuntu-24.04-arm

## [0.15.68] - 2026-12-30

- docs: release checklist (docs/RELEASE.md)

## [0.15.67] - 2026-12-30

- test(crush-lang-sdk): conformance_numeric_edges, numeric edges on three engines

## [0.15.66] - 2026-12-30

- test(sdk): conformance cases for string ops on non-ASCII text

## [0.15.65] - 2026-12-30

- test(math): conformance cases for the math.* stdlib edges

## [0.15.64] - 2026-12-30

- fix(c): a compound assignment never runs its target twice

## [0.15.63] - 2026-12-30

- fix(go): grouped parameters and named results

## [0.15.62] - 2026-12-30

- fix(c): a double stored in an int is converted or refused, never kept

## [0.15.61] - 2026-12-30

- test(sdk): conformance cases for arrays and maps

## [0.15.60] - 2026-12-30

- test(frontend): a match binding with a struct's name is the matched value

## [0.15.59] - 2026-12-30

- docs: build and run crush-run on Android (Termux)

## [0.15.58] - 2026-12-30

- an empty instance of an unsealed kind is truthy on FastVM and the JIT, as on the other engines (#842)
- fix(vm,jit): an empty instance of an unsealed kind is truthy on FastVM and the JIT

## [0.15.57] - 2026-12-30

- fix(vm,jit): an object literal is a map on FastVM and the JIT (#710). Behaviour changes on
  those two engines: an empty literal `{}` is now falsy, and `typeof` a literal is `"map"`.
- fix(jit): a failed `m[k]` or `a[i] = v` stops the run with an error at the fault (#710).
  The JIT used to run on.
- fix(vm,jit): `len` of a map, and `collections.len` of one, is its entry count on every engine
- fix(vm,jit): len of a map is its entry count

## [0.15.56] - 2026-12-30

- test(sdk): conformance cases for formatting values as text

## [0.15.55] - 2026-12-30

- test(sdk): conformance cases for functions, recursion and closures

## [0.15.54] - 2026-12-30

- feat(crush-run): --version prints the package version

## [0.15.53] - 2026-12-30

- ci(artifacts): dry_run builds the release artifacts without a tag

## [0.15.52] - 2026-12-30

- test(sdk): conformance cases for truthiness and short-circuit

## [0.15.51] - 2026-12-30

- test(sdk): conformance cases for operators on mixed types

## [0.15.50] - 2026-12-30

- fix(crush-web): a very long flat chain is a compile error, not a dead module

## [0.15.49] - 2026-12-28

- Merge origin/main into fix/duplicate-definitions (merge-bump, before the version bump)
- fix(frontend): a repeated function or parameter name is an error



## [0.15.48] - 2026-12-28

- Merge origin/main into fix/combining-marks-in-names (merge-bump, before the version bump)
- fix(lexer): names may contain combining marks



## [0.15.47] - 2026-12-28

- Merge origin/main into fix/non-ascii-function-names (merge-bump, before the version bump)
- fix(vm): assemble functions with non-ASCII names



## [0.15.46] - 2026-12-28

- Merge origin/main into fix/shell-hash-expansion (merge-bump, before the version bump)
- fix(shell): `#` inside `${…}` is not a comment



## [0.15.45] - 2026-12-28

- Merge origin/main into claude/project-thread-qd98i0 (merge-bump, before the version bump)
- fix(frontend): the reported type error no longer changes from run to run



## [0.15.44] - 2026-12-28

- Merge origin/main into fix/rust-loop-labels (merge-bump, before the version bump)
- fix(rust): a labelled break or continue is refused unless it names the innermost loop



## [0.15.43] - 2026-12-28

- Merge origin/main into fix/python-exception-text (merge-bump, before the version bump)
- fix(python): a raise runs its argument once, and print(e) shows the message



## [0.15.42] - 2026-12-28

- Merge origin/main into fix/go-println-spaces (merge-bump, before the version bump)
- fix(go): fmt.Println puts spaces between its operands, fmt.Print writes no newline



## [0.15.41] - 2026-12-28

- Merge origin/main into fix/floormod-overflow (merge-bump, before the version bump)
- fix(vm,aot): floor division and modulo match CPython at the edges



## [0.15.40] - 2026-12-28

- Merge origin/main into fix/js-compound-target-once (merge-bump, before the version bump)
- fix(js): a compound assignment never runs its target twice



## [0.15.39] - 2026-12-28

- Merge origin/main into fix/rust-not-int (merge-bump, before the version bump)
- fix(rust): `!` on an integer flips its bits, not a truth test



## [0.15.38] - 2026-12-28

- Merge origin/main into fix/pkg-site-own-output (merge-bump, before the version bump)
- fix(pkg): rebuilding a site capsule leaves the previous one out



## [0.15.37] - 2026-12-28

- Merge origin/main into fix/pkg-pack-contents (merge-bump, before the version bump)
- fix(pkg): pack leaves out its own archive and packs from any directory



## [0.15.36] - 2026-12-28

- Merge origin/main into fix/go-string-escapes (merge-bump, before the version bump)
- fix(go): string escapes are decoded



## [0.15.35] - 2026-12-28

- Merge origin/main into fix/go-assignment (merge-bump, before the version bump)
- fix(go): x += e adds, and a, b = b, a swaps



## [0.15.34] - 2026-12-28

- Merge origin/main into fix/c-static-local (merge-bump, before the version bump)
- fix(c): a static local is refused, not treated as a plain local



## [0.15.33] - 2026-12-28

- Merge origin/main into fix/c-go-int-literals (merge-bump, before the version bump)
- fix(c,go): integer literals keep their base: 010 is 8, not 10



## [0.15.32] - 2026-12-28

- Merge origin/main into fix/c-switch-default (merge-bump, before the version bump)
- fix(c): switch picks the right case wherever default is written



## [0.15.31] - 2026-12-28

- Merge origin/main into fix/return-bitnot (merge-bump, before the version bump)
- fix(parser): `return ~x` returns the value, not null



## [0.15.30] - 2026-12-28

- Merge origin/main into fix/python-and-or-value (merge-bump, before the version bump)
- test(python): keep closures out of the corpus the AOT backends share
- Merge branch 'fix/python-walrus' into fix/python-and-or-value
- fix(python): `and` and `or` yield an operand, not a bool



## [0.15.29] - 2026-12-28

- Merge origin/main into fix/python-walrus (merge-bump, before the version bump)
- test(sdk): the walrus compiles; pin the assignment contract with its own program
- fix(python): `x := v` stores in x and has its value



## [0.15.28] - 2026-12-28

- Merge origin/main into fix/c-block-scope (merge-bump, before the version bump)
- fix(c): a variable declared in an inner block leaves the outer one alone



## [0.15.27] - 2026-12-28

- Merge origin/main into fix/go-block-scope (merge-bump, before the version bump)
- fix(go): a variable declared in an inner block leaves the outer one alone



## [0.15.26] - 2026-12-28

- Merge origin/main into fix/go-var-zero-values (merge-bump, before the version bump)
- fix(go): var x int starts at 0, not null



## [0.15.25] - 2026-12-28

- Merge origin/main into fix/c-double-conversion (merge-bump, before the version bump)
- fix(c): an int stored in a double becomes a double



## [0.15.24] - 2026-12-28

- Merge origin/main into fix/c-assignment-value (merge-bump, before the version bump)
- fix(c): an assignment used as a value yields the stored value



## [0.15.23] - 2026-12-28

- Merge origin/main into agent/panini/CRUSH-807-local-callee (merge-bump, before the version bump)
- Merge #758's re-head (main v0.15.21) into agent/panini/CRUSH-807-local-callee
- Merge #758's re-head (main v0.15.16) into agent/panini/CRUSH-807-local-callee
- Merge #758's re-head (main f7a5848d) into agent/panini/CRUSH-807-local-callee
- fix(frontend): refuse spawning a module's builtin probe (#807)
- fix(frontend): a local holding a function is never taken by another file's function (#807)



## [0.15.22] - 2026-12-28

- Merge origin/main (v0.15.21) into agent/altair/CRUSH-802-map-probe-shadow (CHANGELOG only)
- Merge origin/main (v0.15.16) into agent/altair/CRUSH-802-map-probe-shadow (CHANGELOG only)
- Merge origin/main into agent/altair/CRUSH-802-map-probe-shadow (CHANGELOG only)
- fix(frontend): keep has_key/map_get shadowing inside its own file (CRUSH-802)
- fix(frontend): a file's own has_key or map_get shadows the builtin (CRUSH-802)



- fix(frontend): a file's own `has_key` or `map_get` function shadows the builtin again; since 0.15
  the builtin took those calls silently, changing packages that define them (CRUSH-802). Shadowing is
  per file: an imported module's calls stay the builtin unless that module has its own.
- fix(frontend): a local or parameter holding a function is called through its value even when
  another file has a function of that name; `let start = f; start(5)` in a module no longer calls
  the importing file's `fn start` (#807). Also covers `catch` and `match` bindings, and a module's
  `spawn has_key(..)` or `has_key` used as a value is now a compile error instead of taking the
  importing file's function.

## [0.15.21] - 2026-12-28

- Merge origin/main into fix/web-stray-provide-lang (merge-bump, before the version bump)
- fix(crush-web): a stray provide_lang doesn't end the session



## [0.15.20] - 2026-12-28

- Merge origin/main into fix/web-eprint (merge-bump, before the version bump)
- feat(crush-web): results carry io.eprint's text as stderr



## [0.15.19] - 2026-12-28

- Merge origin/main into fix/wasm32-index-wrap (merge-bump, before the version bump)
- fix(vm,sdk): numbers of 2^32 and up don't wrap on wasm32



## [0.15.18] - 2026-12-28

- Merge origin/main into fix/web-deep-nesting (merge-bump, before the version bump)
- fix(crush-web): deeply nested source is a compile error, not a dead module



## [0.15.17] - 2026-12-28

- Merge origin/main into agent/vedvyas/pad-width-bytes
- fix(stdlib): count pad width in bytes against the allocation cap



- `str.pad_left` / `str.pad_right`: the pad width is now counted in bytes against the 64 MiB allocation cap, as `str.repeat` does; a wide pad character that would go over the cap is an error.

## [0.15.16] - 2026-12-27

- Merge origin/main into agent/hammond/CRUSH-cargo-update (merge-bump, before the version bump)
- fix(crush-net): name the ring provider for TLS configs (rustls 0.23.49)
- chore(deps): serde_json 1.0.157 in the crush-web and crush-vm-py locks
- chore(deps): cargo update of the semver-compatible set (232 packages)

## [0.15.15] - 2026-12-26

- Merge origin/main into agent/bhasha/CRUSH-719-py-function-scope (merge-bump, before the version bump)
- fix(python): a scope:python body knows every name it assigns (#719)
- fix(python): a hoisted declaration binds nothing at run time (#719)
- fix(python): declare block-assigned names in their function scope (#719)



## [0.15.14] - 2026-12-26

- Merge origin/main into agent/bhasha/CRUSH-713-py-comprehension-scope (merge-bump, before the version bump)
- fix(python): keep a comprehension's assigned name in the statement's own scope (#713)



## [0.15.13] - 2026-12-26

- Merge origin/main into fix/fastvm-jit-concat-text (merge-bump, before the version bump)
- test(fastvm): spawn and watchdog take joined strings too
- refactor(fastvm): rtv_str stays inside the fastvm module
- fix(fastvm,jit): joining a float or an array to a string gives its printed text



## [0.15.12] - 2026-12-26

- Merge origin/main into fix/fastvm-inline-strings (merge-bump, before the version bump)
- fix(fastvm): string ops accept joined strings, not only literals



## [0.15.11] - 2026-12-26

- Merge origin/main into fix/fs-cp-onto-itself (merge-bump, before the version bump)
- fix(sdk): fs.cp onto the same file is refused and no longer empties it



## [0.15.10] - 2026-12-26

- Merge origin/main into fix/fastvm-string-similarity (merge-bump, before the version bump)
- fix(fastvm): string similarity of equal strings is 1, not 0



## [0.15.9] - 2026-12-26

- Merge origin/main into fix/bytes-from-hex-sign (merge-bump, before the version bump)
- fix(sdk): bytes.from_hex refuses a sign in a hex pair



## [0.15.8] - 2026-12-26

- Merge origin/main into fix/collections-len-chars (merge-bump, before the version bump)
- fix(sdk): collections.len of a string counts characters, like len



## [0.15.7] - 2026-12-26

- Merge origin/main into fix/path-normalize-dotdot (merge-bump, before the version bump)
- fix(sdk): path.normalize keeps the root and leading `..` (CRUSH-185)



## [0.15.6] - 2026-12-26

- fix(sdk): collections.sort_by no longer panics on mixed or missing keys


>>>>>>> origin/main
>>>>>>> origin/main

## [0.15.5] - 2026-12-21

- chore(milestones): release and crates.io facts as of v0.15



## [0.15.4] - 2026-12-21

- Merge main into CRUSH-544-async-main
- fix(frontend): check `main`, not CAST `entry`, for an async entry (#544)
- fix(frontend): refuse `async fn main` as the entry point (#544)



- fix(frontend): `async fn main` as the entry point is a compile error (#544). An `async fn`
  compiles to a wrapper that spawns its body and returns the task handle; nothing awaited the
  entry point's handle, so `async fn main() { print(5) }` printed nothing and exited 0, and any
  top-level statements (merged into `main`) were dropped with it. It is now refused on every
  engine: ``line 1, col 7: `async fn main` cannot be the entry point: nothing awaits it, so its
  body would never run. Write `fn main` instead (it can still `spawn` and `await` tasks)``. Other
  `async fn`s are unchanged, and so is an imported module's own `async fn main`. The check is on
  `main`, the function every engine runs, not on CAST `entry` (no engine reads it). Walker CAST with
  an async `main` is refused too, with a message that does not ask for Crush syntax.

## [0.15.3] - 2026-12-21

- Merge remote-tracking branch 'origin/main' into fix/630-unknown-stdlib-fn
- fix(crush-frontend): add 7 pure-module names the 0.15 runtime registers to the stdlib table
- Merge main into fix/630-unknown-stdlib-fn
- fix(crush-frontend): leave io. and sys. to the host in the stdlib check
- fix(crush-frontend): name an unknown stdlib function instead of a capability



- diagnostics(crush-frontend): calling a function the pure stdlib does not have
  (`str.slice`, `collections.has_key`) is now a compile error naming the nearest
  real one (``unknown function `str.slice`; did you mean `str.substring`?``)
  instead of compiling and then failing as an ungrantable capability. The check
  covers `str.`, `collections.`, `conv.`, `json.` and `math.` only: `fs.`,
  `time.`, `net.`, `env.`, `tcp.` are host authority, `io.` and `sys.` are
  namespaces other hosts extend with their own functions, and plugin exports —
  and any name the program declares in `@capabilities` — keep reporting as
  capabilities (crush-ast#630).

## [0.15.2] - 2026-12-21

- fix(vm): str.split parity across scheduler, PortableVm and FastVM (#444)



- `str.split` engine parity (#444, ruling: parity only, the scheduler VM is the reference). FastVM's
  `StrSplit` (the `str_split` opcode, which CAST `"str.split"` calls from the Python frontend and the
  shell walker lower to) now renders a non-string target or delimiter as text the way the scheduler
  does (`split(1020304, 0)` is `["1", "2", "3", "4"]`) instead of failing with `Type mismatch`, and
  an empty delimiter splits into chars (`split("abc", "")` was `["", "a", "b", "c", ""]`). PortableVm's
  two `str.split` arms (opcode and capability) render through `Display` like the scheduler instead
  of their own `value_to_text` (same output today). New differential test
  `crush-lang-sdk/tests/tier1_str_split.rs`. Unchanged: Crush source `str.split(a, b)` is a
  capability call that FastVM needs its host to supply (no built-in one), and whether string ops
  should refuse non-strings (H4) is still open.

## [0.15.1] - 2026-12-21

- fix(release): refresh crush-web's Cargo.lock; ship CLI binaries even if the web package fails



## [0.15.0] - 2026-12-21

- fix(build): crush-walker-core-no-tree-sitter pins 0.14.0, not 0.13.0



## [0.14.0] - 2026-12-21

- release: retire the in-repo bump; artifacts and crates.io publish only on vX.Y.0 tags
- docs: CRUSH-276 re-measure, CRUSH-686/687/688, CRUSH-JS-NOONOO design note (#695)
- docs(tickets): CRUSH-689..693 runtime/polyglot/walker hardening from the CRUSH-PYHOST review (#694)
- feat(vm): structured concurrency — dynamic scope membership and child-error propagation (#176) (#679)
- feat(parser): friendlier error for compound assignment, test pins all forms (#655) (#678)
- Merge pull request #681 from nixpt/fold/crush-visuals
- fix(crush-visuals): make the sample program valid Crush
- feat(crush-visuals): fold the visual debugger into the workspace
- style(crush-visuals): rustfmt the folded crates
- Merge crush-visuals history (nixpt/crush-visuals main, 42a7106) into crush-ast
- Merge pull request #673 from nixpt/agent/satya/CRUSH-617-pheobe-nnp
- ci(pheobe-review): read the verify excerpt as lines in the no_new_privs probe check
- ci(pheobe-review): no_new_privs on the whole pheobe tree, pid-based bounded process count, four more controls
- Merge pull request #672 from nixpt/agent/satya/CRUSH-616-pheobe-isolation-hardening
- ci(pheobe-review): caps-left control patch must not comment out the rest of the line
- ci(pheobe-review): the socket snapshot must not trip set -e on abstract sockets
- ci(pheobe-review): sockets only narrowed, file capabilities removed, thread-aware fail-closed process check
- Merge pull request #670 from nixpt/agent/satya/CRUSH-615-pheobe-review
- ci(pheobe-review): gate the model key behind the pheobe environment
- ci(pheobe-review): allow systemd-udevd's root-checked datagram socket, recorded by owner at setup
- ci(pheobe-review): print who owns the abstract unix sockets
- ci(pheobe-review): kill with an explicit option terminator and a direct kill(2); show what kill said
- ci(pheobe-review): the kill check ignores zombies and prints what is left
- ci(pheobe-review): no DNS for the model, a kill check that can see, controls that name the defence
- docs+ci(pheobe-review): README for the hosted-image findings; faster writable check
- ci(pheobe-review): close the unix sockets the hosted image leaves open to every user
- ci(pheobe-review): close PATH planting and docker routes; fail-closed kill; socket and IP egress checks
- test(pheobe-review): probe asserts behaviour, not sudo's wording; hidepid check
- ci(pheobe-review): run pheobe as an unprivileged user, egress only to the key proxy
- docs(pheobe-review): model choice and run time
- ci(pheobe-review): force a tool call when a reply has none
- ci(pheobe-review): stream through the proxy, retry 5xx, budget the prompt
- ci(pheobe-review): use a model that serves tool calls
- ci(pheobe-review): proxy request log, 900 s model timeout
- ci: pheobe as a PR reviewer (trial, label-gated, key kept out of the model's reach)
- Merge pull request #671 from nixpt/agent/makalu/CRUSH-zorro-26
- fix(aot): AOT Rust/C meet the VM's array-index contract — loud bounds errors, never silent nulls (CRUSH-zorro-26)
- Merge pull request #664 from nixpt/agent/vyoma/FIX-652
- Merge pull request #669 from nixpt/agent/makalu/CRUSH-347
- fix(crush-web): restore the polyglot-python-gated set_host_lang_executor import
- Merge pull request #666 from nixpt/agent/vyoma/HARDEN-SOUNDNESS
- fix(frontend): out-of-line map-probe lowering (deep-nesting frame) and receiver-cap registration (CRUSH-347 review)
- feat(vm,aot,frontend): has_key and map_get — computed-key probes with a two-posture map contract (CRUSH-347)
- fix(safety): raise parser depth limit to 2048 (configurable) and free orphaned termios on CAS failure
- Merge pull request #668 from nixpt/agent/upkar/CRUSH-614-errand-conformance
- fix(errand): conformance review fixes (chitra, #668)
- Merge remote-tracking branch 'origin/main' into agent/vyoma/HARDEN-SOUNDNESS
- chore(crush-web): fix doc_lazy_continuation and unused import for clippy -D
- feat(errand): the conformance gate on Crush (P2, CRUSH-614)
- Merge pull request #661 from nixpt/agent/vyoma/FIX-632
- Merge pull request #662 from nixpt/agent/makalu/CRUSH-346
- Merge remote-tracking branch 'origin/main' into agent/vyoma/FIX-652
- fix(grants): keep preflight hints aligned with each front-end's accepted flags (#652)
- Merge remote-tracking branch 'origin/main' into agent/vyoma/FIX-632
- fix(rust-walker,aot): lower Rust str/String .len() to str.byte_len (#632)
- Merge pull request #665 from nixpt/agent/makalu/CRUSH-456
- test(semantics): discriminating test for the else-branch narrowing leak (CRUSH-346 review)
- Merge pull request #663 from nixpt/agent/makalu/CRUSH-345
- test(grants): update diagnostics golden and imports_cli for --fs-read-only hint (#652)
- fix(semantics): give each if branch its own narrowing scope (CRUSH-346 review)
- fix(safety): harden JIT/FFI/AOT/term soundness and add parser depth limit
- fix(semantics): allow the intentional unreachable wildcard; move the test mod to file end (CRUSH-456)
- fix(semantics): collapse nested if for clippy::collapsible_if (CRUSH-346)
- fix(examples): homepage.crush runs now that maps span lines (CRUSH-345)
- docs(str): align help text, caps, decisions, changelog, and tickets with char units (#632)
- docs(CRUSH-456): ticket in review, resolution + evidence
- fix(semantics): name every Statement variant in the checker; loud unhandled arm (CRUSH-456)
- docs(CRUSH-345): ticket in review, resolution + evidence
- feat(grants): add --fs-read-only, --cap fs.<name>, and fs-read family (#652)
- fix(parser): array and map literals span lines (CRUSH-345)
- docs(CRUSH-346): ticket in review, resolution + evidence
- fix(semantics): optional vs null compares and if-branch null-narrowing (CRUSH-346)
- Merge pull request #660 from nixpt/agent/vyoma/FIX-620
- fix(str): use char indices consistently across str caps and len (#632)
- Merge pull request #659 from nixpt/agent/vyoma/REPL-UX
- fix(vm): compare Int operands in exact i64 instead of lossy f64 (#620)
- feat(repl): wire rustyline interactive editor, history, smart tab completion & word-boundary highlighting
- Merge pull request #658 from nixpt/agent/vyoma/REPL-CAPSULES
- fix(tui): fill default fields on ReplConfig initializer
- Merge pull request #657 from nixpt/agent/vyoma/REPL-CORRECTNESS
- feat(repl): capsule.toml/lock discovery, opt-in capability grants & .load/.lib/.capsule/.imports/.reset
- fix(repl): rollback on error, persist struct/impl across lines, dedup imports & use scheduler VM
- Merge pull request #656 from nixpt/agent/vyoma/CRUSH-176
- docs(async): document lexical scope limit and pin helper-spawn behaviour (#176)
- feat(async): structured concurrency scope { ... } (#176)
- Merge pull request #655 from pranix/bro/crush-378-native-bitwise
- Merge pull request #638 from nixpt/agent/vyoma/CRUSH-ASYNC-RFC
- Merge pull request #651 from nixpt/agent/makalu/xps-8-ops2
- Merge pull request #653 from nixpt/agent/makalu/errand
- ci(hygiene): install crush via nixpt/setup-crush@v1 (review of #653)
- fix(rust): total u32 wrapping_mul and wrapping i64 shifts (xps-8 review)
- feat(rust): exact wrapping_* methods and the unsuffixed-literal boundary (xps-8)
- docs(rust): record the shift and division contract (xps-8 PR #650)
- feat(rust): mask shift counts and refuse the division edges rustc refuses (xps-8 tail)
- feat(async): Track A core — non-blocking HostCap::start_async, WaitState::Cap & async sleep/TCP
- feat(parser): native Crush parses bitwise operators & | ^ << >> ~ (CRUSH-378)
- Merge pull request #654 from nixpt/agent/vega/release-latest
- Merge pull request #649 from nixpt/agent/makalu/646
- Merge pull request #647 from nixpt/agent/makalu/645
- release: every release is a normal release marked latest, also before 1.0
- feat(errand): repo hygiene on Crush — the xtask replacement (P1)
- Merge pull request #644 from nixpt/agent/makalu/xps-10-12
- Merge pull request #643 from nixpt/agent/vyoma/HOST-ESSENTIALS
- fix(sdk): name NaN, inf, bigint and object outputs (review of #646)
- fix(sdk): skip bash comments when collecting @bash variable references (#645)
- Merge pull request #642 from nixpt/agent/vyoma/STDLIB-ESSENTIALS
- fix(vm): report unrepresentable polyglot outputs as polyglot failures (#646)
- fix(sdk): track double quotes when collecting @bash variable references (#645)
- feat(host): granted synchronous FS, env, crypto, process & TCP/TLS/DNS primitives
- feat(stdlib): pure stdlib essentials (bytes hex/base64, math, int.parse, gzip, err.*, io.is_tty)
- test(rust): close the xps-10/11/12 review matrices with exact-output cases
- Merge pull request #637 from nixpt/agent/makalu/636
- feat(sdk): term.* terminal capabilities, io.flush and --term grant (#636)
- Merge pull request #633 from nixpt/agent/makalu/606
- Merge pull request #625 from nixpt/agent/makalu/624
- fix(c): switch fallthrough refused, nested breaks and dead code correct
- fix(rust): wrap unproven narrow arithmetic at width, don't refuse
- fix(c): silent drops and erasures in the switch desugar and casts
- fix(rust): i32/u32 arithmetic wraps at width like rustc -O (#624)
- Merge pull request #623 from nixpt/agent/makalu/xps-8
- fix(rust): narrow integer arithmetic wraps at its width like rustc -O
- Merge pull request #621 from nixpt/agent/makalu/616
- fix(frontend): comment quotes no longer corrupt @lang body capture
- Merge pull request #612 from nixpt/agent/vyoma/CRUSH-AOTC-UNBOXED-ARR
- test(aot/c): add runtime unboxed int-array promotion & GC-stress test
- perf(crush-aot): unboxed int64_t array fast path with lazy boxing in C backend
- Merge pull request #610 from nixpt/agent/vyoma/CRUSH-BENCH-DOCS
- Merge pull request #609 from nixpt/agent/vyoma/CRUSH-MATH-TRUNC-ESC
- Merge pull request #608 from nixpt/agent/vyoma/CRUSH-604-JS-SILENT
- Merge pull request #607 from nixpt/agent/vyoma/CRUSH-605-PY-SILENT
- Merge pull request #601 from nixpt/agent/vyoma/CRUSH-JIT-PERF
- Merge pull request #600 from nixpt/agent/vyoma/CRUSH-VM-PERF
- Merge pull request #599 from nixpt/agent/vyoma/CRUSH-WALL-HARDEN
- Merge pull request #602 from nixpt/agent/vyoma/CRUSH-AOT-RUST-PERF
- Merge pull request #611 from nixpt/agent/vyoma/CRUSH-AOTC-DISPATCH-OPT
- docs(benchmarks): drop unmeasured baseline multipliers, record #602 SHA 2109eab4, frame sieve bandwidth as hypothesis
- docs(jit): clarify 48-bit JIT vs 64-bit FastVM int overflow comment
- test(vm): exercise PortableVm::new().run() directly for string indexing
- test(vm/wall): add Scheduler and PortableVm cap-dispatch expired-deadline tests
- fix(lexer): refuse U+0000 in unicode escapes (\u0000, \u{0}, \U00000000)
- fix(vm/wall): decouple FastVM wall check from GC counter, wire wall::enter on run_fastvm*, add dispatch-site tests
- test(python): add supported-neighbour & def-inside-async-def lowering tests
- test(vm): cover ASCII/Unicode/negative/OOB string indexing across PortableVm, Scheduler, and FastVM
- test(aot/rust): add live Rust AOT test for pooled stacks, recursion, and string indexing
- docs(benchmarks): normalize same-machine baselines, fix ratios, add hardware/toolchain/commit metadata
- fix(lexer,stdlib): drop \0 escape (C AOT NUL safety), add \u/\U & math.trunc edge tests
- fix(jit): propagate opt_level error, assert compilation_count, add fallback & overflow parity tests
- refactor(aot/c): omit _pc fallthrough in emit_c_instr directly (no .replace) + tests
- test(js): remove ops_optional_chain from KNOWN_LOUD and BOA_FIXED
- perf(crush-aot): pooled per-frame stacks, arg handoff without temp Vec, and basic-block fusion in Rust backend
- perf(crush-aot): direct goto control flow and hoisted GC safepoints in C backend
- docs(benchmarks): log 2026-12-03 CPython/Node results and add slow-vs-fast path analysis
- fix(crush-lang-js): allow nested pure optional-chain receivers (o?.a?.b)
- fix(stdlib,lexer): register math.trunc and support unicode/nul string escapes
- fix(crush-lang-js): short-circuit optional chaining and refuse silent miscompiles in lower_swc (#604)
- fix(crush-lang-python): refuse unsupported def params, nested async def, multi/aliased imports, and slice assign (#605)
- perf(crush-aot): flat local slots, O(1) ASCII string index, and math/arr_get fixes
- perf(crush-jit): Cranelift speed opt, inline int add/cmp fast paths, fix OP_INDEX aliasing
- perf(crush-vm,stdlib): flat FrameSlots, O(1) ASCII string indexing, safe str.substring
- fix(crush-vm): harden wall-clock budget across wall, PortableVm, scheduler, and FastVM
- feat(source-bridge): port to crates.io crush-ast 0.8.0 (#2)
- feat(trace): wire CLI trace subcommand to DebuggerTraceAdapter
- Revert "chore(cli): drop unused uuid dep (salvaged from buffy's clip-uuid-dep worktree, s412)"
- fix(source-bridge): cover Statement::Assign + 5 new Expression variants (VISUALS-9 drift repair)
- chore(cli): drop unused uuid dep (salvaged from buffy's clip-uuid-dep worktree, s412)
- chore: update crush-ast path-deps for crush-workspace/ relocation
- feat(egui): mustang-style GPU effect emulation in HTML viewer + SVG enhancements
- crush-visuals-cli: wire source-bridge into graph/dot + egui renderer into serve
- crush-visuals-egui v0: deterministic AST Mind Map layout + interactive HTML renderer
- crush-visuals-source-bridge v0: SourceAdapter over crush-frontend → AstMindMap + Dataflow views
- crush-visuals: initial scaffold + debug-bridge



### Summary of changes since v0.13.0

**Behaviour changes (read before upgrading)**

- String length and indexing use Unicode character units everywhere: `len(s)`,
  `str.len`, `str.index_of`, `str.substring`, `str.pad_left`/`str.pad_right`
  agree across VM, JIT, AOT (Rust/C) and stdlib (#632). Use `str.byte_len(s)`
  for the UTF-8 byte length; the Rust walker lowers `.len()` on strings to it.
- Int comparisons are exact `i64`, not lossy `f64` (#620).
- AOT Rust and C follow the VM's array-index contract: an out-of-range index
  is a loud error, never a silent null.
- The lexer drops the `\0` escape and refuses U+0000 in `\u`/`\U` escapes (NUL
  safety in the C backend); `\u`/`\U` escapes are otherwise supported.
- The parser depth limit is 2048 (configurable).

**Language and runtime**

- Structured concurrency: `scope { ... }` joins every task spawned inside it,
  including from helpers and lambdas, and a child's unhandled error reaches the
  enclosing `try`/`catch` after all children are joined (#176). Non-blocking
  host capabilities underneath (async sleep and TCP).
- Native Crush parses bitwise operators `& | ^ << >> ~` with Python precedence.
- Array and map literals can span lines; friendlier parse error for compound
  assignment (#655).
- `has_key` and `map_get`: computed-key map probes.
- Type checker: optional-vs-null comparisons, per-branch null narrowing, every
  statement kind handled.

**Stdlib and capabilities**

- Pure stdlib essentials: bytes hex/base64, math (incl. `math.trunc`),
  `int.parse`, gzip, `err.*`, `io.is_tty`, `io.flush`.
- Granted synchronous filesystem, env, crypto, process and TCP/TLS/DNS
  primitives; `term.*` terminal capabilities behind `--term` (#636).
- New grants `--fs-read-only`, `--cap fs.<name>` and the fs-read family (#652).

**Polyglot front-ends**

- Rust: narrow integer arithmetic wraps at its width like `rustc -O`, exact
  `wrapping_*` methods, masked shift counts, division edges refused as rustc
  does.
- C: switch fallthrough refused; nested breaks, dead code and casts corrected.
- Python and JavaScript: unsupported forms are refused instead of miscompiled;
  optional chaining short-circuits (#604, #605).
- `@bash` blocks: variable collection ignores comments and quotes (#645);
  unrepresentable polyglot outputs fail loudly (#646).

**Performance**

- VM: flat frame slots, O(1) ASCII string indexing.
- JIT (Cranelift): inline int add/compare fast paths.
- AOT: pooled per-frame stacks and basic-block fusion (Rust backend); direct
  goto control flow, hoisted GC safepoints and unboxed int64 arrays (C backend).
- Wall-clock budgets hold across every VM path.

**Tools**

- REPL: line editor with history, tab completion and highlighting; capsule
  discovery and opt-in grants; rollback on error.
- The visual debugger is now part of the workspace (`crush-visuals-*` crates).
- `errand`: repo hygiene and the conformance gate, written in Crush.
- Releases: every release is a normal GitHub release marked latest. Versions are
  bumped at merge time; only `vX.Y.0` tags build artifacts and publish.

- **Behaviour change** — `len(s)`, `str.len(s)`, `str.index_of`, `str.substring`, and `str.pad_left`/`str.pad_right` now use Unicode character (scalar value) units consistently across VM, JIT, AOT (Rust/C), and stdlib (#632, CRUSH-467, ruling 3); use `str.byte_len(s)` for UTF-8 byte length.
- feat(parser): native Crush parses bitwise operators `& | ^ << >> ~` with Python precedence, matching CPython on the #425 cases (CRUSH-378)
- feat(vm): structured concurrency is complete — `scope { ... }` now joins tasks spawned by helper functions and lambdas called from inside the scope (dynamic runtime scope stack: `SCOPE_BEGIN`/`SCOPE_END`/`SCOPE_DRAIN`), and a child task's unhandled `throw`/fault propagates to the enclosing scope and its surrounding `try`/`catch` after all children are joined (#176)

## [0.13.0] - 2026-12-03

- Merge pull request #614 from nixpt/agent/vyoma/CRUSH-613-TRANSITIVE-DEPS
- Merge pull request #603 from nixpt/agent/vyoma/CRUSH-AOTC-HARDEN
- feat(crush-pkg): resolve transitive git/path dependencies with cycle & conflict detection
- fix(crush-aotc): enforce 48-bit NaN-box int overflow and exclude CV_UNSET from cv_is_float
- Merge pull request #598 from nixpt/agent/neo/KAAL-2D
- Require kaal 0.2.1 and test time.parse with %s
- Merge remote-tracking branch 'origin/main' into agent/neo/KAAL-2D
- Merge pull request #597 from nixpt/agent/neo/KAAL-2B
- Merge pull request #596 from nixpt/agent/vega/CRUSH-SECURITY-MD
- crush-index, crush-frontend, crush-lang-sdk: use kaal instead of chrono
- Merge remote-tracking branch 'origin/main' into agent/neo/KAAL-2B
- Depend on the published kaal 0.2.0
- Add SECURITY.md: scope, supported versions, private reporting
- Merge pull request #595 from nixpt/agent/neo/KAAL-2B
- crush-pkg, crush-web: read the clock through kaal instead of chrono
- Merge pull request #594 from nixpt/agent/bhasha/SECFIX-3-ffi
- Merge remote-tracking branch 'origin/main' into agent/bhasha/SECFIX-3-ffi
- Merge main into agent/bhasha/SECFIX-3-ffi
- feat(crush-ffi)!: soundness hardening of the safe API
- crush-ffi 0.12: soundness hardening of the safe API



- **Breaking** — soundness hardening of the crush-ffi safe API.
  - `FfiString::as_str` is now `unsafe fn` (with a `# Safety` section): `FfiString` is a
    plain `(ptr, len)` pair with public fields, so a safe dereference could not be sound.
    Callers add an `unsafe` block and uphold the documented validity of `ptr`/`len`.
  - `CrushPluginFunc` is now `unsafe extern "C" fn(..)`. Plugin implementors declare their
    exports `unsafe extern "C" fn`; callers invoke them inside `unsafe`. `crush-plugin-example`
    is updated.
  - crush-vm (`native-plugins`): each registered plugin capability now keeps its library
    loaded (an `Arc` reference), so a capability stays callable after the `LoadedPlugin`
    handle returned by `load_plugin` / `load_plugin_exports` is dropped. No signature change.

## [0.12.0] - 2026-12-02

- Merge pull request #593 from nixpt/agent/tulya/SECFIX-3-capi
- Merge remote-tracking branch 'origin/main' into agent/tulya/SECFIX-3-capi
- Merge commit from fork
- Merge upstream main into SECFIX-3-jit (docs only)
- Merge main into agent/tulya/SECFIX-3-capi
- fix(jit): keep call frames and locals in bounds; check host-set indices
- Merge pull request #592 from nixpt/agent/altair/aot-trust-docs
- jit: distinct error code and message for a caught helper panic; document last_error thread scope
- fix(jit): bounds-check the value stack; fall back for Roll and MathPow; CapCall fails closed
- crush-vm-capi + jit: per-thread last error, catch panics at extern "C" boundaries
- docs(aot-trust): address review: stdio is the ungated set, cite #561, drop the unverified count
- docs: state the AOT trust boundary (AOT output is not a sandbox)
- Merge pull request #591 from nixpt/agent/agy/CRUSH-559
- docs,test(#559): add CHANGELOG behaviour-change entry and parallel_map param test
- fix(frontend,vm,aot): keep map receiver member calls on field lookup (#559)
- Merge pull request #568 from nixpt/agent/upkar/CRUSH-389
- test(crush-run): a .cvm1 blob streams its output while it runs (#389)
- Merge pull request #567 from nixpt/agent/tulya/CRUSH-464
- fix(vm): a cap timeout_ms that fired is the catchable CapTimedOut (#464)
- Merge remote-tracking branch 'origin/main' into agent/tulya/CRUSH-464
- Merge pull request #566 from nixpt/agent/panini/CRUSH-557
- Merge pull request #565 from nixpt/agent/bhasha/CRUSH-560
- Merge pull request #564 from nixpt/agent/upkar/CRUSH-431
- wip: make CapTimedOut catchable on scheduler, PortableVm and FastVM (#464)
- test: a cap timeout_ms that fired is catchable on all Tier-1 engines (#464, red)
- CRUSH-431: lint-dejavue smoke test skips when the local timeline is absent
- fix(vm): CapFailed is fatal, not catchable, on scheduler, PortableVm and FastVM (#464)
- fix(walker-core): reserve_main respects local bindings of main; refuse unsafe cases (CRUSH-560)
- fix(lexer): refuse triple-quoted strings instead of running them as "" (#557)
- test(tier1): CapFailed is fatal on scheduler, PortableVm and FastVM (#464, red)
- chore: drop unrelated rustfmt churn in lower_expr.rs
- fix(js,python): a user function named main no longer replaces the module body (CRUSH-560)
- CRUSH-431: document restoring the local timeline after pull
- CRUSH-431: stop tracking .dejavue/timeline.jsonl
- Merge pull request #562 from nixpt/agent/altair/CRUSH-561
- fix(aot): address satya review — trigraphs and aotc local-name injection (#561)
- fix(aot): escape names and strings written into AOT-generated source (#561)
- Merge pull request #553 from nixpt/agent/altair/CRUSH-545-root-gate-scope
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-545-root-gate-scope
- Merge pull request #552 from nixpt/agent/altair/CRUSH-552-package-by-found-path
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge pull request #546 from nixpt/agent/altair/CRUSH-520-scaffold-pub
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-552-package-by-found-path
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-545-root-gate-scope
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge pull request #551 from nixpt/agent/altair/CRUSH-545-gate-follows-symlinks
- Merge origin/main (keep both CHANGELOG entries)
- docs(visibility): name the sibling case of the two-links rule (#552 review nit)
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge pull request #541 from nixpt/agent/parakh/CRUSH-504-container-type-names
- fix(visibility): the found path decides only for a file under no root (#552 review)
- fix(visibility): target/ is left out only at a package root; a root entry's gate scope is explained (#545 follow-up)
- Merge origin/main (keep both CHANGELOG entries)
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge pull request #543 from nixpt/agent/parakh/CRUSH-535-import-in-main
- fix(visibility): a module's package comes from the path it was found through
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge pull request #548 from nixpt/agent/orion/CRUSH-446-arr-get-contract
- Merge remote-tracking branch 'origin/main' into HEAD
- chore: restore Cargo.lock to main's (a local build had rewritten it)
- Merge remote-tracking branch 'origin/main' into HEAD
- fix(types): drop the lowercase container twins (array/list/set/map)
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge pull request #547 from nixpt/agent/orion/CRUSH-445-fastvm-read-bounds
- fix(visibility): leave tests/ and examples/ out of the walk, not its result (#551 review)
- fix(visibility): the directory gate follows symlinked directories (#545 review)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge pull request #540 from nixpt/agent/altair/CRUSH-522-owner-ids
- Merge origin/main (#545 merged; no content change)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- fix(vm): arr_get capability gets the index op's contract on scheduler and PortableVm (#446)
- Merge pull request #545 from nixpt/agent/altair/CRUSH-539-visibility-gate
- fix(fastvm): an out-of-range or non-Int index read raises the VMs' error instead of null (#445)
- feat(crush-pkg): new --lib scaffolds a pub function (visibility stage 2, #520)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge pull request #542 from nixpt/agent/altair/CRUSH-534-web-fs-clock
- fix(visibility): the package gate is a library gate; gate and resolver agree on importability (#539)
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-539-visibility-gate
- fix(visibility): gate review round: exemptions, listing robustness, package scope (#539)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge pull request #538 from nixpt/agent/parakh/CRUSH-517-installer-etxtbsy
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Fix the merge of imports_cli.rs: both appended test sets, whole
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-539-visibility-gate
- feat(visibility): a gate for stage 2: legacy modules fail under --deny-legacy-visibility; crush-pkg prints W-VIS (#539)
- Merge pull request #533 from nixpt/agent/parakh/CRUSH-514-cap-error-prefix
- Merge origin/main (keep both CHANGELOG entries and both sets of import tests)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (keep both CHANGELOG entries)
- Merge origin/main (#537, V1) into V3b owner ids (#522)
- Merge pull request #537 from nixpt/agent/altair/CRUSH-519-pub-visibility
- test(frontend): normalization refuses a bad package id itself (#522)
- docs: dir labels from the spelling, casm text order, open owner gap (#522)
- fix(frontend,vm): root stamps drop, owner labels read no filesystem (#522)
- docs(cosm): when owners appear and what an artifact with them needs (#522)
- perf(vm): owner of the code at an address by binary search (#522)
- fix(frontend): owners only for non-root packages; synthesised code inherits them (#522)
- feat(cosm): one owner-id rule for reader, writer and validate (#522)
- fix(types): review follow-ups for container annotations (#504)
- fix(imports): import inside fn main is refused like in any other function (#535)
- fix(web): a session granted fs no longer crashes: MemFs uses a wasm-safe clock (#534)
- feat(types): Array, List, Set and Map are accepted as type annotations (#504)
- fix(installer): CRUSH_UPDATE_DEBUG=0 or empty means off, like CRUSH_DEBUG
- test: a neutral sample directory in the package-id test (#522)
- Merge origin/main into agent/parakh/CRUSH-517-installer-etxtbsy
- style: rustfmt the owner-id tests (#522)
- docs: owner ids and COSM 0.2.0 (#522, V3b)
- feat(frontend): record kind and function owners (#522, V3b)
- feat(vm): carry owner ids in CVM1 and expose them at run time (#522, V3b)
- feat(cosm): owner ids in the schema, COSM 0.2.0 (#522, V3b)
- test(imports): review contract items for visibility stage 1 (#519)
- docs(1.0): pub is no longer reserved-with-no-form (#519)
- feat(diagnostics): DiagnosticSeverity is non_exhaustive (#519)
- fix(installer): the version probe retries on ETXTBSY; test scripts are written atomically (#517)
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-519-pub-visibility
- Merge remote-tracking branch 'origin/main' into agent/parakh/CRUSH-514-cap-error-prefix
- Merge pull request #530 from nixpt/agent/parakh/CRUSH-511-str-prefix-bool
- style: rustfmt (#519)
- docs: visibility stage 1 implemented (#519)
- test(cli): visibility findings on stderr, stdout unchanged, notes not denied (#519)
- feat(tree-sitter-crush): pub struct (#519)
- test(imports): visibility stage 1 fixtures (#519)
- feat(cli): print visibility findings with the compile warnings (#519)
- feat(imports): per-file packages, W-VIS01, N-VIS01 legacy note, W-VIS02 (#519)
- feat(parser): record pub on fn, async fn, struct and trait (#519)
- docs(changelog): #514 also changes the text of a caught cap error
- Merge remote-tracking branch 'origin/main' into agent/parakh/CRUSH-514-cap-error-prefix
- Merge remote-tracking branch 'origin/main' into agent/parakh/CRUSH-511-str-prefix-bool
- Merge pull request #513 from nixpt/agent/altair/CRUSH-506-concurrency-design
- Merge pull request #528 from nixpt/agent/altair/CRUSH-528-f7-ruling
- fix(vm): a cap error shows the cap name once (#514)
- Merge remote-tracking branch 'origin/main' into agent/parakh/CRUSH-511-str-prefix-bool
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-506-concurrency-design
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-528-f7-ruling
- Merge pull request #503 from nixpt/agent/altair/CRUSH-pvm-helpers
- Merge pull request #451 from nixpt/agent/altair/CRUSH-rc-rulings
- fix(str): starts_with/ends_with return Bool on every engine (#511)
- docs(design): label the pre-#529 facts in the visibility note
- docs(design): tcp concurrency note: slice expiry is a switch point; the reactor's try_accept also consumes
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-506-concurrency-design
- Merge origin/main into agent/altair/CRUSH-rc-rulings
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-pvm-helpers
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-528-f7-ruling
- Merge pull request #449 from nixpt/agent/altair/CRUSH-425-bitwise
- Merge pull request #448 from nixpt/agent/altair/CRUSH-442
- Merge pull request #529 from nixpt/agent/altair/CRUSH-521-cosm-version
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-521-cosm-version
- Merge pull request #527 from nixpt/agent/altair/CRUSH-518-kind-clash
- fix(cosm): an explicit null kinds/interfaces is still a type error (#521)
- fix(cosm): gate the version before the typed body; private-method test (#521)
- feat(cosm): F7 version rule, must-understand members, kt_format 2 (#521)
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-518-kind-clash
- Merge pull request #526 from nixpt/agent/altair/CRUSH-526-freeze-date
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-518-kind-clash
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-528-f7-ruling
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-526-freeze-date
- Merge pull request #512 from nixpt/agent/altair/CRUSH-507-tcp-recv-utf8-timeouts
- docs(design): decision 7, COSM stays strict; CRUSH-458 superseded (captain, 2026-11-14)
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-526-freeze-date
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-507-tcp-recv-utf8-timeouts
- fix(imports): a struct/trait name declared in two files is a compile error (#515)
- Merge pull request #516 from nixpt/agent/altair/CRUSH-509-visibility-design
- docs(planning): date the Crush 1.0 feature freeze, 2026-12-31 (captain, 2026-11-14)
- docs(design): ruling 6, the 1.0 feature freeze is 2026-12-31; pre-freeze ticket list
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-509-visibility-design
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-507-tcp-recv-utf8-timeouts
- Merge pull request #510 from nixpt/agent/altair/CRUSH-505-max-wall-ms
- docs(design): link V0-V6 to their issues (#518-#525)
- docs(design): record the captain's rulings on CRUSH-509 (2026-11-14); casm gate facts
- docs(design): visibility and packages for Crush (CRUSH-509), design only
- docs(quota): --max-wall-ms 0 is a zero budget (stops at once), not "no limit" (#505)
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-505-max-wall-ms
- Merge pull request #509 from nixpt/agent/altair/CRUSH-508-http-timeout-headers
- docs(tcp): tcp.recv may return part of a message (held-back UTF-8 tail), so loop; opts and bytes in README + crush-run help (#507)
- docs(design): TCP server concurrency options and recommendation (#506)
- feat(tcp): byte-safe tcp.recv (split UTF-8 kept for the next call), timeout_ms on recv/accept, bytes on send (#507)
- chore: restore crush-vm tests/mod.rs (local rustfmt 1.96 reformatted it; out of scope for #505)
- feat(cli): --max-wall-ms N|unlimited and --max-steps unlimited on crush-run and crush-pkg (#505)
- feat(net): per-request timeout_ms and response headers/reason on net.* HTTP verbs (#508)
- refactor(vm): PortableVm uses the scheduler's value helpers instead of copies
- Merge pull request #502 from nixpt/agent/vega/CRUSH-next-50-tickets
- docs(release): header names only the ratified §4.5 entries
- docs(release): satya review fixes for the rulings update
- docs(release): checkpoint 1/2 rulings in RELEASE-1.0-CRITERIA
- planning: crush-ast next-50 backlog, CRUSH-452..501 (issues #452-#501)
- docs(planning): record the captain's 1.0 rulings in RELEASE-1.0-CRITERIA
- fix(js): the Boa lowering refuses bitwise ops too (#425)
- feat: bitwise operators compile and agree on every engine on the lowered (Python→CAST) path (#425, ruling H1) — native Crush parsing of `& | ^ << >> ~` was not included; it lands separately (CRUSH-378)
- fix(jit): a bad array write sets the error flag instead of being dropped
- fix(vm): negative-index writes count from the end on every engine (#442)
- Merge pull request #441 from nixpt/agent/altair/CRUSH-425
- Merge pull request #440 from nixpt/agent/altair/CRUSH-no-onnx
- test(deps): don't --lock the excluded crates' graphs; more runtime names
- fix(lower): Python a[i] += v, refuse Rust double-eval compound targets (#425, part)
- Merge pull request #439 from nixpt/agent/altair/CRUSH-docs-planning
- test(deps): guard against ONNX and other foreign inference runtimes
- Merge pull request #438 from nixpt/agent/altair/CRUSH-pin-clippy
- docs(planning): release criteria and backlog index after the #411–#424 wave
- ci: pin the clippy jobs to Rust 1.100.0
- Merge pull request #437 from nixpt/agent/altair/CRUSH-424
- fix(lint): clean under clippy 1.100, which CI's stable now is
- test(aot): keep the parse error in backend_agreement's Int panic
- fix(lint): make clippy --all-targets -D warnings clean; CI enforces it (#424)
- Merge pull request #432 from nixpt/agent/altair/CRUSH-423
- Merge pull request #421 from nixpt/agent/opencode/CRUSH-392
- Merge pull request #416 from nixpt/agent/opencode/CRUSH-363
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge pull request #420 from nixpt/agent/opencode/CRUSH-362
- fix(frontend): xs.pop() stays a receiver capability after the #417 merge (CRUSH-362)
- Merge pull request #430 from nixpt/agent/altair/CRUSH-422
- fix(aot): refuse ai_knowledge_share with the grant message too (#423 review)
- fix(aot,fastvm): no DOM/AI host op runs ungated on the native backends or the FastVM seam (#423)
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge pull request #417 from nixpt/agent/opencode/CRUSH-370
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge remote-tracking branch 'origin/main' into HEAD
- Merge pull request #413 from nixpt/agent/opencode/CRUSH-367
- fix(vm): a nested run's wall error names the enclosing deadline's limit (#422)
- Merge pull request #419 from nixpt/agent/opencode/CRUSH-378
- fix(vm): parallel_map items share the caller's wall deadline (#422)
- Merge pull request #418 from nixpt/agent/opencode/CRUSH-369
- fix(tree-sitter): accept a call on a parenthesised callee (CRUSH-363)
- fix(vm): a caught fault drops the callee's FastVM locals; JIT flag 1 gets the CRUSH-369 prefix
- fix(parser): never accept && || ! as field names after a dot (CRUSH-394)
- Merge pull request #412 from nixpt/agent/altair/CRUSH-survey-bugs
- fix: pop on a non-array fails on AOT; str.chr rejects codepoints past u32; JIT pop is checked
- Merge remote-tracking branch 'origin/agent/opencode/CRUSH-369' into HEAD
- fix(vm): parallel_map keeps fatal worker faults fatal; FastVM restores the try's stack height
- fix(vm): DOM/AI handler failure is CapFailed, allowlist applies, FastVM calls the DOM handler
- Merge remote-tracking branch 'origin/main' into agent/altair/CRUSH-survey-bugs
- fix(python): lower_binop above the test module; drop an == false in a test
- Merge pull request #415 from nixpt/agent/opencode/CRUSH-358
- Merge pull request #411 from nixpt/agent/altair/CRUSH-unused-deps
- Merge pull request #414 from nixpt/agent/opencode/CRUSH-390
- style: rustfmt this PR's files
- style: rustfmt this PR's files
- style: rustfmt this PR's files
- merge: agent/opencode/CRUSH-390 (repo-wide fmt + clippy) into CRUSH-survey-bugs
- Merge branch 'agent/opencode/CRUSH-390' into agent/opencode/CRUSH-392
- Merge branch 'agent/opencode/CRUSH-390' into agent/opencode/CRUSH-362
- fix(vm): method calls on maps invoke stored functions (CRUSH-362, GitHub issue #362)
- Merge branch 'agent/opencode/CRUSH-369' into agent/opencode/CRUSH-378
- Merge branch 'agent/opencode/CRUSH-390' into agent/opencode/CRUSH-378
- chore(tickets): renumber DOM fail-closed ticket to CRUSH-395 (CRUSH-393 double-allocated across concurrent agents)
- fix(vm): DOM opcodes fail closed and propagate handler errors (CRUSH-393, GitHub issue #378)
- test(installer): diagnose never_downgrades_unless_pinned failure with the update log (flaked once in CI, run 43167615132; unreproducible locally)
- fix(casm): binary CASM round-trips functions via named encoding (CRUSH-392, GitHub issue #372)
- chore(tickets): renumber CRUSH-367 regex.match ticket to CRUSH-394 (ID collision, CI uniqueness gate)
- chore(tickets): renumber CRUSH-369 try/catch ticket to CRUSH-393 (ID collision, CI uniqueness gate)
- Merge branch 'agent/opencode/CRUSH-390' into agent/opencode/CRUSH-369
- Merge branch 'agent/opencode/CRUSH-390' into agent/opencode/CRUSH-370
- merge: resolve agent/opencode/CRUSH-390 (repo-wide fmt + clippy -D warnings)
- fix(vm): make VM faults catchable by try/catch (CRUSH-369)
- feat(stdlib): array pop method form, str.ord/str.chr (CRUSH-391, GitHub issue #370)
- merge: resolve agent/opencode/CRUSH-390 (repo-wide fmt + clippy -D warnings)
- merge: resolve agent/opencode/CRUSH-390 (repo-wide fmt + clippy -D warnings)
- Merge branch 'agent/opencode/CRUSH-390' into agent/opencode/CRUSH-363
- Merge branch 'agent/opencode/CRUSH-390' into agent/opencode/CRUSH-358
- Merge branch 'agent/opencode/CRUSH-390' into agent/opencode/CRUSH-367
- style: make cargo fmt --check and clippy -D warnings pass (CRUSH-390)
- fix(parser): allow calling a subscript expression (CRUSH-363)
- fix(polyglot): parse multiple declared outputs on lang blocks (CRUSH-358)
- fix(parser): allow keywords as field names after a dot (CRUSH-367)
- fix(vm): drop peek_n, unused since the ADD..MOD guard went
- style(sdk): rustfmt the str.split parity test
- fix(sdk): str.split with an empty delimiter splits into characters, like the VM
- fix(vm): portable VM refuses a non-number in bit and math opcodes
- fix(rust): lower &=, |=, ^=, <<= and >>= like the other compound assignments
- fix(python): lower every augmented operator the plain form lowers
- fix(js): lower >>>= instead of panicking in the swc lowering
- chore(deps): remove 43 unused dependency entries from 27 manifests



- C API: per-thread last error (`crush_vm_last_error` no longer shares one buffer across threads); panics no longer abort the host (entry points catch them and return an error with "internal panic"; the output mutex tolerates poisoning).
- JIT: a panic inside the runtime helper (for example from a capability) is reported as an "internal panic in a JIT runtime helper" error result instead of aborting the process.
- **Behaviour change** — fix(frontend,vm,aot): dotted member calls on maps and non-literal
  receivers now lower uniformly to `call_member`, without consulting unrelated `struct` methods
  (#559). Four visible changes follow:
  - `m.push(..)`, `m.arr_get(..)`, `m.arr_set(..)` and the other array member names on a **map**
    now do map field lookup only (calling a function stored under that key, or failing with
    ``map has no member `<name>` ``). Before, without an unrelated struct declaring that method,
    they lowered to `cap_call` and either gave `expected array, got map` or indexed the map.
    Function form (`arr_get(m, k)`, `arr_set(m, k, v)`) and subscripts (`m[k]`) still index maps.
  - Pure array receiver ops (`push`, `append`, `pop`, `arr_get`, `arr_set`, `arr_slice`) on
    parameters and non-literal bindings now dispatch through `call_member`'s built-in fallback
    and are no longer gated by `Quotas::allowed_caps` (`docs/design/object-model.md` §9.6.4,
    follow-up #590). Literal bindings still lower to `cap_call` and remain gated.
  - `xs.parallel_map(f)` and `n.make_range(m)` in receiver form on a parameter or non-literal
    binding used to run through `cap_call`. They now refuse loudly (with the hint
    `parallel_map(xs, f)` for `xs.parallel_map(f)`); write `parallel_map(xs, f)` and
    `make_range(n, m)` instead.
  - AOT (Rust and C backends): the refusal for `m.arr_get(..)` / `m.arr_set(..)` on a map moved
    from compile time to runtime (stderr + exit 1), since array built-in member calls compile
    through the runtime array-receiver fallback.

- **Behaviour change** — fix(vm): a granted capability that refuses or fails (`CapFailed`) is
  fatal and is no longer caught by `try`/`catch`, on the scheduler, PortableVm and FastVM (ruling 5,
  #427, #464). This reverses #369: a script that caught `fs.read` of a missing file, an fs-sandbox
  refusal or a bad option now aborts with `<cap>: <message>`. Check first instead
  (`if fs.exists(p) { … }`). A `CapFailed` inside a `parallel_map` worker is now `ParallelFatal`.
  A call's own `timeout_ms` firing (`tcp.recv`, `tcp.accept`, `net.*`) is not a refusal: it is the
  new catchable `CapTimedOut`, with the same text as before (`tcp.recv: timed out after 150 ms`),
  so #507/#508 scripts keep working; a worker's timeout is the catchable `Parallel`. The VM's
  wall budget (`CapTimeout`) stays fatal. Host caps raise it with the new
  `HostCapError::TimedOut { timeout_ms, message }`. FastVM used to push a failing capability's
  error text as the call's value and carry on; it now stops with `FastError::CapFailed`, or raises
  the catchable `FastError::CapTimedOut`, with the same text as the other engines. `CapArity`
  stays catchable. JIT and AOT capability errors are unchanged by this entry.

- fix(aot): escape names and strings written into AOT-generated source (#561). The AOT-to-Rust
  generator interpolated map-literal field names and local names into the generated Rust string
  literals without escaping, so a key like `{"a\"b": 1}` broke out of the literal and injected
  code into the compiled binary — which runs with no capability gate. All Rust-generator name and
  string sites now route through a shared `rust_str_escape`. The AOT-to-C generator was already
  injection-safe but used `escape_default`, which renders non-ASCII as Rust's `\u{..}` (invalid C);
  C sites now use a valid-C octal `c_str_escape`, and the crush-aotc `/* … */` comment path uses a
  `c_comment_sanitize` that neutralises a `*/` terminator. Interpreter execution (`crush-run`) was
  never affected. New tests round-trip hostile map keys (`"`, `\`, `{`, `}`, newline, non-ASCII)
  through the AOT backends and compare against the interpreter.

- fix(visibility): a module that is really under no package root takes the package of the path
  it was found through (#552). A module reached through a symlink inside a `-L` directory or
  package root that points outside every root (`lib/vendor -> ../outside`) fell into the root
  package: its private functions were callable from the root package with no `W-VIS01`, and
  `--deny-legacy-visibility` passed a legacy module there. It is now in the package of the root
  that resolved the import, and reports exactly like the same files in a real directory. A file
  that is inside a root keeps the package of where it really is, as before, on every route. If
  two packages each hold a link to one file under no root, it takes the package of the first
  import that loads it (source order, depth first). Only `main` since V1 (#519) was affected; no
  release has the check.
- `crush-pkg new --lib` writes `pub fn greet` in `src/lib.crush` (visibility stage 2, #520), with a
  comment saying what `pub` does. A new library is no longer a legacy module (no `pub`: everything
  public): it passes `crush-pkg build --deny-legacy-visibility`, and its scaffolded test compiles
  with no `N-VIS01` note. Existing packages are not touched.
- A type annotation can now name a container: `Array`, `List`, `Set` and `Map` are accepted
  wherever a type is, with an `Any` element type (only these capitalised names: lowercase `array`,
  `list`, `set`, `map` are still "Unknown type"), so
  `cells: Array` in a struct field, a parameter or a `let` compiles instead of "Unknown type:
  Array" (#504). They are checked like the scalar names are: by the compiler, for `let` and call
  arguments (`fn f(x: Array)` refuses `f(5)`); engines never check annotations, and struct field
  types are not checked at construction. A declared struct or trait with one of these names keeps its
  old result, so no existing program changes meaning. `Array<Int>`, `Map<String, Int>` and `[Int]` are
  still not syntax, but the parse error now says that container element types have no annotation
  syntax yet and to write the bare name (it used to be a plain parse error such as `Expected } but found <`); any other `Name<...>` says type arguments have no annotation syntax. `Tuple`,
  `Vector` have no bare spelling. The kind table needs no format change: a bare container field
  is `{"Array":"Any"}` etc., a shape COSM already has.
- **Behaviour change:** `import` inside `fn main` is now refused, like in any other function:
  `` `import` inside `fn main`: imports go at the top level of a file `` (with the file, line and
  column). It was accepted by accident: a file's top-level statements are merged into `main`, so the
  placement check skipped `main` and could not tell the two apart. The same now holds for an
  imported module's `fn main` (its `main` is ignored, so the import used to vanish unseen) and for
  any other function of a module (it got the generic "not resolved" text). Migration: move the
  import to the top of the file (#535).
- fix(vm): an explicit `arr_get(a, i)` call on the scheduler VM and PortableVm now behaves like
  `a[i]` (#446). A negative index counts from the end (`arr_get([1, 2, 3], -1)` is `3`; it was
  `null`). Out of range raises `array index out of range: 9 (len 3)` (it was `null`). A non-Int
  index raises `array index must be int, got str` (it read slot 0, so `arr_get(a, "x")` was
  `a[0]`). Both errors are catchable. The capability and the `ARR_GET` opcode now share one
  helper on both engines. `arr_get` on a map is unchanged.
- fix(fastvm): an out-of-range index read on FastVM now raises the same error as the scheduler VM
  and PortableVm instead of returning `null` (#445). `a[5]` on a 3-element array, `"abc"[9]`
  and `a[-4]` raise `array index out of range: 5 (len 3)` (and so on); a non-Int index
  (`a["x"]`, `a[1.5]`) raises `array index must be int, got str`; indexing something that is
  not an array, map or string (`5[0]`) raises `type error: expected array, map, or string, got
  int`. FastVM's explicit `arr_get(a, i)` takes the same path. Each error is catchable with
  `try`/`catch` on FastVM as on the VMs. An out-of-range or non-Int FastVM *write* (`a[5] = 1`)
  now raises the same catchable errors with the same text; it used to be an uncatchable
  `Execution error: array index out of range: …` / `Type mismatch`. A FastVM program that read
  past the end and got `null` now stops with an error (or enters its `catch`). JIT and AOT are
  unchanged.
- **Format:** owner ids, COSM `0.2.0` (V3b, #522). A kind may record the package that declares
  it (`package`, and with it `module`), and the COSM module records the package of each function
  outside the root package (`fn_packages`). **When:** only when a program uses code from another
  package. A program of one package, however many files and imported modules it has, is written
  byte for byte as before and runs on released runtimes. **What it needs:** a compiled artifact
  with owners needs a runtime that reads COSM `0.2.0`. Released 0.11.x refuses it: CVM1 by name
  (`unknown kind-table format 2`), CASM JSON with a serde unknown-field error. Source programs are
  unaffected. Owner ids are `pkg:<name>` or `dir:<label>` (a directory's last component, never a
  local path); one rule refuses anything else on read, on write and in `validate`
  (`cosm::invalid_owner_id`). Function ownership lives in COSM, not CASM, because CASM's own gate
  takes any `1.x`. Recorded only; member visibility (#525) will enforce it. `--emit cast` of a
  program that imports a module with `struct` / `impl` / `trait` now shows `module` and
  `module_prefix` in those declarations' meta, as functions already showed `module`.
- fix(visibility): `target/` is left out of the directory gate only at a package root, and a
  root entry's gate scope is explained (#545 follow-up). The walk skipped every directory named
  `target` at any depth, while `import target.x` resolves, so a legacy module in `src/target/`
  passed the package check of `crush-pkg build --deny-legacy-visibility` (the compile gate still
  caught it once another package used it). Now only `crush-pkg` leaves a `target/` out, and
  only the one at the package root when the entry is there (the build output);
  `crushc --list-exports [--deny-legacy-visibility] DIR` walks a `target/` like any directory.
  A package or directory with legacy modules under a `target/` now fails the gate where it
  passed before. The scope of the package check is unchanged and follows the resolver: with the
  entry at the package root every directory there is importable and gated (`benches/`,
  `scripts/`, `vendor/**`; only `tests/`, `examples/` and `target/` are left out). The error
  now says so and names the way to narrow it: move the sources to `src/`.
- fix(visibility): the directory gate follows symlinked directories (#545 review). `crushc
  --list-exports [--deny-legacy-visibility] DIR` and the package check of `crush-pkg build
  --deny-legacy-visibility` skipped a symlinked directory, while `import a.b` goes through one,
  so a legacy module behind a link was importable and not gated. The walk now follows the link.
  Each directory is walked once by its canonical path: a link loop ends, and a directory two
  paths reach is listed once. Hidden directories stay skipped (no import can name one; pass it
  as the path to list it), and so does `target/`. A package or directory that links to legacy
  modules now fails the gate where it passed before. For a package whose entry is at its root,
  `tests/` and `examples/` are left out of the walk itself (API:
  `visibility_check::surfaces_skipping`), so a link inside them cannot hide a source directory,
  and a link into them from outside is gated. A read error names the directory that failed.
- Visibility, the gate for stage 2 (V1.5, #539). `crushc --check --deny-legacy-visibility` fails
  (exit 1) while an exported function relies on the legacy rule: `W-VIS01` becomes an error, and a
  module with no `pub` whose functions another package uses is one `E-VIS01` error naming every
  function used (in place of its `N-VIS01` note). It sees function uses only (kinds are global
  until #523). `crushc --list-exports FILE|DIR` lists each module's `pub` and private names, or
  "legacy: no pub, everything public"; with the flag every importable legacy module there fails,
  kinds included (a file with top-level statements, or with nothing besides `main`, is exempt; a
  library with a demo `main` is not). Use both on a library: the compile gate on its users, the
  directory gate on its own directory. `crush-pkg build --deny-legacy-visibility` does both for a
  package: a library gate over its sources, entry included (an application does not need it, and
  one that runs it must mark its importable modules, entry included); concatenation with
  dependencies fails. crush-pkg builds and test compiles now print `W-VIS01` / `N-VIS01` /
  `W-VIS02` on stderr (nothing new fails without the flag). Without the flag, crushc's output is
  unchanged. API: `ImportOptions::deny_legacy_visibility`, `import_system::E_VIS01`,
  `visibility_check::{ModuleSurface, module_surface, surfaces, render_surface}`,
  `compile::visibility_diagnostics`, `BuildOutput::visibility`,
  `PackageBuilder::deny_legacy_visibility`; `BuildOutput` and `ImportOptions` struct literals need
  `..`.
- fix(web): a crush-web session granted `fs` no longer aborts with `RuntimeError: unreachable`
  (#534). The in-memory filesystem (`MemFs`, since 0.11.0) stamped modification times with
  `SystemTime::now()`, which panics on `wasm32-unknown-unknown`, and it did so while the
  registry was built, so every `fs`-granted browser run died before its first instruction.
  `MemFs` now takes its clock from the host: `MemFs::with_clock` /
  `HostCapsBuilder::fs_memory_with_clock`, and crush-web passes the browser's `Date.now()`, so
  `fs.stat` reports real times there. Native behaviour is unchanged (`fs_memory()` still uses
  the system clock). The crush-web headless-Chromium job now runs an `fs`-granted session.
- fix: `crush update` no longer reads an install as "installed: none" when running `crush --version` fails once with "text file busy" (ETXTBSY). The version probe retries a few times (about 100 ms in all) before giving up, and an exec error other than "not found" is reported on stderr when `CRUSH_UPDATE_DEBUG` is set. Output and exit codes are unchanged. The updater's tests also write their fake binaries to a temp name and rename them into place (#517).
- fix: a failing host cap's error shows the cap name once. `VmError::CapFailed` displays as
  `{cap}: {message}` and most caps also start their message with their own name, so users saw
  `tcp.recv: tcp.recv: timed out after 500 ms`. Where `CapFailed` is built (the scheduler VM and
  PortableVm cap dispatch, and the shared `ai_native.*` / `dom_native.*` dispatch FastVM calls)
  one leading `"{cap}: "` or `"{cap} "` is now stripped, through `VmError::cap_failed`. Only the
  exact cap name is stripped, once, case-sensitively. Caps keep their own prefix when called
  directly through `HostCap::call()`. Error kinds and codes are unchanged. A program that
  catches a failing cap sees the same change in the caught value's text
  (`error(tcp.recv: timed out after 500 ms)`), so a script that matched the doubled text must
  be updated (#514).
- Module visibility, stage 1 (V1, #519). `pub` is recorded on `fn`, `async fn`, `struct` and
  `trait` (`pub struct` / `pub trait` used to fail with `Undefined variable: pub`); `pub` stays a
  contextual identifier. Every file belongs to a package (the longest of: the entry's directory,
  each crush-pkg package root, each `-L` / `CRUSH_PATH` directory). A cross-package use of a
  function that is not `pub` (`q.f(…)`, `q.f`, `import a { f }`) is the warning `W-VIS01`; a module
  with no `pub` anywhere stays all-public and gets one `N-VIS01` note when another package uses it;
  `pub fn __x` is `W-VIS02`. Warnings go to stderr; programs compile and run exactly as before.
  `crushc --deny-warnings` fails on `W-VIS01` / `W-VIS02`, never on a note. Kinds are recorded
  only (per-module kinds are #523). tree-sitter-crush parses `pub struct`.
  API: `DiagnosticSeverity` gains `Note` and is now `#[non_exhaustive]` (treat an unknown level
  as a note); `ImportOptions` gains `home_package`, so struct literals need
  `..Default::default()`.
- **Behaviour change:** `str.starts_with` and `str.ends_with` now return Bool (`true`/`false`) on
  every engine, as `str.contains` already did. They returned Int `1`/`0`, so
  `str.starts_with("ab", "a") == true` was silently false and `print` showed `1`. Code that
  compares the result with `1`/`0` or does arithmetic on it must change to use the Bool
  (`if str.starts_with(...)` is unaffected). Fixed in the shared method kernel used by the
  scheduler VM, PortableVm and AOT; FastVM and the JIT already returned Bool (#511).
- COSM has a version rule (F7, #521). A kind table may carry `cosm_version`; a runtime loads the
  same major and a minor no greater than its own and refuses a newer one by name. Member objects
  are now must-understand like the rest of COSM: an unknown key on a member is a load error
  instead of being silently dropped. CVM1 gains kind-table format 2 for modules that need a
  newer COSM. Nothing is stamped yet, so every program is written byte for byte as before.
- fix: the same `struct` or `trait` name declared in two different files of one program (two
  imported modules, or a module and the importer) is now a compile error naming both files
  (`E-IM01`). It used to compile, and the later declaration silently replaced the earlier one, so
  the first module's code failed at run time (#515). A redeclaration inside one file is unchanged.
- `net.*` HTTP verbs take an optional trailing `opts` map, `{ timeout_ms: N }`. A request
  that outlives its own `timeout_ms` fails with a catchable error (`… timed out after N ms`);
  the VM wall budget still applies and stays uncatchable. `net.http_request` now returns
  `{status, reason, headers, body}`: `headers` maps lower-cased response header names to
  values (repeats joined with `, `). Existing calls and fields are unchanged (#508).

## [0.11.2] - 2026-11-07

- Merge pull request #410 from nixpt/agent/altair/CRUSH-372-374-followups
- test(python): chained comparisons on the CLI route; close CRUSH-372/373/374
- Merge pull request #409 from nixpt/agent/altair/CRUSH-block-apostrophe-ticket
- Merge pull request #408 from nixpt/agent/altair/CRUSH-374
- Merge pull request #407 from nixpt/agent/altair/CRUSH-377
- Merge pull request #406 from nixpt/agent/altair/CRUSH-373
- Merge pull request #405 from nixpt/agent/altair/CRUSH-372
- planning: file CRUSH-385, comment quotes break the polyglot block scanner
- test(python): avoid an apostrophe in the chained-compare corpus comment (CRUSH-372)
- Merge pull request #404 from nixpt/agent/altair/CRUSH-maya-audit-tickets
- fix(python): run finally exactly once, or refuse (CRUSH-374)
- fix(frontend): check and, or and ** on the CLI route (CRUSH-377)
- test: format the float round-trip test (CRUSH-373)
- fix(cast): keep float literals exact when reading JSON (CRUSH-373)
- fix(python): keep every link of a chained comparison (CRUSH-372)
- planning: file the Maya audit tickets (CRUSH-372..384)



## [0.11.1] - 2026-11-01

- Merge pull request #403 from nixpt/fix/cargo-lock-zandbox
- fix(build): add zandbox to Cargo.lock for buckets' new dependency



## [0.11.0] - 2026-11-01

- Merge pull request #396 from nixpt/agent/claude/CRUSH-206
- Merge origin/main into agent/claude/CRUSH-206 (union-resolve CHANGELOG/.dejavue)
- Merge pull request #392 from nixpt/agent/opencode/CRUSH-221
- Merge origin/main into agent/opencode/CRUSH-221 (union-resolve CHANGELOG/.dejavue)
- Merge pull request #400 from nixpt/agent/claude/CRUSH-229
- Merge origin/main into agent/claude/CRUSH-229 (union-resolve CHANGELOG/.dejavue)
- Merge pull request #399 from nixpt/agent/opencode/CRUSH-240
- Merge origin/main into agent/opencode/CRUSH-240 (union-resolve CHANGELOG/.dejavue)
- Merge pull request #397 from nixpt/agent/opencode/CRUSH-239
- Merge origin/main into agent/opencode/CRUSH-239 (keep both #391 and #397 tests)
- Merge pull request #391 from nixpt/agent/opencode/CRUSH-241
- Merge origin/main into agent/opencode/CRUSH-241 (union-resolve CHANGELOG/.dejavue)
- Merge pull request #402 from nixpt/agent/claude/CRUSH-186
- Merge origin/main into agent/claude/CRUSH-186 (combine with #398's process.exec map)
- Merge pull request #398 from nixpt/agent/opencode/CRUSH-242
- fix(vm): wall deadline uses checked_add so a huge limit can't panic
- fix: no wall-clock deadline on wasm32 (Instant::now panics there) (CRUSH-186)
- test(crush-web): host-cap failure is reported as <cap>: <message> (CRUSH-241)
- fix: bound the whole run by max_wall_time_ms; string + is not output (CRUSH-186)
- fix(crush-aot): one float-to-text rule across VM, Rust AOT and C AOT (CRUSH-229)
- docs(CRUSH-240): ticket resolution and changelog
- feat(sdk): fs.stat, fs.is_file, fs.append and an fs.find type filter (CRUSH-240)
- test(sdk): pin fs.stat, fs.is_file, fs.append and fs.find -type (CRUSH-240)
- docs(planning): CRUSH-242 in review — resolution, changelog, dejavue decision
- feat(sdk): process.exec returns a result map (CRUSH-242)
- feat: io.read_line() returns null at EOF so blank lines and end of input differ (CRUSH-239)
- fix(crush-python): import as `crush`; validate_cast verdict; run_casm raises (CRUSH-206)
- feat(tree-sitter-crush): float_literal accepts decimal exponents (CRUSH-221)
- fix(crush-frontend): lex decimal exponents in float literals (CRUSH-221)
- feat: io.eprint, --stats-gated run summary, <cap>: <message> for failing capabilities (CRUSH-241)
- Merge pull request #383 from nixpt/agent/nova/CRUSH-370-invariant-runtime
- Merge origin/main into CRUSH-370 (resolve crushc.rs with #380's capability check)
- Merge pull request #384 from nixpt/agent/nova/CRUSH-371-ai-docs-honesty
- Merge pull request #382 from nixpt/agent/nova/CRUSH-369-annotation-warnings
- Merge pull request #381 from nixpt/agent/nova/CRUSH-368-codebase-flag
- Merge pull request #380 from nixpt/agent/nova/gh-258-crushc-capabilities
- Merge pull request #379 from nixpt/agent/nova/CRUSH-234-ai-fail-closed
- Merge pull request #376 from nixpt/agent/nova/gh-375-semantic-match-stack
- fix(sdk): build the --codebase catalog entry without the wall clock
- test(crush-pkg): casm::Manifest initializer uses Default for the new field
- test: drop stray partial test file (duplicate of crushc_invariant_runtime.rs)
- docs: AI-native status honesty, remove dead ai_runtime and cson_desugar
- fix(crushc): remove --invariant-runtime, which called a capability that does not exist
- feat(sdk): annotation warnings in crushc and crush-run, crushc --deny-warnings
- feat(sdk): crush-run --codebase / crush-repl --codebase serve codebase.* over source files
- fix(crushc): enforce @capabilities and keep the declaration in the artifact
- fix(vm): AI ops fail closed when ungranted instead of returning null
- fix(frontend): ai_semantic_match() from source declares stack_args



- fix(crush-python): the module imports as `crush` (pyproject `module-name`); `validate_cast` returns False instead of raising; `run_casm` raises on runtime faults; CI smoke-tests the wheel import (CRUSH-206)
- Float literals take a decimal exponent: `1e10`, `1.5E10`, `1e-7`, `2.5e+3` lex as one Float (CRUSH-221). A malformed exponent (`1e`, `1e+`, `1.5e`, `1.e5`) is now an "invalid number literal" error, not a parse error or a field access. The `--emit ast` view renders large floats (`1e20`) as float literals instead of an out-of-range integer.
- fix(crush-aot): C AOT printed an exact tie at the last shortest float digit half-to-even (`1000000000000000.2`), the VM half-up (`...0.3`); float-to-text is now one shared function (`crush_vm::float_text`) embedded by Rust AOT, with a VM/Rust/C differential test (CRUSH-229)
- feat(sdk): `fs.stat` (type, size, modified), `fs.is_file`, `fs.append`, and a
  `find -type` filter on `fs.find`, behind `--fs` / `--fs-root` (CRUSH-240)
- feat: `io.read_line()` capability (CRUSH-239). Like `io.read()` but returns `null` at end of input, so a blank line (`""`) and EOF are distinguishable: `while line != null { ... line = io.read_line() }` no longer stops at the first blank line of piped input. Implemented once in `crush_vm::io_read` and wired into the scheduler, PortableVm (including the pause/resume host contract and crush-web), the AOT Rust, AOT C and `crush-aotc` backends. `io.read()` is unchanged (`""` at EOF), so existing scripts keep working; grant `io.read_line` with `--cap io.read_line` where caps are explicit.
- feat: `io.eprint(...)` writes to stderr (same concatenation + newline as `io.print`), on the scheduler, PortableVm and both AOT backends (`crush-aotc` refuses it with a named error); `crush-run` streams it to the real stderr, and `VmResult::stderr` / `PortableVm::take_stderr` carry it (CRUSH-241, #370)
- fix: `crush-run run` no longer prints `[steps=N, stack=M]` on every run; pass `--stats` or set `CRUSH_DEBUG` to get it back (CRUSH-241, closes #386)
- fix: a registered capability that fails reads `<cap>: <message>` (new `VmError::CapFailed`), not `unknown capability: <cap>: <message>` (CRUSH-241, #370)
- fix: string `+` no longer counts against the output quota (a >1 MiB string built with `+` used to fail with `output quota exceeded` while `str.concat` was unlimited); a size limit for both is the memory quota, CRUSH-235 (CRUSH-186)
- fix: `max_wall_time_ms` bounds the whole run: the scheduler and `PortableVm` check the clock every 1024 instructions (`wall-clock quota exceeded`), and a blocking `process.exec` gets the remaining time and is killed on expiry (CRUSH-186)
- **Behaviour change (scripting, CRUSH-242):** `process.exec(cmd, args)` returns a map
  `{exit_code, stdout, stderr}` instead of a JSON string — drop the `json.parse(...)`
  wrapper and read `r.exit_code` / `r.stdout` / `r.stderr` directly (use `json.stringify(r)`
  if you want JSON back). A command that can't start (missing, not executable) is no
  longer a run-ending error: the result carries `exit_code: -1` with the OS reason on
  `stderr`. Map bracket access `r["exit_code"]` still errors everywhere — CRUSH-217.

## [0.10.0] - 2026-10-31

- Merge pull request #377 from nixpt/agent/satya/CRUSH-squeeze-roots
- feat(crush-pkg): PackageBuilder::resolve, dependencies without a compile
- feat(crush-pkg): PackageBuilder::quiet and write_output_to for front ends
- feat(crush-pkg): import through the package, standard layout scaffolds (CRUSH-367)
- Merge pull request #374 from nixpt/agent/satya/CRUSH-365
- Merge remote-tracking branch 'origin/main' into agent/satya/CRUSH-365
- Merge pull request #373 from nixpt/agent/nova/CRUSH-filetypes
- Merge pull request #366 from nixpt/agent/satya/CRUSH-110
- docs(dejavue): record the one-extension-per-format decision (#365)
- docs(formats): link the exo-light golden.casm rename (nixpt/exo-light#12)
- Merge remote-tracking branch 'origin/main' into agent/satya/CRUSH-110
- Merge pull request #364 from nixpt/agent/nova/CRUSH-351
- Merge pull request #361 from nixpt/agent/nova/CRUSH-348-350
- Merge pull request #360 from nixpt/agent/nixp/tickets-345-347
- docs(changelog): file-format unification and migration notes (#365)
- feat(formats): docs/FILE-FORMATS.md and deterministic CVM1 output
- feat(formats): one rule for CLI inputs and outputs; CAST usable from the CLIs
- feat(formats): crush-pkg build writes .cvm1 and real CASM JSON .casm
- fix(contrib): .cvms comments are ; and #, not // (CRUSH-366)
- docs(contrib): fix Linguist sentence (CRUSH-366)
- docs(contrib): tighten the Linguist note (CRUSH-366)
- feat(installer): opt-in --desktop-integration for MIME + magic; editor kits, docs (CRUSH-366)
- feat(contrib): MIME package, magic rules and tree-sitter queries for Crush file types (CRUSH-366)
- feat(formats): CVM1 assembly carries its capabilities as .cap lines
- feat(formats): one CAST_VERSION (0.1.0) written by every producer
- Merge remote-tracking branch 'origin/agent/nova/CRUSH-351' into agent/satya/CRUSH-365
- feat(crush-pkg): `new --cli` pins facet v0.2.0
- docs: import system as implemented; CRUSH-110 in review
- test(sdk): two-file import tests through the binaries (CRUSH-110)
- feat(sdk): -L / CRUSH_PATH import search path on the CLIs (CRUSH-110)
- feat(frontend): resolve Crush imports at compile time (CRUSH-110)
- feat(crush-pkg): crush-pkg new --cli scaffolds a facet command-line program
- feat(crush-pkg): git dependencies in capsule.toml with a capsule.lock and a local cache
- docs(changelog): crush-pkg run / sys.exit / dep lint fixes (CRUSH-348/349/350)
- fix(crush-pkg): run builds path deps, sys.exit sets the exit status, dep lint counts called functions
- docs(planning): fix the 345/347/348 repros, mint CRUSH-350
- docs(planning): mint CRUSH-348/349 (crush-pkg runner integration from the facet path-dep test)
- docs(planning): mint CRUSH-345/346/347 (Crush language captures from facet)
- Merge pull request #356 from nixpt/agent/satya/CRUSH-344
- Merge pull request #357 from nixpt/agent/vega/c-ffi-test-race
- fix(crush-lang-c): stop compiling sdk.rs twice in tests (FFI test race)
- feat(crush-installer): crush update self-updater from GitHub release binaries (CRUSH-344)
- Merge pull request #355 from nixpt/agent/vega/artifacts-crush-web-lock
- fix(release): refresh crush-web's lock before its --locked wasm build



- `crush-pkg` imports through the package (CRUSH-367). A package whose entry has a top-level
  `import` builds in **import mode**: `src/` is a search root and each dependency (path or git),
  plus the package itself, is importable by its name (`import facet { facet_run }` loads facet's
  entry file; `import facet.env` loads `env.crush` beside it; `my-lib` imports as `my_lib`) — no
  source concatenation. Packages without `import` keep the old concatenation. New in the
  frontend: `ImportOptions::packages` / `ImportPackage` (named package roots, checked before the
  search path). New in the library: `PackageBuilder::build_file` / `import_options`,
  `builder::uses_imports` / `import_name`, `manifest::scaffold_lib_package`. **Scaffold change:**
  `crush-pkg new` writes the standard layout (`src/main.crush`, `tests/*.crush` with a sample
  test, `.gitignore` with `target/`); `new --lib` is new; `new --cli` now puts the program in
  `src/main.crush` and uses `import facet { facet_run }`.

- File formats unified (#365, `docs/FILE-FORMATS.md`). **Migration:** `crushc --emit casm` now
  writes CASM JSON (`<stem>.casm`); the CVM1 assembly it used to print is `--emit cvms`
  (`<stem>.cvms`, with `.cap` lines so a program that prints round-trips through
  `crush-compile`/`crush-run`). Artifact emits (`vm`/`casm`/`cvms`/`cast`) write `<stem>.<ext>`
  beside the input, `--emit ast` prints, `-o -` is stdout. New `--emit cast` (CAST JSON; `-o
  x.castb` for CBOR), CAST inputs for `crushc`/`crush-run` (`.cast.json`, `.cast`, `.castb`),
  and `crushc cast validate|pack|unpack|format|diff` / `crush cast …`. `crush-pkg build` writes
  `target/<name>.cvm1` and a loadable `target/<name>.casm`. `CAST_VERSION` is `0.1.0`, written
  by every producer (the parser wrote `1.0.0`; 20 bench fixtures failed the gate). `.casm.json`
  and a text `.casm` still load for one release, with a note; `.cvm` and `.sno` stay aliases.
  `--emit types` is now an explicit not-implemented error (#371); `.casmb` can't hold a program
  with functions yet, so crushc refuses to write one (#372). CVM1 output is byte-deterministic.
- `crush-pkg` (CRUSH-348/349/350): `run` now builds and runs the same combined program as a bare
  `crush-pkg` (path dependencies visible); `sys.exit(n)` ends `crush-pkg` with status `n` and keeps
  output printed before it (no `E-RUN` banner; real runtime errors keep it); the unused-dependency
  note no longer fires for a dependency whose functions the entry calls.
- `crush-pkg` git dependencies (CRUSH-351): `[[dependencies]]` takes `git = URL` plus one of
  `tag` / `rev` / `branch`; fetched with the `git` CLI into `$CRUSH_PKG_CACHE`
  (default `~/.cache/crush-pkg`), pinned to a commit in `capsule.lock`, `--offline` uses the
  lock and cache only. See `crates/crush-pkg/MANIFEST.md`.
- `crush-pkg new NAME --cli` (CRUSH-352): scaffolds a facet-based command-line program that runs
  out of the box (`--facet-path DIR` for a local facet checkout).
- `crush update` / `crush-installer update` (CRUSH-344): update a tarball or installer install from
  the GitHub release binaries — SHA256SUMS-verified before extraction, all-or-nothing rename swap,
  `--check` (exit 10 = update available), `--version` pin, `--dir`, refuses cargo-managed installs
  unless `--force`. x86_64 Linux only.

## [0.9.0] - 2026-10-31

- Merge pull request #281 from nixpt/agent/vega/1.0-criteria
- docs(planning): R1 done (#348 merged); scoreboard recounted
- Merge remote-tracking branch 'origin/main' into vega-281-update
- Merge pull request #353 from nixpt/agent/vega/crush-errors-bucketspike
- Merge pull request #350 from nixpt/agent/vega/CRUSH-166-exec-lang-callbacks
- Merge pull request #354 from nixpt/agent/satya/CRUSH-165
- Merge pull request #351 from nixpt/agent/nova/CRUSH-164
- Merge remote-tracking branch 'origin/main' into agent/vega/crush-errors-bucketspike
- Merge pull request #352 from nixpt/agent/vega/remove-top-level-stdlib
- Merge pull request #349 from nixpt/agent/vega/docs-refresh-0.9
- Merge pull request #348 from nixpt/agent/vega/no-accidental-1.0
- feat(crush-vm): tamper-evident CVM1 execution transcript (CRUSH-165)
- refactor(crush-errors): drop exosphere-only error modules and version boundaries; remove crush-bucketspike
- chore: remove the top-level stdlib/ (unused transpiled-module experiment)
- feat(crush-vm): wildcard + expiry entries in Quotas::allowed_caps (CRUSH-164)
- docs(planning): migration re-check covers nanovm, casm, crush-cast
- docs(design): EXEC_LANG callbacks design note (CRUSH-166); re-check exosphere migration
- Merge remote-tracking branch 'origin/main' into agent/vega/docs-refresh-0.9
- docs: refresh README, CLAUDE.md/AGENTS.md, .dejavue and .jagent for 0.9
- Merge pull request #347 from nixpt/agent/nixp/unicode-support
- docs(planning): re-score the 1.0 criteria against main 2026-10-31; split CRUSH-75
- Merge remote-tracking branch 'origin/main' into agent/vega/1.0-criteria-rescore
- fix(release): no accidental 1.0 — a breaking change on 0.x bumps minor
- feat(tree-sitter): slices and hex/binary integer literals
- Merge origin/main into unicode-support (CHANGELOG: keep both; .dejavue union files)
- Merge pull request #290 from nixpt/agent/cursor/CRUSH-zorro-44-design
- Merge pull request #346 from nixpt/agent/nova/CRUSH-342
- Merge pull request #345 from nixpt/agent/buffy/shell-walkers-completion
- feat(slices): bracket slices desugar to seq.slice — string slicing + [::step] syntax
- docs(CRUSH-342): ticket lists crush-gui as shipped
- Merge origin/main into agent/nova/CRUSH-342; ship crush-gui in release tarball
- Merge pull request #344 from nixpt/agent/nova/CRUSH-319
- fix(ci): artifacts smoke test - crush-run has no --version
- Merge pull request #277 from pranix/bro/fix-bash-vars-255
- Merge pull request #291 from nixpt/agent/cursor/CRUSH-286-ticket-ids
- docs(CRUSH-310): record what CI runs and the workspace link failure
- ci(release): pre-release per tag with prebuilt artifacts; PR CI checks release instead of building (CRUSH-342)
- Merge pull request #342 from nixpt/agent/nixp/CRUSH-207
- feat(walkers): glob options, file tests and a merge-sorted glob walk (CRUSH-310)
- Merge origin/main (#334) into CRUSH-207 (.dejavue union files)
- Merge pull request #334 from nixpt/agent/buffy/shell-walkers-completion
- ci(gui): keep crush-gui out of the default and --workspace builds; add a Test (gui) job
- Merge origin/main into fix-bash-vars-255
- fix(xtask): ticket-id next also counts local branches; allowlist matches main (CRUSH-286)
- feat(gui): crush-gui - grant-gated ui.* API and arniko desktop backend (CRUSH-319)
- Merge remote-tracking branch 'origin/main' into agent/vega/CRUSH-286-update
- Merge origin/main into CRUSH-207 (CHANGELOG: keep both; .dejavue union files)
- Merge origin/main into shell-walkers-completion
- Merge pull request #343 from nixpt/agent/nova/CRUSH-318
- fix(walkers): refuse multi-column `wc` on a `< file`, whose padding is version-dependent
- Merge pull request #337 from nixpt/agent/nixp/CRUSH-zorro-8
- Merge pull request #335 from nixpt/agent/nixp/CRUSH-203
- docs(CRUSH-311): record builtin-only pipelines as the decision, and what it covers
- feat(walkers): run pipelines, redirections and a builtin command set in-VM (CRUSH-311)
- Merge pull request #341 from nixpt/agent/nova/CRUSH-317
- Merge #337 (with #335, #334, #341, #340, main) into CRUSH-318
- Merge #335 (with #341, #340, #334, main) into CRUSH-zorro-8 (CHANGELOG: keep both)
- Merge #341 (with #340, main) and #334 into CRUSH-203 (CHANGELOG: keep both)
- local base: #341 + #334 (not pushed)
- Merge pull request #340 from nixpt/agent/nova/CRUSH-264
- Merge #340 (with main, incl. #336/#338/#339) into CRUSH-317
- fix(tree-sitter): track the frontend's syntax, and check the corpus in CI (CRUSH-207)
- Merge origin/main (incl. #336, #338, #339) into CRUSH-264 (CHANGELOG: keep both)
- Merge pull request #338 from nixpt/agent/nova/CRUSH-315
- Merge pull request #339 from nixpt/agent/satya/planning-survey
- Merge pull request #336 from nixpt/agent/nova/CRUSH-316
- feat(sdk): wire crush-net in as tcp.* capabilities behind --tcp / --tcp-listen
- feat(debugger): crush debug FILE / crush-debug, grant flags, NDJSON mode (CRUSH-317)
- feat(sdk): net on by default, http.* renamed loudly, document time.now unit (CRUSH-264)
- docs(planning): add SURVEY-2026-10-31 — what changed, judgment calls, unverified items
- docs: fix verified drift in crate counts, version, internal links; point docs/tasks at the board
- refactor(crush-net): depend on crush-vm not crush-lang-sdk; rename caps net.* -> tcp.*; split register into client/listen/io groups
- docs(planning): bring indexes in line with ticket statuses and v0.8.0
- docs(CRUSH-310): point the pipelines follow-up at CRUSH-311
- docs(planning): renumber colliding CRUSH-266 / CRUSH-271 tickets to CRUSH-340 / CRUSH-341
- docs(planning): set ticket statuses from merge evidence; normalise spellings
- fix(diagnostics): one JSON schema and one record per error across crushc and crush-run (CRUSH-315)
- fix(js): a JS/TS dialect comes from the real extension; unknown ones refused (CRUSH-zorro-8)
- fix(crush-lint): report real parser/semantic diagnostics, never a guessed syntax error (CRUSH-316)
- fix(walkers): lower a node or refuse it loudly, never fabricate null/empty (CRUSH-203)
- Merge remote-tracking branch 'origin/main' into agent/buffy/shell-walkers-completion
- feat(walkers): glob every path component, not just the last (CRUSH-310)
- docs: bring the Bash/Zsh walker rows up to date, and file the process/fs-write decision
- Merge pull request #325 from nixpt/agent/nixp/CRUSH-299
- Merge pull request #326 from nixpt/agent/nixp/CRUSH-300
- Merge #326 (with main, incl. #322/#327) into CRUSH-299; combine walk_run's error handling
- Merge origin/main into CRUSH-300 (CHANGELOG: keep both)
- Merge pull request #327 from nixpt/agent/buffy/shell-walkers-completion
- Merge pull request #328 from nixpt/agent/nixp/CRUSH-301
- fix(sdk): kill spawned tasks when the run ends; --task states its process grant (CRUSH-182)
- Merge remote-tracking branch 'origin/main' into agent/buffy/shell-walkers-completion
- feat(walkers): pathname expansion over fs.exists/fs.list (CRUSH-310)
- fix(capi): report runtime errors, route io.print to stdout (CRUSH-205)
- Merge pull request #322 from nixpt/agent/buffy/shell-walkers-completion
- Merge pull request #324 from nixpt/agent/nixp/CRUSH-298
- fix(cli): crush-walk-run keeps output before a runtime error and exits non-zero (CRUSH-184)
- Merge pull request #323 from nixpt/agent/nixp/CRUSH-297
- Merge pull request #321 from nixpt/agent/nixp/CRUSH-296
- docs(walkers): point printf-float divergence at the renumbered ticket
- Merge #323 (with #321 and main) into CRUSH-298 (CHANGELOG: keep both)
- Merge remote-tracking branch 'origin/agent/buffy/shell-walkers-completion' into agent/buffy/shell-walkers-completion
- feat(walkers): glob patterns in ${x/pat/rep} and printf float conversions (CRUSH-294)
- fix(sdk): deterministic CASM function layout (CRUSH-188)
- planning: renumber the shell-walkers ticket CRUSH-298 -> CRUSH-310
- Merge #321 (CRUSH-296, with main) into CRUSH-297 (CHANGELOG: keep both)
- Merge origin/main into CRUSH-296 (CHANGELOG: keep both)
- planning: CRUSH-298 inside the renumbered ticket, too
- planning: renumber the shell-walkers ticket CRUSH-294 -> CRUSH-298
- Merge pull request #319 from nixpt/agent/nixp/CRUSH-294
- fix(go-walker): no silent drops — lower or loudly reject (CRUSH-198)
- Merge pull request #318 from nixpt/agent/nixp/CRUSH-213
- Merge pull request #317 from nixpt/agent/nixp/CRUSH-215
- feat(walkers): lower [[ ]], arrays, ${…} operators, case globs, printf formats, read for bash/zsh (CRUSH-294)
- Merge #318 (CRUSH-213, with #317) into CRUSH-294
- Merge #317 (CRUSH-215) into CRUSH-213; restore the JIT's fcmp helper
- Merge origin/main into CRUSH-215 (keep both CHANGELOG entries and both new tests)
- fix(sdk): stdlib caps reject negative lengths and bound allocations (CRUSH-181)
- Merge pull request #316 from nixpt/agent/nixp/CRUSH-295
- Merge pull request #320 from nixpt/agent/vega/publish-keep-going
- ci(publish): keep going past a crate crates.io refuses; list them all
- fix(jit): frame stride is the program's largest local count (CRUSH-295, GitHub #273)
- fix(vm): FastVM/JIT print heap values, not the arena ref (CRUSH-294, GitHub #267)
- fix(vm,jit): division/remainder edge cases fail loudly on every engine (CRUSH-213)
- fix(vm,jit): one canonical equality — strings/arrays/maps compare by value (CRUSH-215)
- docs: get ticket numbers with ticket-id next (CRUSH-286)
- test(xtask): gate duplicate ticket IDs in CI
- feat(xtask): ticket-id allocator and shared unique ticket-ID check
- docs(design): COSM method dispatch rule for receivers (CRUSH-zorro-44)
- docs(planning): draft Crush 1.0 release criteria (CRUSH-275)
- Fix #255: restore Crush var access in @bash blocks via $name/${name} scan



- **Source-level string slices (and full `xs[start:stop:step]` syntax) via the
  shared `seq.slice` capability:** the parser desugared bracket slices to the
  array-only `arr_slice`, so `s[0:5]` on a string errored at runtime with
  "expected array, got str" on every engine, even though the capability layer
  (`slice_indices` in `seq.rs`) had always been char-based for strings and
  arrays, and both AOT backends already lowered `seq.slice` for strings.
  Bracket slices now lower to `seq.slice` (target, start, stop, step with
  `null = from-the-edge`), which also unlocks Python's full slice syntax —
  `xs[:]`, `xs[::2]`, `xs[::-1]`, `xs[a::b]` were unparsable outright
  (`::` lexes as one DoubleColon token, the Rust path separator). Slicing stays
  Unicode-scalar-safe end to end: `u[::-1]` on `"日本語🎉!"` keeps the
  4-byte emoji intact on the PortableVm, scheduler, both AOT backends and the
  cross-engine conformance corpus (`examples/crush/unicode_slice_test.crush`).
  Regression guards: `crush-lang-sdk` `string_slice_test` (char boundaries,
  no scalar splitting, step-form slot order), `crush-frontend` compiler tests
  (string targets reach `seq.slice`; the step lands in the step slot).

- **Every tag now has a GitHub pre-release with prebuilt artifacts (CRUSH-342):**
  `release.yml` dispatches the new `artifacts.yml`, which builds the tag and
  attaches `crush-<ver>-x86_64-unknown-linux-gnu.tar.gz` (the CLIs),
  `crush-web-<ver>-pkg.tar.gz` (browser wasm package) and `SHA256SUMS`;
  `cargo binstall crush-lang-sdk` / `crush-pkg` use it. Pre-1.0 releases are
  marked pre-release and not latest. PR CI runs `cargo check --release` instead
  of the full release build (which still runs on `main`).

- **`tree-sitter-crush` tracks the frontend again, and CI now checks it
  (CRUSH-207):** the grammar parsed **1 of 51** `examples/crush/*.crush` without
  ERROR nodes. The comment rule knew only `#`, so a file opening with `//` died
  at line 1; assignment accepted only `a.b = c`; there were no return types,
  string escapes, logical operators, object/struct literals, `@`-annotations or
  `semantic_switch`. All of those are now handled — **49 of 51** parse clean.
  A new `crates/tree-sitter-crush/tests/grammar_examples.rs` parses the corpus
  and the crate's fixtures on every `cargo test`, failing on ERROR nodes with a
  `KNOWN_BAD` allowlist that may only shrink (it runs in the existing `test-rest`
  CI job; the grammar corpus still needs the tree-sitter CLI). Note for
  consumers: the `field_assignment` node is now `assignment` (it covers
  identifier/index targets too), and regenerating `parser.c` needs tree-sitter
  CLI ≥ 0.25.

- **Raw TCP/TLS sockets as `tcp.*` capabilities, behind their own grants
  (CRUSH-318):** `crush-net` is now wired into `crush-lang-sdk` (cargo features
  `tcp`, `tcp-tls`, on by default; grants are never on by default). `crush-run
  --tcp` grants outbound client sockets (`tcp.connect`, `tcp.tls_wrap`,
  `tcp.send`/`recv`/`close`/`ping`); `crush-run --tcp-listen` is a separate,
  stronger grant for being a server (`tcp.listen`, `tcp.accept`, plus
  send/recv/close/ping on the connections they return, but not `tcp.connect`).
  `--net` stays HTTP-client-only and grants neither. The caps were renamed
  from `net.*` to `tcp.*` so the `net` family can never cover them, and
  `crush-net` now depends on `crush-vm` instead of `crush-lang-sdk` (the old
  edge was a cycle). Also fixed in `crush-net`: `tcp.send`/`recv`/`close` did
  not work on a `tcp.tls_wrap`ped connection, `tls_wrap` could hand out an id
  that collided with a later plain connection, and `tcp.accept` held the
  shared state lock while blocking.

- **JS/TS dialect handling: unknown extensions are refused, `cts` is TypeScript
  (CRUSH-zorro-8):** `JsLowering::for_ext` treated every unrecognised extension
  as plain JS, so a `.ts` file reached as `.tmp` (or a typo like `typescript`)
  parsed TypeScript as ES. It now accepts exactly
  `js mjs cjs jsx ts tsx mts cts` and refuses anything else, naming the set;
  `cts` is TypeScript; and `SubprocessWalker` names its temp file
  `walker_N.<ext>` so a walked `.ts` keeps its dialect.

- **Stub walkers no longer produce empty programs (CRUSH-203):** the Zig walker
  matched the wrong tree-sitter node names (`IntegerLiteral` vs the real
  `integer`/`float`/`string`/`boolean`, `BinaryExpr` vs `binary_expression`, …),
  so every literal silently became `null` and every program printed nothing; the
  names and wrappers are fixed and unhandled nodes now error with the node kind
  and position. Dart and Java (which returned an empty program / panicked with a
  bare `unreachable!`) fail with "not implemented". The Wasm walker no longer
  drops every non-`call` operator or lowers `fd_write` to an arg-less
  `io.print`; it errors loudly. `crush-walk-run` reads a `.wasm` file as bytes.
  The Nepali walker's false "native Nepali keywords" comment is corrected.

- **`crush-gui`: Crush programs can draw a window (CRUSH-319, phase 1):** a new
  crate with a grant-gated `ui.*` capability API and a desktop backend on
  [arniko](https://crates.io/crates/arniko) 0.3.1 (from crates.io; it is not in
  `crush-lang-sdk`'s default build, since arniko pulls Stylo/vello/winit). A
  program renders HTML with `ui.render(markup)` and *pulls* events in a loop with
  a blocking `ui.next_event()` (a map `{kind, id, value, key}`: `click`, `input`,
  `submit`, `key`, `close`), like `io.read` - no callbacks into the VM. Component
  helpers: `ui.button/input/card/alert/badge/escape`. Run with
  `crush-gui run app.crush --ui` or `crush gui run app.crush --ui`; `--ui` is
  the grant (a program using `ui.*` without it is refused before it runs, naming
  the flag; no other flag grants it), and `crush-run` now points such a program
  at `crush gui`. `crush-installer` installs `crush-gui` when it is built. Tests
  run the examples (`examples/gui/`) headlessly against a real bliss DOM. The
  desktop window itself has not been run on a screen. Design:
  `docs/design/ui-api.md`; the terminal (tui-easy) and browser backends are
  follow-ups behind the same `UiBackend` seam.

- **`crush debug FILE` / `crush-debug`: the debugger is runnable (CRUSH-317):**
  `crush-debugger` had breakpoints, step/next/finish, watchpoints and
  grant-gated inspection but no front end that compiled Crush source, so it could
  only debug hand-written CASM. `crush debug prog.crush --step --inspect` now
  compiles through `crush run`'s pipeline and opens the REPL; `break FILE:LINE`
  resolves in the *source's* lines (the compiler's source map, which used to be
  the generated assembly's), `print total` / `print p.x` / `watch total` /
  `locals` use variable names, `step`/`next` go by source line, and stops show
  the line. Debugging grants nothing by default: `--step` to run and step,
  `--inspect=redacted` / `--inspect` to see values; a refused command names the
  flag. `--message-format json` emits the `DebugEvent`s as NDJSON for an editor or
  agent. `crush-installer` now installs `crush` and `crush-debug`. Fixes found on
  the way: hashing a closure that captures itself (`let f = |n| f(n - 1)`)
  overflowed the stack under `--inspect=redacted`, and `BreakpointSet::remove`
  used `IndexMap::remove`, now a deprecation error under `-D warnings`.

- **`net` on by default, `http.*` refused with its replacement, `time.now` unit
  documented (CRUSH-264):** `crush-lang-sdk`'s `default` features now include
  `net`, so `crush-run --net` grants `net.http_get/post/put/delete/request` out of
  the box (still refused up front without `--net`); `db` stays opt-in
  (`--features db`) and `crush-run caps` says so. exosphere's `http.get/…` have no
  alias: a program calling one is refused before it runs with `http.get was
  renamed to net.http_get (grant it with --net)` (`effects::RENAMED_CAPS`, shared
  by every runner that preflights). `time.now` is seconds, `time.now_ms`
  milliseconds (exosphere's `time.now` was ms) — now stated in `crush-run caps`,
  the SDK README and MIGRATION-INVENTORY. `examples/crush/httpclient.crush` uses
  `net.http_get` and `str.format` and compiles. Embedders that don't want the
  HTTP client: `default-features = false`.

- **Consistent `--message-format json` diagnostics across `crushc` and `crush-run`
  (CRUSH-315):** the same broken program now yields the same NDJSON records
  from both. `crush-run` used to flatten every compile failure to `E-IO` with no
  position; it now emits `E-PP0n` (syntax, with line/col) and `E-TP01`
  (semantic), exactly as `crushc` does. Semantic errors carry line/col for
  undefined variables/functions and type errors (the analyzer now reads the
  AST locations, and the parser stamps `Var`/`Call`/`BinaryOp`/statement
  locations at the construct instead of the token after it). A runtime error's
  text is now in `message` (`E-RT05` used to leave it empty and put it in
  `hint`); a program needing an ungranted capability is reported as `E-CAPS`
  (hint: the grant flag) instead of `E-IO`. `file` is filled on every
  `crushc`/`crush-run` record. The wire struct is defined once, in
  `crush-diagnostics` (`Diagnostic`); `crush_lang_sdk::theme::JsonDiagnostic` is
  an alias, and its `parse_error` / `runtime_error` constructors moved to the
  `JsonDiagnosticExt` trait. New in `crush-frontend`: `ParseErrors`,
  `SemanticError` (typed `anyhow` payloads, `Display` unchanged).

- **`crush-walk-run` keeps output before a runtime error and exits non-zero
  (CRUSH-184):** it buffered the first run's output and replaced it with
  `Error: …` on failure, and returned `Ok`, so a failing script exited 0 and
  everything printed before the error was lost. It now streams the first run's
  output (so nothing is lost) and fails with a non-zero exit. `crush-run` (and
  `crush run`, which delegates to it) already streamed and exited non-zero.

- **C API reports runtime errors and routes `io.print` to stdout (CRUSH-205):**
  `crush_vm_run_casm` treated any `Ok(FastYield)` as success, so a program that
  raised a runtime error (a stack underflow, a bad jump, an unsupported
  capability) returned `0` with `last_error` null; it now returns `-2` with a
  message for a run that did not finish, and clears `last_error` on success.
  The bare FastVM has no capabilities, so the embedded `cap_call io.print` went
  nowhere and `examples/embed.c` printed nothing — `run_casm` now runs with a
  stdout `io.print` capability, so the example prints `42`.

- **Spawned tasks no longer outlive the VM (CRUSH-182):** `TaskState` now
  implements `Drop`, killing and reaping every still-running task when the
  capability registry is dropped at the end of a run — a spawned `sleep 333`
  no longer survives `crush-run`. `--task` spawns host processes, so its help
  text now says plainly that it grants `process/spawn`.

- **Deterministic CASM function layout (CRUSH-188):** `crushc --emit casm` laid
  the functions out into the code buffer by iterating a `HashMap`, so the same
  source compiled to different CASM (and different label numbering) from run to
  run — bad for reproducible builds and the AOT build cache. Functions are now
  emitted in name order.

- **Go walker: no more silent drops (CRUSH-198):** the walker matched
  `short_variable_declaration`, but tree-sitter-go emits `short_var_declaration`,
  so `a := 7` was dropped and `a` read as uninitialised; `var`, assignment,
  `++`/`--`, `for` (all shapes), bare blocks and `if`/`for` initializers were
  silently dropped too, and unknown expressions became `null`. All are lowered
  now, and any construct the walker does not support (`switch`, `defer`, a
  two-variable range, a multi-value `return`, unknown expressions) is a loud
  error instead of a silent drop. The README feature table matches reality.

- **Stdlib caps no longer panic or abort the host on bad arguments
  (CRUSH-181):** `str.repeat`, `str.pad_left`/`pad_right` and
  `collections.chunk` cast negative lengths to `usize` (wrapping to a huge
  value → "capacity overflow" / OOM abort); `conv.parse_int` panicked on a
  radix outside 2..=36; `buffer.alloc` and `str.repeat` could request an
  unbounded allocation. All now give a runtime error, and every
  allocation-growing cap (`str.repeat`/`pad_*`/`join`, `buffer.alloc`) is
  bounded by a fixed 64 MiB limit.

- **FastVM/JIT print heap values, not the arena ref (CRUSH-294, GitHub #267):**
  `io.print` of an array, map or struct printed the arena index (`@259`) on
  FastVM and the JIT and finished successfully, while every other engine
  printed the value. `runtime_value_to_text` (the `io.print` formatter both
  fast engines use) resolved a ref only for strings; it now renders every heap
  kind exactly like the VM's `Display` (`[a, b]`, `{k: v}`, `Vector[…]`, …).
  Covered by an all-engine print test (`stdout_parity::heap_values_print_…`).

- **Division edge cases fail loudly on every engine (CRUSH-213):**
  `i64::MIN / -1` (and `% -1`) panicked in the interpreter and FastVM and
  SIGFPE'd on AOT C; the JIT trapped (SIGILL/SIGFPE) on a zero divisor and
  silently returned `inf` for `1.0 / 0.0`. The interpreter and FastVM now use
  `checked_div`/`checked_rem` (→ `arithmetic overflow`), and the JIT guards
  the divisor before `sdiv`/`srem`/`fdiv`, reporting `division by zero` /
  `arithmetic overflow` like the other engines. AOT already did the right
  thing. All six engines agree (verified by
  `backend_agreement::division_edge_cases_agree_across_every_engine`).

- **FastVM/JIT `==`/`!=` for strings, arrays, maps, bools and null
  (CRUSH-215):** both fast engines reported `false` for every non-numeric
  `==` — so `"ab" == "ab"` was `false` and `"ab" != "ab"` was `false` too
  (FastVM), and the JIT compared strings by their NaN-boxed bits so string
  `==` was always `false` and `!=` always `true`. A single canonical equality
  (`crush_vm::value::runtime_value_eq`) now backs FastVM (`Eq`/`Ne`) and the
  JIT (new `OP_CMP_EQUAL` runtime helper); it mirrors the interpreter's
  `Value::PartialEq`. All six engines now agree on `==`/`!=` for every shared
  value kind (verified by
  `backend_agreement::equality_agrees_across_every_engine`).

- **JIT: a function with more than 8 locals lost them across a call
  (CRUSH-295, GitHub #273):** the JIT addressed each frame with a fixed 8-slot
  stride and did not bounds-check local indices, so a caller using local 8+
  spilled into the callee's frame and had its locals overwritten — the run
  finished with wrong values while VM/FastVM/AOT were correct. The frame stride
  is now the program's largest local count, so frames cannot overlap (a frame
  that does not fit is refused → FastVM fallback).

## [0.8.0] - 2026-10-30

- Merge pull request #315 from nixpt/agent/vega/fs-backend
- Merge pull request #314 from nixpt/agent/vega/crush-web-deferred-lang
- fix(sdk): fs paths use has_root, so the in-memory fs works on wasm32
- feat(sdk,web): the --fs sandbox over a storage backend; an in-memory one for the browser
- fix(crush-web): serialize report maps as plain objects (lang.env)
- feat(crush-web): deferLang, so a page can run a @lang block asynchronously
- Merge pull request #313 from nixpt/agent/vega/312-lower-trim
- fix(polyglot): name an unlowered walker intrinsic by its source construct (#312)
- Merge remote-tracking branch 'origin/main' into agent/vega/312-lower-trim
- Merge pull request #311 from nixpt/agent/vega/crush-web-size
- fix(polyglot): a lowered block prints and fails as EXEC_LANG does (#312)
- docs(crush-web): JS marshaling is boa, not swc; feature sizes; build recipe; #312
- build(crush-web): strip debuginfo only, so wasm-bindgen keeps externref glue
- build(crush-web): drop swc and add a size-tuned release profile (9.79 -> 4.99 MB wasm)
- Merge pull request #310 from nixpt/agent/vega/257-builtin-values
- Merge pull request #309 from nixpt/agent/vega/256-for-var-methods
- Merge pull request #308 from nixpt/agent/vega/254-negative-slices
- Merge pull request #307 from nixpt/agent/vega/253-return-match
- Merge pull request #306 from nixpt/agent/vega/260-crushc-ctor
- fix(sema): a built-in used as a value names itself and its wrapper (#257)
- fix(compiler): method calls on a for loop variable (#256)
- fix(vm): negative slice bounds count from the end (#254)
- fix(parser): return match / new / async.… return their value (#253)
- fix(crushc): constructor calls of @kind(construct: …) Kinds compile (#260)
- Merge pull request #305 from nixpt/agent/vega/304-crush-pkg-run
- fix(pkg): crush-pkg runs Crush CLI programs — args, quotas, .cvm (#304)
- Merge pull request #303 from nixpt/agent/vega/302-fs-write-bytes
- fix(sdk): fs.write writes bytes and buffers raw (#302)
- Merge pull request #301 from nixpt/agent/muse/CRUSH-zorro-7
- Merge main into agent/muse/CRUSH-zorro-7 (resolve against merged boa PRs)
- Merge pull request #300 from nixpt/agent/muse/CRUSH-293-d3
- Merge main into agent/muse/CRUSH-293-d3 (resolve against merged boa PRs)
- Merge pull request #299 from nixpt/agent/muse/CRUSH-293
- Merge main into agent/muse/CRUSH-293 (resolve against merged boa PRs)
- Merge pull request #297 from nixpt/agent/muse/CRUSH-292
- Merge main into agent/muse/CRUSH-292 (resolve against merged boa PRs)
- Merge pull request #294 from nixpt/agent/muse/CRUSH-289
- Merge main into agent/muse/CRUSH-289 (resolve against merged boa PRs)
- Merge pull request #293 from nixpt/agent/muse/CRUSH-288
- Merge main into agent/muse/CRUSH-288 (resolve against merged boa PRs)
- Merge pull request #298 from nixpt/agent/muse/CRUSH-293-spread-probe
- Merge pull request #296 from nixpt/agent/muse/CRUSH-zorro-5-6-probe
- Merge pull request #295 from nixpt/agent/muse/CRUSH-290
- Merge pull request #292 from nixpt/agent/muse/CRUSH-286
- test(js): ctrl_finally is exact on boa — move it to BOA_FIXED (CRUSH-zorro-7)
- CRUSH-zorro-7: boa try/finally runs on every JS-level exit
- CRUSH-293 D3: call_value_apply opcode for value-callee spreads (boa)
- CRUSH-290 review: === is total — identity for instances, classes, functions
- CRUSH-293 (D2): spread arguments expand at known plain signatures
- CRUSH-293: scope spread call arguments for the boa walker (ticket)
- CRUSH-292: logical assignment (&&=, ||=, ??=) in the boa walker
- CRUSH-zorro-5/6 probe: boa bare blocks proven, labeled jumps pinned loud
- CRUSH-290: js.strict_eq capability for JS === / !== and switch case tests
- Merge pull request #289 from nixpt/agent/muse/CRUSH-281
- Merge pull request #288 from nixpt/agent/muse/CRUSH-284
- CRUSH-281 review: pending classes are scoped per statement list and binding
- CRUSH-290: file the === / !== never-compiles bug
- CRUSH-289: optional chaining in the boa walker
- CRUSH-288: new Map() / new Set() host constructors in the boa walker
- CRUSH-287: destructuring declarations in the boa walker
- CRUSH-284: drop unused variable in destructure
- CRUSH-284 review: destructuring defaults fire on absence, not explicit null
- Merge pull request #287 from nixpt/agent/kai/CRUSH-280-bench-fixtures-and-ticket-hygiene
- Merge pull request #284 from nixpt/agent/nixp/CRUSH-275
- CRUSH-281: new C() inside top-level functions sees module classes
- docs(planning): wheel CI ticket is CRUSH-285 (CRUSH-275 is #281's 1.0 criteria)
- docs(planning): load-of-program-function ticket is CRUSH-266a (a residue suffix; CRUSH-284 is #288's)
- CRUSH-284: destructuring parameters in the boa walker
- Merge pull request #286 from nixpt/agent/muse/CRUSH-280
- Merge pull request #285 from nixpt/agent/muse/CRUSH-277-s5
- docs(planning): load-of-program-function ticket is CRUSH-284 (CRUSH-283 is #285's print-hooks ticket)
- CRUSH-286 re-review: kind forgetting covers logical/nested/loop/closure assignment
- CRUSH-286 review 3: instance kind tracking forgets
- CRUSH-286 review 1+2+4: member-call shapes validated after lowering
- CRUSH-280: default/rest parameters on boa class members
- CRUSH-285 re-review: statics chain walk stops at first holder; member_call bail ahead of grant split
- docs(planning): load-of-program-function ticket is CRUSH-283 (CRUSH-281 is #285's)
- Merge origin/main into CRUSH-277-s5 (CRUSH-266 exported declarations)
- Merge remote-tracking branch 'origin/main' into agent/muse/CRUSH-277-s5
- CRUSH-285 review 7+8: walk-time refusals stay walk-time; loader validates opcodes
- CRUSH-285 review 6/6: class fields define, don't set; capture/branch guards
- CRUSH-285 review 5/6: optimizer sees writes inside new arguments
- CRUSH-285 review 3/6: statics are inherited, shared, and class-only
- CRUSH-285 review 4/6: a missing method is a refusal, not a granted capability
- CRUSH-285 review 2/6: block-bound instances call their own binding
- CRUSH-285 review 1/6: accessors run on the caller's own stack
- docs(planning): bench fixture ticket is CRUSH-282 (CRUSH-280 is #286's)
- docs(planning): ticket hygiene — zorro-40/41 done, CRUSH-275 collision, zorro-44 status
- test(bench): cast_compile fixtures re-recorded; CAST_FIXTURES_UPDATE mode (CRUSH-280)
- Merge pull request #283 from nixpt/agent/muse/CRUSH-266
- CRUSH-277 S5: super.m(), class fields, statics, corpus
- CRUSH-277 S4: accessors run on the COSM VMs
- CRUSH-277 S3: new, this and method calls end to end (boa)
- feat(casm,vm): prototype_chain kinds run on the COSM VMs (CRUSH-277 S2)
- test(sdk): a class field is the refused JS construct now (CRUSH-277 S1)
- feat(cast,frontend,js): COSM transport + boa class emission (CRUSH-277 S1)
- docs(planning): scope COSM K3 JS slice as CRUSH-277
- docs: record the wheel decision and file CRUSH-275 (wheel CI coverage)
- docs(crush-vm-py): document the ABI switch and the return_value contract
- test(crush-vm-py): add a wheel smoke test
- feat(crush-vm-py): surface VmResult.return_value from run_blob
- fix(crush-vm-py): build the wheel against the stable ABI
- test(js): boa exported function end-to-end; file CRUSH-276 blocker queue
- fix(crush-lang-js): boa lowering keeps exported function declarations (CRUSH-266)
- docs(planning): CRUSH-267 superseded by CRUSH-250 function values
- fix(crush-lang-js): keep exported declarations when lowering to CAST (CRUSH-266)



- **CASM/CVM1 versioning (CRUSH-277/278/280, CRUSH-285 review):** every
  program's CASM is now stamped with the current format version
  (CRUSH-278) — this applies to *all* programs, not only ones using
  classes. CVM1 gained the `LOAD_KIND` opcode (`0xCB`) and the blob
  loader now validates the code section at load time: a byte that
  isn't an opcode of the format is refused while loading
  (`unknown opcode … at code offset …`) instead of surfacing
  mid-execution. Blobs written by older versions still load.
- **JS classes (CRUSH-277, boa walker):** classes, `new`, `this`,
  methods, `extends`/`super`, accessors, class fields and statics run
  on the COSM prototype-chain VMs (scheduler + portable). Accessors
  execute as ordinary calls on the running thread (the CRUSH-285
  review): the caller's step/call-depth quotas and `try`/`catch`
  apply to them. Default and rest parameters work on constructors,
  methods and statics (CRUSH-280).

## [0.7.1] - 2026-10-20

- Merge pull request #282 from nixpt/agent/vega/fix-bump-aliased-deps
- fix(release): bump renamed workspace deps; refuse to tag on a stale member requirement



## [0.7.0] - 2026-10-20

- Merge pull request #280 from nixpt/agent/vega/ci-release-artifacts
- ci: upload release binaries as an artifact (14 days)
- Merge pull request #276 from nixpt/nixpt-patch-1
- Update README.md
- Merge pull request #263 from nixpt/agent/buffy/CRUSH-quickwins-11-35
- Merge pull request #272 from nixpt/agent/nixp/CRUSH-xps-13-method-contracts
- Merge main into agent/buffy/CRUSH-quickwins-11-35
- Merge pull request #274 from nixpt/agent/claude/CRUSH-272
- Merge commit 'refs/trial/main-now' into kai-s481-272
- Merge pull request #259 from nixpt/agent/vega/CRUSH-zorro-55-fastvm-jit-unassigned
- Merge pull request #275 from nixpt/agent/buffy/CRUSH-111
- docs(CRUSH-111): record the resolution, the two extra divergences, and the evidence
- feat(frontend): one builtin table shared by the checker and the compiler
- feat(aot): AotCompiler::cached_casm_path — ask whether a program is already compiled
- docs(tickets): point CRUSH-111's dispatch build dir at /build after clearing it
- docs(tickets): CRUSH-111 dispatch metadata + linted prompt pointer
- docs(tickets): mint CRUSH-271 for refused unary `+`/`~` from the Python/JS walkers
- feat(sdk): compile_lowered_script — a whole Python / JS script, exact or loud (CRUSH-272)
- docs(planning): fold the make_range entry-point drift into CRUSH-111
- docs(planning): CRUSH-272 inline lowering; file CRUSH-273 and CRUSH-274
- feat(crush-web): `polyglot: "lower"` run option and a `polyglot-python` feature (CRUSH-272)
- feat(sdk): lower @python / @javascript blocks into the program (PolyglotMode::Lower, CRUSH-272)
- build(crush-lang-python): build for wasm32 by taking crush-walker-core without tree-sitter
- docs(planning): correct CRUSH-35 table to runtime-verified rows (PR #263 review)
- docs(planning): close CRUSH-255 as superseded (crush-vm 0.6.0 is published) (#271)
- docs: correct README, examples/README and the CAST cookbook against 3ae0b4a (#264)
- build: dev container for GitHub Codespaces / Dev Containers (#262)
- feat(rust): share mapped method semantics across VM and AOT (CRUSH-xps-13)
- fix(crush-web): browser runs match crush-run: refuse before running, time/env grants, native guest errors (#270)
- feat(vm): embedder-supplied polyglot executor on the scheduler VM (CRUSH-271) (#269)
- perf(aot): Test (aot) 16 min to under 4.5 min: -O0 test builds, parallel harnesses, sharded CI, deterministic cached builds (#268)
- fix(vm): await on a non-handle returns the value, not null (#265)
- docs(tickets): close CRUSH-30 by scope ruling, mint CRUSH-30a residue ticket
- docs(quick-wins): CRUSH-11 repro re-verified, CRUSH-35 VISION.md table refreshed
- docs: CRUSH-zorro-55 resolution and decision record
- fix(aotc): crush-aotc fails a read of an unassigned local instead of reading 0 (CRUSH-zorro-55)
- fix(jit): JIT fails a read of an unassigned local, and a reused frame can't leak the last call's (CRUSH-zorro-55)
- fix(vm): FastVM fails a read of an unassigned local instead of reading null (CRUSH-zorro-55)
- refactor(casm): move the definite-assignment pass from crush-aot to casm
- feat(rust): shared typed Debug formatter for VM and Rust AOT (CRUSH-xps-9) (#252)
- fix(rust): typed literal Debug and macro formatting boundaries (CRUSH-xps-9) (#247)
- feat(rust): proven dynamic casts and bounded unsigned values (CRUSH-xps-8) (#246)
- fix(aot): refuse green tasks (spawn/yield/await) by name (#161) (#250)
- fix(aot): C backend compares maps and arrays by value, not identity (#249)
- fix(aot): fail a read of an unassigned local instead of reading null (CRUSH-zorro-54) (#248)
- feat(polyglot): explicit @lang block outputs (CRUSH-270) (#245)
- fix(rust): preserve literal integer casts and reject unproven conversions (#244)
- fix(js): refuse default parameters at walk time on the swc lowering (CRUSH-zorro-18) (#243)
- feat(js): default and rest parameters on function declarations (CRUSH-zorro-18) (#242)
- fix(python): detect free-variable reads inside comprehensions and nested scopes (#241)
- feat(js): `push` takes several values and returns the new length (CRUSH-250) (#240)
- docs(rust): spec and refine CRUSH-xps-8 through CRUSH-xps-13 (#237)
- feat(js): script variables captured by top-level functions; hoisted closures see later lets (CRUSH-250 step 4) (#236)
- feat(js): the builtin/method table; unbound calls and names fail at walk time (CRUSH-250 step 3) (#234)
- test(examples): fail loudly when an example stops compiling (#229)
- fix(frontend): pass method-call arguments to capabilities in order (CRUSH-235) (#238)
- fix(vm): member and Kind names are not capabilities (COSM K1.4 follow-up to #222) (#239)
- fix(rust): make flat value copies exact and reject unproven ownership (CRUSH-xps-7) (#233)
- fix(rust): preserve lexical binding identity (CRUSH-xps-6) (#224)
- test(rust): add SDK and AOT conformance gate (CRUSH-xps-5) (#220)
- feat(sdk): add walker-backed source compilation (#213)
- feat(js): the boa lowering with a scope pass, at parity on the harness (CRUSH-250 step 2) (#231)
- feat(js): boa_parser 0.22 and the js-boa / ts feature layout (CRUSH-250 step 1) (#228)
- feat: COSM K1.4 — Records, Kinds, member ops, CONSTRUCT and receivers on the VMs (CRUSH-zorro-43, closes CRUSH-zorro-37) (#222)
- planning: @lang blocks declare outputs explicitly, @python -> names (CRUSH-270, #230) (#232)
- planning: JS number model decided, option (a), Int promotes to Float on overflow (CRUSH-zorro-13) (#227)
- fix: fail loudly on declined AI statements instead of silent NOP (CRUSH-265) (#226)
- planning: close M1 correctness — CRUSH-1/7/13 done; file CRUSH-267/268 slicing follow-ups (#221)
- feat: COSM K1.3 — CASM and CVM1 carry the kind table; FastVM/JIT/AOT refuse it (CRUSH-zorro-42) (#219)
- docs(design): COSM — the Crush Object Semantic Model: objects lowered like code (Kinds; CRUSH-251) (#206)
- planning: Python .py gap tickets (CRUSH-zorro-28..36) (#201)
- planning: crush-ptx header bug (CRUSH-zorro-50) + gpu_map design (CRUSH-zorro-51) (#212)



- Rust mapped string and proven numeric methods now share pure kernels across
  VM, Rust AOT and native Linux C AOT. Integer pow/abs retain source widths and
  optimized-profile wrapping; f64 powi/powf are distinct. Prefix/suffix methods
  return Rust Bool without changing generic SDK predicate flags or math.pow's
  Float contract (CRUSH-xps-13).
- C AOT links a private Rust scalar/string support library with UTF-8 lengths,
  owned result/free pairs and panic containment. It refuses NUL/unproven input
  representations and generic string coercions without proof before building.
  Dynamic Debug's sequence bridge remains xps-9 work. Compiler/target/options
  and support source now participate in native artifact cache keys.
- AOT loader results preserve numeric-looking String values and non-finite
  Float kinds. Potential NUL root text results need a length-aware host ABI and
  are refused before generation; internal VM/Rust AOT NUL text remains supported.
- Async Rust functions are refused instead of eagerly running deferred Future
  bodies. Typed numeric method programs also refuse unproven arithmetic and
  wide integer ordering until exact source proofs exist.
- Non-finite constant float operations remain runtime operations, preserving
  infinity/NaN through the JSON-based compiler pipeline. Numeric method call
  arguments require canonical value proofs; f32, written/unknown/closure flows
  and unsupported unsigned result domains remain source-located refusals.

- Add the opt-in pure `rust.debug(value, descriptor)` stdcap with a single
  bounded kernel shared by SDK VM and Rust AOT. Validate descriptors and values,
  detect cyclic sequences, and enforce depth/item/output limits. C refuses
  dynamic Debug compilation until a shared bridge is available (CRUSH-xps-9).
- Rust Debug now supports proven immutable dynamic scalars and homogeneous
  sequences, retaining char/String/unit distinctions and owned formatter results.
  Unknown producers, mutable flows, unsupported control/call contracts and
  iterators remain explicit source refusals.
- Rust typed literal Debug now quotes/escapes strings and chars exactly, with
  bounded literal aggregate traversal. Dynamic Debug is refused pending the
  shared formatter (CRUSH-xps-9 slice 1).
- Rust formatting refuses potentially effectful repeated/reordered arguments,
  named argument materialization, and unsupported print/stderr routing. Empty
  and literal-only `format!` retain their owned String identity. Previously
  accepted dynamic Debug and newline-free/stderr macros now fail explicitly.
- Rust dynamic integer casts now use lexical numeric proofs and a shared CASM
  expansion with one operand evaluation. Proven lengths, bounded range indices,
  small u64 values and portable bounded usize conversions are supported;
  unproven producers are refused (CRUSH-xps-8 slice 2).
- Rust free-function calls evaluate arguments left to right and honor source
  functions that share builtin/helper names. Nested lowering errors retain one
  innermost source location.
- Rust casts of literal integers now preserve truncation and signedness for
  i8/i16/i32/i64/u8/u16/u32. Other casts fail with source locations pending
  numeric analysis; casts are no longer discarded. Signed minimum literals
  parse correctly, explicitly suffixed integer bounds are checked, and wide /
  pointer integer suffixes and f32 suffixes are rejected (CRUSH-xps-8 slice 1).

- Rust flat Vec/array clones now create independent sequences through the shared
  `seq.slice` operation. Fresh value arguments/reassignment and String clones
  with local `+=` have differential VM/AOT coverage (CRUSH-xps-7).
- Rust owned binding transfers, nested/unknown clones, escaping borrowed views,
  explicit references, owned captures, indexed writes, and unproven ownership
  adapters now fail with source locations. `pop`/`unwrap` are rejected pending
  Option semantics; valid Rust moves may require an explicit supported clone.

- Resolve Rust lexical locals to distinct storage names, preserving outer
  bindings across blocks, branches, loops, match arms, and closures. Binding
  metadata retains source identity; nested functions now fail explicitly until
  local item resolution is supported (CRUSH-xps-6).

- Add a shared Rust-source conformance audit for the SDK VM and both AOT
  backends, with rustc freshness checks, byte-exact output, ticket-linked
  exceptions, and source locations on Rust lowering errors (CRUSH-xps-5).

### Added

- `crush-lang-sdk::compile::compile_source(language_or_extension, source)`
  compiles enabled walker languages through the shared compiler into a CVM1
  program for `Runtime`. The default SDK features include `polyglot-rust`;
  `compile_rust_source` is a convenience wrapper over the same registry.

### Changed

- Rust move/async closures and unsupported closure parameter patterns now fail
  during lowering. Multi-statement or semicolon-ending blocks in value positions
  report their source location instead of dropping statements; function and
  closure bodies continue to lower their complete statement sequences.

### Fixed

- Walker assignment intrinsics and loop bindings pass semantic validation, and
  optimization preserves assignment targets and loop-carried values. Rust
  mapped methods use host-registered standard-library capabilities even when
  source bindings are named `array`, `str`, or `math`.

## [0.6.0] - 2026-10-15

- fix(publish): a crate with a versioned dev-dep waits on that crate's first publish (#218)
- fix(rust): typed closure parameters were dropped — a closure could capture the wrong x (silently) (#217)
- feat(frontend): Crush impl / trait / @kind(…) lowered to COSM (CRUSH-zorro-41) (#214)
- feat(cosm): crush-cosm crate — COSM schema, serde, validation, C3 (CRUSH-zorro-40) (#211)
- planning: CRUSH-zorro-3 — drop a reference to private zorro work (public crush-ast) (#216)
- planning: file Rust SDK correctness tickets (CRUSH-xps-10..12) (#215)
- docs: phase the Rust ↔ Crush pipeline (#204)
- feat(crush-pkg): add host-approved Rust plugins (#196)
- fix(python): keyword arguments are honoured or loud, never dropped (CRUSH-zorro-38) (#209)
- feat(vm,frontend): spawn a function value; parallel_map (CRUSH-251 step 5, #175) (#207)
- planning: COSM K1 tickets (CRUSH-zorro-40..44); zorro-40..49 reserved for COSM (#210)
- planning: CRUSH-zorro-37 (match ignores struct names), CRUSH-zorro-38 (Python drops kwargs) (#208)
- Merge pull request #205 from nixpt/agent/vega/CRUSH-251-step4b-js
- Merge remote-tracking branch 'origin/main' into agent/vega/CRUSH-251-step4b-js
- Merge pull request #203 from nixpt/agent/vega/CRUSH-251-step4a-python
- Merge remote-tracking branch 'origin/main' into agent/vega/CRUSH-251-step4a-python
- Merge pull request #202 from nixpt/agent/vega/CRUSH-251-step3-captures
- feat(js): let/const are block bindings; per-iteration for-let/of/in (CRUSH-251 step 4b)
- fix(python): comprehension loop variables get their own scope (CRUSH-251 step 4a)
- test(python): pin late binding of closures (CRUSH-251 step 4a)
- feat(python): lambdas, nested-def closures and nonlocal (CRUSH-251 step 4a)
- fix(frontend): a Crush `let` is a fresh binding each time it runs (CRUSH-251 step 3)
- test(js): update the parity harness lists after #197/#199/#194 (fixes CI walkers + aot) (#200)
- feat(vm,frontend): closures capture enclosing variables (CRUSH-251 step 3)
- planning: CRUSH-zorro-24 (call expressions on values), CRUSH-zorro-25 (crush-aotc silent op drop) (#195)
- test(js): update the parity harness lists after #197/#199/#194 (fixes CI walkers + aot)
- feat(vm,frontend): function values — MAKE_CLOSURE / CALL_VALUE (CRUSH-251 step 2) (#194)
- planning: CRUSH-251 closures design (slice 1) — agreed vega + foreman (#191)
- fix(js): JS runtime semantics — + ToString, && / || values, == coercion, console.log inspect (CRUSH-zorro-9, -22, -10) (#199)
- fix(js): make silently mis-lowered constructs fail loudly (CRUSH-zorro-23) (#197)
- test(js): JS/TS parity harness — feature corpus vs node, AOT exact-or-loud, TS twin (CRUSH-zorro-4) (#198)
- planning: JS/TS parity spike: baseline, parser decision (boa), 21 tickets (CRUSH-zorro-4..23, 26) (#193)
- Merge pull request #192 from nixpt/agent/vega/CRUSH-251-step1-unique-lambdas
- fix(frontend): inner bindings shadow outer lambda aliases (tombstones)
- fix(frontend): reassigning a lambda binding is a compile error until CRUSH-251 step 2
- fix(frontend): lift every lambda to a unique function; let bindings are scoped aliases (CRUSH-251 step 1)
- chore(crush-ptx): follow the workspace version; CRUSH-zorro-3 done (#190)
- feat(gpu): write a kernel in .crush and run it on the GPU (CRUSH-zorro-3) (#186)
- fix: JS / is true division; JS and Rust print numbers like node/rustc; AOT io.print prints every argument (#189)
- fix: task-local HALT; collections.* and native maps in deterministic insertion order (#188)
- feat: Rust and Crush interoperability MVP (CRUSH-266) (#187)
- Merge pull request #185 from nixpt/agent/vega/concurrency-decisions
- Merge remote-tracking branch 'origin/main' into agent/vega/concurrency-decisions
- Merge pull request #183 from nixpt/agent/vega/capsule-target-ticket
- Merge pull request #184 from nixpt/agent/vega/python-parity
- Merge pull request #182 from nixpt/agent/vega/portable-vm-spawn
- planning: record owner decisions on spawn HALT, #176 scope, #175 order, collections order
- test+planning: Python e2e parity corpus (VM exact, AOT exact-or-loud); decline CRUSH-47
- feat: Python repr printing; dict ops, ordered maps and string ops on AOT
- feat(vm): insertion-ordered maps (Value::Map is an IndexMap)
- feat(python): method calls on any value; fix array.pop leaving the array on the stack
- feat: `**` (math.power) and Python slicing (seq.slice) in every engine
- planning: file CRUSH-zorro-1 — crush AOT target for native Antarikshya capsules
- fix(portable-vm): real green tasks for spawn/yield/await, matching the scheduler (#161)
- Merge pull request #181 from nixpt/agent/vega/spawn-regression-tests
- test(crush-vm): regression tests for #177 — spawned-task output order and exit semantics
- Merge pull request #177 from pranix/bro/spawn-join-handles
- Merge pull request #173 from nixpt/agent/panini/CRUSH-202
- Merge remote-tracking branch 'origin/main' into agent/panini/CRUSH-202
- Merge pull request #180 from nixpt/agent/vega/js-walker-silent-bugs
- fix(walkers): JS switch/ternary/member-assign/console.log silently wrong; lazy conditionals in JS, Python, Rust (CRUSH-196)
- fix: address #177 review feedback
- Merge pull request #179 from nixpt/agent/vega/planning-rendered-views
- planning: archive the hand-written TASKS.md verbatim
- planning: TASKS.md/STATE.md become rendered views (jagent-ticket migrate)
- chore(planning): reviewed MILESTONES.caison (milestones/1) — MILE-16 (#178)
- fix: spawned tasks run to completion instead of being abandoned (#174)
- Merge remote-tracking branch 'origin/main' into agent/panini/CRUSH-202
- Merge pull request #172 from nixpt/agent/gorkhali/CRUSH-180
- Merge remote-tracking branch 'origin/main' into agent/panini/CRUSH-202
- Merge remote-tracking branch 'origin/main' into agent/gorkhali/CRUSH-180
- Merge pull request #171 from nixpt/agent/vega/planning-hygiene-stdlib
- Merge branch 'main' into agent/vega/planning-hygiene-stdlib
- docs(planning): CRUSH-202 result, decision, and captured follow-ups
- chore(bash-walker): CRUSH-202 drop a redundant cast (clippy)
- fix(walkers): CRUSH-202 bash/zsh lower correctly or fail loudly
- test(walkers): CRUSH-202 bash/zsh oracle corpus (red)
- docs(planning): CRUSH-180 result, decision, and a captured error-prefix issue
- fix(sdk): CRUSH-180 — fs sandbox: never follow a symlink out of --fs-root
- Fix debugger integration tests for invalid grant cases by avoiding stdin writes when the process exits during validation.
- planning: decide CRUSH-55 D-1/D-2 — close as ast ⊇ exo, retire exo runtimes
- planning: tick the TASKS issue about the duplicate CRUSH-108 ID
- planning: stdlib migration hygiene; file CRUSH-264/265
- Merge pull request #170 from nixpt/agent/vega/CRUSH-201-c-walker-loud
- fix(c-walker): fail loudly instead of silently wrong; printf, else, arrays, loops (CRUSH-201)



### Breaking changes

- `crush-vm::VmResult` now includes `return_value`; downstream Rust code that
  constructs this public struct with a full struct literal must provide the new
  field (or use `..Default::default()`). This changes the public Rust API and
  requires a major-version release under SemVer.

### Changed

- Rust walker inputs containing unsupported top-level items such as `use`
  declarations or structs now fail with diagnostics instead of compiling while
  silently ignoring those items.

## [0.5.0] - 2026-10-12

- Merge pull request #169 from nixpt/agent/vega/fix-main-dup-unparen
- fix(js-walker): drop duplicate unparen — main fails to compile after #164 + #167
- Merge pull request #167 from nixpt/agent/nixp/CRUSH-200
- Merge pull request #166 from nixpt/agent/vega/CRUSH-197-rust-walker
- Merge pull request #165 from nixpt/agent/vega/CRUSH-257-typed-locals
- Merge pull request #164 from nixpt/agent/vega/CRUSH-260-js-length-numbers
- fix(python): address CRUSH-200 review — overflow, map keys, range end
- Merge branch 'pr-168' into agent/nixp/CRUSH-200
- fix(js-walker): C-style for loops, do-while, comma sequences, multi-declarator var
- fix(rust-walker): println!/format! args, tail-expr returns, inclusive ranges; match/loop/vec! (CRUSH-197)
- fix(python): CRUSH-200 walker semantics + AOT vs CPython bench (CRUSH-262)
- feat(aot-c): sound CFG local-type inference; re-enable unboxed int64/double locals (CRUSH-257)
- planning: CRUSH-199 += array method calls, compile_cast vs walker helpers, JS number printing
- fix(js): `x.length` lowers to `len` on strings and arrays (CRUSH-260)
- Merge pull request #163 from nixpt/agent/vega/js-aot-compute-gap
- planning+bench: JS → AOT vs Node compute gap (CRUSH-257..261)
- Merge pull request #146 from pranix/bro/fix-inclusive-range
- Merge pull request #160 from nixpt/agent/vega/CRUSH-256-drop-ort
- Merge pull request #162 from nixpt/agent/vega/CRUSH-91-web-polyglot-grants
- Merge pull request #158 from nixpt/agent/vega/aot-value-text
- Merge pull request #159 from nixpt/agent/vega/CRUSH-256-gc-model-no-ort
- feat(crush-web): run @lang blocks through a host executor; capability grants (#91)
- build: drop ort (ONNX Runtime) from crush-vm and crush-lint (CRUSH-256)
- planning: CRUSH-256 — GC predictor without ONNX Runtime (generated rules / tract); ort out of crush-vm defaults
- fix(aot): arrays/objects as text match the VM; parity reports the outputs
- Merge pull request #157 from nixpt/agent/vega/parity-string-stress
- test(aot): drop stale string_stress KNOWN_DIVERGENCES (main is red)
- fix(frontend): repair test_lex_dotdoteq / test_lex_dotdot_still_works after the main merge
- Merge branch 'main' into bro/fix-inclusive-range
- Merge pull request #156 from nixpt/agent/vega/CRUSH-78-lambdas
- Merge pull request #155 from nixpt/agent/vega/CRUSH-137-struct-literals
- Merge pull request #154 from nixpt/agent/vega/CRUSH-148-aot-string-index
- Merge pull request #153 from nixpt/agent/vega/CRUSH-142-quotes-bytes
- Merge pull request #152 from nixpt/agent/vega/CRUSH-138-and-or-not
- Merge pull request #151 from nixpt/agent/vega/bozo-js-plan
- Merge pull request #150 from pranix/bro/fix-for-over-map-keys
- Merge pull request #149 from nixpt/agent/vega/CRUSH-143-match-arms
- Merge pull request #145 from pranix/bro/add-stress-tests
- Merge pull request #144 from pranix/bro/fix-hex-binary-literals
- test: move for-over-map e2e tests to crush-lang-sdk/tests
- test(vm): e2e tests for for-over-map iteration
- fix(frontend): lambdas `|x| => expr` parse and run; captures are compile errors (#78)
- test(frontend): parser + lexer tests for inclusive range
- test(frontend): lexer tests for hex/binary literals
- feat(frontend): struct literals `Name { field: expr }` (#137)
- fix(aot): string indexing s[i] returns the character, like the VM (#148)
- fix(frontend): single-quoted strings; clear error for b"..." bytes literals (#142)
- fix(frontend): annotation kebab names may contain and/or/not
- fix(frontend): `and` / `or` / `not` keywords (#138)
- fix(aot): map_keys codegen used RuntimeValue::Map; the AOT runtime variant is Object
- planning: CRUSH-255 — publish crush-vm 0.4.1 (shared HostCap trait for exo-light in surfer)
- planning: CRUSH-250..254 — browser JS on crush (Boa parser default, object model, real dom_native, python-dom, job queue)
- feat: map_keys opcode for for-over-map iteration (all backends)
- wip: map_keys opcode for for-over-map (CVM1, PortableVM, FastVM)
- test(aot): mark string_stress as known divergence (CRUSH-217)
- examples: add language stress tests (strings, arrays, maps, control flow, arithmetic)
- fix: match arms — void call underflow (#143) and lost assignments under the optimizer (#147)
- fix(frontend): support inclusive range 1..=5
- fix(frontend): support hex (0x) and binary (0b) integer literals
- Merge pull request #136 from nixpt/ccr-12236bee-uj4oar
- chore: ignore crush-web's own target dir
- feat(crush-web): browser runs get the stdlib, sys.args and sys.exit (CRUSH-244)
- Merge pull request #134 from nixpt/ccr-12236bee-uj4oar
- fix(sdk): net host caps handle HostCapError::Exit (all-features build)
- test(scripting): pin the bash side to LC_ALL=C so sort order doesn't depend on the host locale
- Merge remote-tracking branch 'origin/main' into agent/foreman/pr134-fix
- chore: renumber declared-capabilities ticket CRUSH-232 -> CRUSH-243 (CRUSH-232 landed as the casm_to_vm lowering ticket)
- Merge pull request #135 from nixpt/agent/panini/CRUSH-232
- feat(sdk): casm_to_vm lowers 33 more CASM ops; completeness test over every OpCode (CRUSH-232)
- feat(scripting): sys.args, sys.exit, streamed output; void host caps return null (CRUSH-183)
- Merge origin/main into ccr-12236bee-uj4oar
- test(aot): examples_parity skips interactive examples instead of reading its own stdin
- Merge pull request #133 from nixpt/agent/foreman/examples-stdin
- docs(agents): never run io.read examples with stdin open — blackjack_interactive hangs the session
- Merge pull request #132 from nixpt/agent/naka/CRUSH-231
- feat: programs declare capabilities; crush-run checks grants before running (CRUSH-232)
- Merge remote-tracking branch 'origin/main' into agent/naka/CRUSH-231
- ci: run every crate's tests; drop the dead 1.85 pin; add an MSRV job (CRUSH-231)
- Merge pull request #131 from nixpt/agent/panini/CRUSH-224-226
- docs(dejavue): record CRUSH-226 and CRUSH-224 decisions
- fix(polyglot): carry use @lang imports into later blocks (CRUSH-224)
- chore(planning): file CRUSH-232..238 from the agents + polyglot use-case review
- fix(vm): EXEC_LANG enforces declared caps and allowed_caps (CRUSH-226)
- Merge pull request #129 from nixpt/agent/foreman/CRUSH-231
- Merge pull request #128 from nixpt/ccr-12236bee-uj4oar
- chore(planning): CRUSH-231 — note PR #128 covers crush-aot
- Merge origin/main into ccr-12236bee-uj4oar (keep one CRUSH-227 row, checked)
- chore(planning): file CRUSH-231 (CI toolchain pin dead, 24 crates never run tests)
- Merge pull request #127 from nixpt/agent/foreman/CRUSH-224-226
- docs: close CRUSH-227; record the C collector decision and its invariant
- feat(aot): C runtime frees memory during a run; CI runs the AOT tests (CRUSH-227)
- Merge pull request #126 from nixpt/ccr-12236bee-uj4oar
- chore(planning): file CRUSH-224..226 (polyglot imports, session state, EXEC_LANG cap check)
- chore(planning): file CRUSH-227..230 from the PR #126 review
- fix(aot): address PR #126 review — mat_mul bounds, long string results, name mangling, C overflow
- test(aot): every example the VM runs must print the same under AOT (CRUSH-220)
- fix(aot): C backend stack, arrays and objects grow instead of dropping values (CRUSH-223)
- fix(aot): C backend strings, io.print stack contract, float text (CRUSH-216)
- fix(aot): Rust backend compiles int / and %, and keyword function names (CRUSH-214)
- chore(planning): file CRUSH-222..223 from the AOT test drive; add evidence to 214/216/217/220



- **`crush-web`: the browser gets the standard library, `sys.args` and
  `sys.exit` (CRUSH-244).** Every entry point now registers what `crush-run`
  gives a program with no grant flags: `math.*`, `str.*`, `system.*` and the
  rest of the stdlib, `sys.args` (answering a new `args` option), `sys.exit`
  and `caison.parse`. Before, the browser had no capabilities at all, so
  `examples/crush/math_test.crush` and `test_sbl.crush` failed there while
  passing natively. `sys.exit(n)` is reported as `exit_code` with earlier
  output kept (a `Session` ends `done`; `execute_with` sets `ok: false` for a
  non-zero code). Nothing outside the VM (`fs`, `time`, `env`, `process`,
  `net`) is registered. The stdlib roughly doubles the module (~0.5 → ~0.95 MB
  gzipped); the new default-on `stdlib` feature leaves it out.
- **`EXEC_LANG` checks declared caps and `allowed_caps` (CRUSH-226).** A
  `@lang` block's `polyglot.<lang>` gate now passes the same two checks as
  every `CAP_CALL`: an embedder's `Quotas::allowed_caps` that leaves it out
  denies the block (`CapDenied`), and the program must declare it
  (`CapNotDeclared`). The compiler declares it for every block, and
  `crush-run --polyglot` declares it for hand-written `.casm`. A `.cvm1`
  compiled before this change has no polyglot declaration: recompile it.
- **`use @lang` imports reach later blocks (CRUSH-224).** `use @lang python
  "math" as m` is written into every later `@python` block as
  `import math; import math as m` (selective form: `from m import a, b`;
  JavaScript: `const x = require("m")`). It no longer lowers to a throwaway
  `exec_lang`. `LangBlock.imports` is filled. The import shares the block's
  first line, so guest line numbers still map to `.crush` lines. `use @lang
  bash` is a compile error. The unused `crush_frontend::polyglot_imports`
  module is removed.

### Added — scripting basics
- `sys.args()` returns the program's arguments: `crush run script.crush a "b c"`
  (flags may follow; `--` passes an argument starting with `-`). Always registered.
- `sys.exit(code)` ends the program with exit status 0–255; output printed before it
  is kept.
- `crush-run` writes output as the program prints it instead of all at the end, and
  output printed before a runtime error is no longer lost (`Runtime::run_streaming`,
  `crush_vm::vm::run_with_caps_streaming`).
- `tests/scripting_parity.rs`: 13 everyday shell jobs in bash and Crush, compared.

### Fixed
- `fs.write`, `akg.write`, `message_bus.publish`/`subscribe` and `task.stop` no longer
  end every program with `stack underflow`; they return null (CRUSH-183).

### Added — declared capabilities (CRUSH-243)
- `@capabilities [fs.cat, time.now]` (or `capabilities: [...]` inside `@module`)
  declares what a program may use beyond the ambient built-ins. Compiling rejects
  a program that uses a capability its declaration doesn't cover. Entries are names
  (`fs.cat`), families (`fs`, `fs.*`) or scoped names (`fs.read:/var/log`). A program
  without a declaration compiles as before.
- `crush-run caps FILE [--json]` lists the capabilities a program can use and the
  grant each needs, without running it.
- `Runtime::missing_grants` and `crush_lang_sdk::effects::{covers, undeclared,
  missing_grants}` for hosts that want the same check.

### Changed
- `crush-run run` checks grants **before** running: a program that can reach a
  capability the run doesn't grant is refused with every missing grant listed
  (`[capabilities] … nothing was run`), instead of failing at the first one
  mid-run with `unknown capability`. Programs that ran before run the same.
- `@module { purpose: "x", exports: [a] }` accepts commas between keys on one line.

## [0.4.1] - 2026-10-09

- Merge pull request #125 from nixpt/ccr-12236bee-uj4oar
- docs(dejavue): sync skill copies with dejavue 2.2.0; fix the not-on-PATH line
- docs(dejavue): append 2026-10-09 state and CRUSH-187/189 handoff
- docs(dejavue): record CRUSH-187/189 decisions and optimizer invariant
- fix(frontend): implicit return after early return; sound optimizer (CRUSH-187, CRUSH-189)
- Merge pull request #124 from nixpt/ccr-12236bee-uj4oar
- chore(planning): file CRUSH-213..221 (engine divergence); index CRUSH-179..221 in TASKS and BACKLOG-INDEX
- docs: crush-run needs the run subcommand; document the ../buckets sibling clone; file CRUSH-211..212
- chore(planning): file CRUSH-179..210 from the 2026-10-09 test-drive sweep; fix clippy deny + stale example
- test(crush-lang-sdk): check PATH instead of USER in dashboard test
- Merge pull request #123 from nixpt/agent/foreman/publish-env-dup
- ci(publish): fix duplicate job env key; show cargo's error on metadata failure
- Merge pull request #122 from nixpt/agent/foreman/publish-tag-input
- ci(publish): check out the buckets sibling; publish a tag given as input



## [0.4.0] - 2026-10-08

- Merge pull request #121 from nixpt/agent/foreman/release-0.4-prep
- docs: cson.parse alias stays until 0.5
- ci(publish): publish everything not waiting on a first publish; report the rest
- ci(release): reinstall bump-version with internal-pin rewrite (squadron#122)
- Merge pull request #120 from nixpt/agent/foreman/publish-workflow
- ci: publish.yml — publish the workspace to crates.io from a release tag (Trusted Publishing)
- Merge pull request #119 from nixpt/agent/foreman/doctor-etxtbsy
- Merge pull request #118 from nixpt/agent/panini/CRUSH-170
- fix(crush-doctor): retry --version launch while the tool is "text file busy"
- Merge pull request #117 from nixpt/agent/panini/CRUSH-172
- Merge remote-tracking branch 'origin/main' into kai/118-update
- dejavue: record CRUSH-170 decision (inference over CVM1 bytecode)
- planning: capture flaky doctor version_falls_back_to_stderr (ETXTBSY) found on CRUSH-170 CI
- feat(crush-pkg): capability inference in `crush-pkg check` (CRUSH-170)
- feat(crush-pkg): squad-bridge-peek example capsule + run grants (CRUSH-172)
- Merge pull request #116 from nixpt/kai/merge-wave-s474
- Merge wave: declare caison.parse's effects
- Merge wave: make lane A's effects wrapper work with lane B's shared registry
- TASKS: dedupe the phase-2 board after the merge wave; renumber CRUSH-149 follow-ups
- Merge remote-tracking branch 'origin/agent/nimbus-b/CRUSH-158' into kai/merge-wave
- Merge remote-tracking branch 'origin/agent/panini-e/CRUSH-175' into kai/merge-wave
- Merge remote-tracking branch 'origin/agent/panini-d/CRUSH-171' into kai/merge-wave
- Merge remote-tracking branch 'origin/agent/nimbus-c/CRUSH-160' into kai/merge-wave
- Merge remote-tracking branch 'origin/agent/nimbus-a/CRUSH-155' into kai/merge-wave
- Merge remote-tracking branch 'origin/agent/panini/CRUSH-149' into kai/merge-wave
- planning: capture missing Crush AI-expression syntax (found CRUSH-158)
- feat(ai_native): QueryProvider / DelegationBackend + delegation selection (CRUSH-158)
- feat(ai_native): toolchain strategy engine, each step grant-gated (CRUSH-157)
- feat(ai_native): caps receive compiled payload + stack operands (CRUSH-156)
- style: rustfmt crush doctor (CRUSH-175)
- feat(crush): crush doctor — polyglot runtime health check (CRUSH-175)
- docs(planning): CRUSH-170 deferred until lane A's caps merge
- docs(planning): CRUSH-171 evidence + decision
- feat(crush-pkg): CRUSH-171 manifest category + platforms metadata
- docs(design): import system, compile pipeline, walker authoring, SBL notes (CRUSH-173)
- docs(planning): CRUSH-167 evidence + decision
- feat(crush-pkg): CRUSH-167 bare crush-pkg builds then runs; build/check refuse non-Crush
- docs(planning): CRUSH-161 evidence, crush-pkg in the publish lane
- fix(crush-pkg): CRUSH-161 build against crates.io crush-buckets 0.1.0
- docs(planning): close archive-zip stdlib restore tickets; record C-2/C-3 decisions (CRUSH-169)
- docs: fix stale exosphere/ecasm references in crush-ast docs (CRUSH-168)
- docs(planning): CRUSH-160 evidence — commit + PR
- feat(debugger): grant-gated debugging, redacted value views, event sink (CRUSH-160)
- feat(vm,sdk): CRUSH-155 — capability effects metadata + crush-run caps --json
- docs(planning): CRUSH-159 evidence — commit + PR
- feat(debugger): step over/out and watchpoints on PortableVm (CRUSH-159)
- docs: CRUSH-154 — decline storage.* (C-6); db.* covers persistence
- docs(planning): CRUSH-176 evidence — commit + PR
- fix(crush-vm): PortableVm skipped a jump landing on its own instruction (CRUSH-176, #94)
- feat(sdk): CRUSH-153 — env.all/env.home_dir, net.http_put/delete/request, deadline-aware HTTP
- feat(sdk): CRUSH-152 — async.sleep under --time, sharing time.sleep's implementation
- feat(sdk): CRUSH-151 — fs coreutils and a VM-local fs.cd inside the --fs sandbox
- feat(sdk): CRUSH-113 — stdlib on by default; --stdlib without the feature is an error
- feat: rename crush-cson to crush-caison, add caison.parse capability (CRUSH-149)
- Merge pull request #95 from nixpt/agent/nimbus/CRUSH-150
- tickets: point CRUSH-55/113/122 at the CRUSH-150 migration inventory
- tickets: file CRUSH-151..175 phase-2 migration tickets + TASKS rows
- docs(planning): CRUSH-150 §5 phase-2 order + decisions, §6 dead weight
- docs(planning): CRUSH-150 §2 stdlib/stdcap/corecap
- docs(planning): CRUSH-150 §1 module map
- docs(planning): CRUSH-150 §4 squeeze
- docs(planning): CRUSH-150 §3 runtimes + captured findings
- docs(planning): CRUSH-150 migration inventory skeleton + prior-art re-check
- Merge pull request #93 from nixpt/agent/nimbus/CRUSH-118
- feat(crush-web): interactive io.read — Session + execute_with stdin (CRUSH-118)
- feat(crush-vm): host-chosen io.read input source on PortableVm (CRUSH-118)



- **`crush-pkg check` checks capabilities (CRUSH-170).** `check` now
  compiles the package the way `build` does (entry plus path deps), so an
  entry that calls a dependency's functions no longer fails it, and then
  compares the capabilities the program uses with `capsule.toml`'s
  `[capabilities]`: used but undeclared is an error, a `required` entry
  nothing uses is a warning, and so is a capability a `platforms = ["web"]`
  capsule can't get in the browser. Findings are `E-CAPS` records under
  `--message-format=json`. Ambient capabilities (VM built-ins, the pure
  stdlib) needn't be declared; families (`"fs"`) and scoped entries
  (`"fs.read:/x"`) count. Details and blind spots: `crates/crush-pkg/MANIFEST.md`.
  New APIs: `crush_vm::capabilities_used(&Program)` (every capability name a
  compiled program can request, from the code reachable from its entry), and
  `crush_lang_sdk::effects::catalog()` (every capability with its effects and
  grant; `crush-run caps --json` prints it and now includes the
  `polyglot.*` gates). `PackageBuilder::check` returns a `CheckReport`.

- **`crush-pkg` grants: `--fs`, `--fs-root`, `--env`, `--time` (CRUSH-172).**
  `crush-pkg run` and bare `crush-pkg` took no grants, so a capsule that
  read a file could not run at all. They now take the same grant flags as
  `crush run`, and register the pure standard library the way `crush run`
  does. New example capsule `examples/crush/capsules/squad-bridge-peek`
  (the first pure-Crush capsule: prints the last entries of a log via
  `fs.cat`, file from `$BRIDGE_PEEK_FILE`, read inside the `--fs` sandbox).
  CI's `Test (sdk)` job now also runs `crush-pkg`'s tests, which no job ran
  before. Library: `runners::get_runner_with` / `get_runner_for_payload_with`
  take the `CrushRunner` to use.

- **`crush-cson` renamed to `crush-caison`; VM capability `caison.parse` (CRUSH-149).**
  CAISON was renamed from CSON on 2026-09-27 ("CSON" already means
  CoffeeScript Object Notation); the crate and capability now match.
  `crates/crush-cson` → `crates/crush-caison` (package `crush-caison`,
  `CsonParseCap` → `CaisonParseCap`); `crush_cast::cson` → `crush_cast::caison`.
  Migration: depend on `crush-caison`; call `caison.parse` from Crush.
  `crush_cast::cson` (a `#[deprecated]` module) and the `cson.parse`
  capability (same handler) keep working until 0.5. The `crush-cson` crate
  name is retired: `crates/crush-cson-shim` publishes a final `crush-cson`
  that only re-exports `crush-caison`. Mechanical rename — no change to the
  value mapping or parser.

- **Capability effects (CRUSH-155).** `crush_vm::HostCap` gains a defaulted
  `effects() -> Option<&'static [&'static str]>` (`None` = undeclared,
  `Some(&[])` = pure; labels like `"fs/read"`, `"env/read"`, `"time/sleep"`,
  `"net/http"`, `"process/spawn"`) — existing implementations compile
  unchanged. Every capability `HostCapsBuilder` registers now declares its
  effects (the stdlib as pure), polyglot gates declare `process/spawn`, and
  `crush-run caps --json` lists name, argc, returns, effects and the granting
  flag for every capability. Informational only: grants still decide access.
  New `HostCaps::into_handlers()`.
- **`env.all` / `env.home_dir` and more HTTP verbs (CRUSH-153).** With
  `--env`: `env.all()` (map of the variables the grant exposes — the host
  environment plus injected values) and `env.home_dir()` (`HOME` /
  `USERPROFILE`, or null). With the `net` feature + `--net`: `net.http_put`,
  `net.http_delete`, and `net.http_request(method, url, body, headers)`, which
  returns `{status, body}` instead of failing on a non-2xx status. All five
  `net.*` verbs now share one request path and honour the VM's wall-clock
  quota (`CapTimeout`) — previously `net.http_get`/`http_post` could block
  past it. exosphere's `http.*` names are not aliased (one name per
  capability).
- **`async.sleep` (CRUSH-152).** Registered with `--time` next to `time.sleep`
  and backed by the same function, so `await async.sleep(ms)` (the exosphere
  / nanovm spelling) works and honours the wall-clock quota (`CapTimeout`). It
  blocks like `time.sleep`; it does not yield to the scheduler. The
  conformance runner learned `// caps: time`; `examples/crush/async_test.crush`
  now passes.
- **fs coreutils + a VM-local working directory (CRUSH-151).** Under `--fs`,
  `crush-lang-sdk` now also registers `fs.ls`, `fs.cat`, `fs.pwd`, `fs.cd`,
  `fs.mkdir`, `fs.rm`, `fs.cp`, `fs.mv`, `fs.touch` and `fs.find`. `fs.cd`
  moves a working directory that belongs to the capability registry (one per
  VM) and that every `fs.*` and `text.*` file cap resolves against; it never
  leaves `--fs-root` and never `chdir`s the process. `fs.pwd` answers relative
  to the root (`.` at the root). Directories need an explicit flag to be
  removed or copied recursively; `fs.rm`/`fs.mv` act on a symlink itself, and
  a recursive `fs.cp` refuses symlinks. `fs.list` now returns sorted names, and
  fs errors show sandbox-relative paths instead of host paths. PortableVm's
  privileged tier now covers `fs.mkdir/rm/cp/mv/touch` as well as `fs.write`.
- **Standard library on by default (CRUSH-113).** The `stdlib` cargo feature
  of `crush-lang-sdk` is now in `default`, and `crush-run` / `crush-repl`
  register the pure stdcaps (`str.*`, `math.*`, `conv.*`, `collections.*`,
  `json.*`, `path.*`, `regex.*`, …) without a flag — they do no I/O and grant
  no authority. `--stdlib` still parses; `--no-stdlib` turns them off. In a
  build without the feature (`default-features = false`), `--stdlib` is now a
  hard error instead of a warning, and `ReplConfig { stdlib: true, .. }` is
  refused instead of silently ignored. `HostCapsBuilder` itself is unchanged:
  embedders still opt in with `.stdlib(true)`. I/O families (`text.head`,
  `time.now`, `fs.*`, …) stay behind their grants.
- **Debugger: grants, redaction and events (CRUSH-160).** Debugging is now a
  granted capability: `debug.step` (control), `debug.inspect.redacted` (values
  as type + per-session hash) and `debug.inspect` (values in full), via
  `HostCaps::grant_debug` or `crush-debugger run --cap debug.*`. **Without a
  debug grant the debugger REPL refuses to run the program** — pass
  `--cap debug.step --cap debug.inspect` for the old behaviour. New
  `DebugEvent`/`DebugEventSink` (a channel sender works) for embedding hosts;
  `PortableVm::frame_snapshot` returns redacted frames. The REPL now shows the
  program's own output.
- **Debugger: step over/out and watchpoints (CRUSH-159).** `PortableVm` gains
  `request_step(StepMode::{Into, Over, Out})` (by call depth),
  `add_watchpoint(slot, WatchScope::{Frame(depth), Top})`, `call_depth()`,
  `local(depth, slot)` and `last_stop()`; stops still surface as
  `VmYield::DebugBreak`. `crush-debugger` adds `next`, `finish`, `watch`,
  `unwatch` and a working `print <slot>`. Bytecode-level: locals are slots
  until the frontend emits a source map.
- **Fix: `PortableVm` diverged from the scheduler on recursive programs
  (CRUSH-176, #94).** A jump that lands on the instruction it came from — a
  recursive call in tail position returning to the caller's own `RET`, or
  `loop: JMP loop` — was treated as "no jump" and fell through. awesome-crush's
  tictactoe, lights_out, blackjack and multi-round blackjack_interactive now
  run the same on `PortableVm` (crush-web `Session`/`execute_with`, the
  debugger, exo-light) as on `crush_vm::run`.
- **Manifest `category` and `platforms` (CRUSH-171).** `[capsule]` takes an
  optional `category` (`cli`, `library`, `app`, `service`, `game`,
  `dev-tool`, `language`, `example`) and `platforms` (any of `linux`,
  `macos`, `windows`, `web`). Unknown values, duplicate platforms, and `web` on
  a non-Crush capsule are load errors that name the accepted values.
  `crush-pkg show` prints both. Manifests without them load as before. The
  schema is documented in `crates/crush-pkg/MANIFEST.md`.

- **`crush-pkg` with no subcommand builds and runs (CRUSH-167, squeeze folded
  in).** A bare `crush-pkg` builds the package (entry + path deps), writes
  `target/<name>.cvm` + `.casm.json`, then runs the program it just built;
  `crush-pkg -- ARGS` passes ARGS through (Script/Native capsules receive
  them; Crush programs have no argv channel yet). Script and native capsules
  skip the build and go straight to the runner. `crush-pkg build`/`check` now
  refuse Script/Native capsules with a clear message (`E-BUILDER`) instead of
  feeding Python or JavaScript to the Crush compiler. Replaces the separate
  `squeeze` tool. New library surface: `crush_pkg::flow` and
  `CrushRunner::run_program`.

- **crush-pkg is publishable (CRUSH-161).** `cargo publish --dry-run -p
  crush-pkg` now verifies against crates.io as it is (every dependency,
  including `crush-buckets` 0.1.0, is live). The script runner's buckets
  sandbox profile no longer names fields that only exist in the unpublished
  buckets checkout. The publish itself is the maintainers' step; see the
  publish lane in `.jagent/planning/tickets/CRUSH-104-publish-lane.md`.
- **`crush doctor` (CRUSH-175).** Reports whether the interpreters polyglot
  blocks spawn (`python3`, `node`, `bash` — taken from `EXEC_LANG`'s own
  allowlist) and the sandbox tools (`bwrap`, `buckets`) are on `PATH`, with
  their versions, plus this build's polyglot features. `--json` for tooling;
  exits 1 when a runtime that `crush run --polyglot` grants is missing (`bwrap`
  counts only in a `sandboxed-polyglot` build). Read-only: it runs `--version`
  and nothing else. New in `crush-vm`: `resolve_lang_binary` is public and
  `SANDBOXED_POLYGLOT` reports that feature.
- **Host backends for `ai_native.query` and `ai_native.agent_delegation`
  (CRUSH-158).** New `ai_native::providers::{QueryProvider,
  DelegationBackend}` traits; `HostCapsBuilder::query_provider(..)` /
  `.delegation_backend(..)` put them behind the gates in place of the echo
  stubs (they take effect only with `ai_native(true)` — a backend is not a
  grant). Delegation picks agents (`first_available`, `broadcast`, `best`,
  `round_robin`; others are an error) from the backend's reported status and
  validates each result against `expected_format` (`json`, `structured`,
  `text`). No real backend ships; `ai_native::register_with` is the
  non-builder entry point.

- **`ai_native.toolchain` runs tool chains (CRUSH-157).** With `ai_native`
  granted, the toolchain cap is now a strategy engine (sequential, parallel,
  conditional, retry × fail-fast, continue-on-error, retry, fallback) that
  returns `{results, aborted, abort_reason}`. Every step is dispatched
  through the program's own `HostCaps`: a tool (or its
  `required_capability`) that wasn't granted fails its step and never runs.
  Tool arguments come from `parameters.args` (positional) or the parameters
  map; `"$name"` refers to an earlier step's `result_binding`. `HostCaps` is
  now `Clone` (clones share handlers) and `Value::is_truthy` is public.

- **`ai_native.*` caps receive their compiled arguments (CRUSH-156).** Each
  AI opcode now calls its cap with `[payload, operands…]`: the compiled
  payload as a map, then the values the frontend pushed for that kind
  (`context_aware`'s expression, `semantic_match`'s target, `synthesize`'s
  context refs and examples). Specs declare real arities (1, 2, or variadic
  for `synthesize`). Crush programs compiled to CVM1 now execute the ten AI
  ops (they were lowered to `NOP`); statement forms pop their result.
  Ungranted ops still yield `null`, operands consumed. FastVM's
  `resolve_host_request` passes the payload through the same contract
  (`crush_vm::ai_args`) and returns map results as JSON text. Tool lists
  carry `required_capability`, and the `fallback` policy carries its tools.

- **crush-web: interactive `io.read` in the browser (CRUSH-118, #91).** New
  `execute_with(source, { stdin, max_steps })` feeds `io.read` from a string
  and keeps output printed before an error; new `Session` pauses when the
  program needs a line and resumes on `provide(line)`, so
  `examples/crush/blackjack_interactive.crush` is playable in a page.
  `execute()` is unchanged. Backed by `crush_vm::InputSource` on `PortableVm`
  (`set_input` / `provide_input` / `close_input` / `take_output`); native
  `io.read` still reads process stdin. New CI job runs it in headless Chromium.

## [0.3.9] - 2026-10-07

- Merge pull request #90 from nixpt/agent/panini/CRUSH-104
- docs: CRUSH-104 changelog security entry, ticket evidence, decisions
- fix(deps): CRUSH-104 raise internal dep requirements 0.3.0 -> 0.3.8
- test(sdk): CRUSH-104 pin the polyglot gate for unknown @lang + embedders; run SDK tests in CI
- docs(planning): CRUSH-104 rescope — SDK publish set, order, design call
- Merge pull request #58 from nixpt/claude/status-check-zaai3m
- Merge pull request #89 from nixpt/agent/foreman/CRUSH-148
- tickets: file CRUSH-148 — format the workspace once, then gate cargo fmt --check in CI
- Merge pull request #88 from nixpt/agent/panini/CRUSH-147
- docs(planning): capture fmt-gate gap and missing CRUSH-73/19/11 work
- docs(planning): CRUSH-147 shared-checkout salvage triage
- Merge pull request #87 from nixpt/claude/crush-135-array-any-concat
- feat: mixed array literals are array<any>; `a + b` concatenates arrays (CRUSH-135, #75)
- feat: field access on `any` and `any` conditions; one truthiness rule on every backend (CRUSH-134, #74, #77)
- docs: record the #74–#78 language decisions; close CRUSH-136, CRUSH-143
- feat: `<` `>` `<=` `>=` order two strings lexicographically (CRUSH-136, #76)
- fix(frontend): optimizer dropped assignments made inside `if` branches (CRUSH-143)
- docs(planning): close CRUSH-142
- test(aot): the differential harness is strict on the JIT (CRUSH-142)
- fix(frontend): `array.pop(a)` leaked the array on the stack
- fix(jit): 48-bit ints, not 16-bit (CRUSH-142)
- fix(jit): array_push/array_pop keep FastVM's stack contract (CRUSH-142)
- docs(planning): close CRUSH-138/139/140; file CRUSH-142
- test(aot): unique temp file per JIT subprocess run
- fix(fastvm): ExecLang requests carry the block's input variables (CRUSH-140)
- fix(fastvm, jit, frontend): call arguments bound in reverse (CRUSH-138)
- fix(jit): logical not, not bitwise, for `!` and JumpIfNot (CRUSH-139)
- docs(planning): close CRUSH-130/132/133; file CRUSH-140, CRUSH-141
- fix(jit): don't compile ExecLang to a payload-less yield (CRUSH-133, #73)
- fix(aot): unsupported ops are a compile error, not a silent no-op (CRUSH-132, #72)
- fix(aotc, pkg): compile Crush source with the polyglot pass too (CRUSH-130)
- fix(crushc): run the polyglot marshaling pass (CRUSH-130, #70)
- docs(planning): close CRUSH-125; file CRUSH-138, CRUSH-139
- fix(frontend): `&&` / `||` short-circuit (CRUSH-125, #65)
- docs(planning): close CRUSH-126; file CRUSH-137
- fix(vm): unwind to the try's frame when a throw is caught (CRUSH-126, #66)
- docs(planning): close CRUSH-124/127/128/129/131; fix TASKS ticket links
- test(sdk): source-level regressions for #64, #67, #68, #69
- fix(frontend): don't fold constants across `@lang` blocks (CRUSH-131, #71)
- fix(frontend): top-level `main()` next to `fn main` runs main once (CRUSH-129, #69)
- fix(frontend): prefix `!` / `-` apply to the whole postfix chain (CRUSH-128, #68)
- fix: uncaught throw is not an "unknown capability"; compile errors not `[runtime]` (CRUSH-127, #67)
- fix(vm): CASM assembler decodes every escape `{:?}` emits (CRUSH-124, #64)
- docs(planning): file CRUSH-124…136 for GitHub issues #64–#77
- refactor(crush-cson): repoint onto standalone caison crate (#63)
- fix(walkers): go/zig/wasm walker binaries were never found; add PATH fallback (#62)
- tickets: CRUSH-121 kitchen-shaped GC + CRUSH-123 conformance timeout; CRUSH-122 status after #61 (#59)
- chore: gitignore .jagent/worktrees/ (squadron SQ-204) (#60)
- Merge pull request #61 from nixpt/claude/stdlib-nanovm-crush-ast-port-477gv7
- docs(planning): CRUSH-55 exosphere ↔ crush-ast delta inventory
- docs(planning): CRUSH-122 landed record + dejavue decision
- test(conformance): `// caps:` annotation, file selection; nanovm corpus now passes
- feat(sdk): absorb exosphere's stdlib and nanovm's SBL (CRUSH-122, W10)
- feat(vm): PortableVm::push_entry_args; make Value::type_name public
- fix(sdk): fs sandbox escape via `..` on paths that do not exist yet
- fix(frontend): lower array.push / array.pop to ARR_PUSH / ARR_POP
- Merge pull request #57 from nixpt/agent/nixp/CRUSH-114
- feat(ai-opcodes): parser + compiler support for semantic_switch, ai_synthesize, ai_semantic_match
- fix(parser): handle keyword tokens in annotation field names (issue #38)
- fix(vm): CRUSH-114 len() accepts strings via shared str_len helper
- ops: release workflow on dispatch only (Actions-usage trim) (#56)



### Security

- **The polyglot capability gate now ships in the SDK (CRUSH-104).**
  `crush-lang-sdk` 0.2.x (crates.io, via `crush-vm` 0.2.0) runs `@lang`
  blocks ungated: any `@word { code }` spawns `word -c code` from `PATH` with
  the host's authority, with no capability check and no language allowlist.
  The next SDK release requires a `polyglot.<lang>` grant for every block
  (`crush-run --polyglot`, `HostCapsBuilder::polyglot`) and refuses languages
  outside the python/javascript/bash allowlist even when granted. Upgrade off
  0.2.x; those versions are scheduled to be yanked.
- `crush-lang-python` and `crush-lang-js` are now publishable, so the SDK keeps
  its default `polyglot-python`/`polyglot-javascript` features (typed
  variable marshaling into and out of `@python`/`@javascript` blocks).
- Internal dependency requirements now say `0.3.8` instead of `0.3.0`; several
  0.3.0 releases on crates.io predate APIs their dependents use.
- CI: new `Test (sdk)` job runs `cargo test -p crush-lang-sdk`, including the
  gate tests.

## [0.3.8] - 2026-08-25

- chore(security): ignore agent/MCP artifacts and secret-shaped files



## [0.3.7] - 2026-08-24

- docs(planning): import crush backlog dispatch prompts
- docs(planning): reconcile completed crush backlog



## [0.3.6] - 2026-08-24

- casm: delete dead ecasm.rs + CachedProgram remnants (CRUSH-80)
- Implement conv.chr and conv.ord across runtimes
- merge(agent/nixp): CRUSH-116 deterministic RNG completion
- merge(agent/buffy): CRUSH-119 for-loop fixes
- Complete deterministic math RNG capability integration.
- docs: reconcile milestone and backlog status
- fix: preserve self-referential assignment values in optimizer
- fix: preserve FastVM array mutation values



## [0.3.5] - 2026-08-21

- Add canonical io.read capability across runtimes (#52)



## [0.3.4] - 2026-08-21

- docs: rewrite CONTRIBUTING.md, add CHANGELOG.md, enrich CLAUDE.md/AGENTS.md (#51)



### Added

- `scripts/bump-version.sh` + `.github/workflows/release.yml` — automatic
  version bump + tag on every push to `main`.
- This file.

## [0.3.0] — 2026-0X-XX

Never tagged at the time (see `.jagent/planning/tickets/` / `STATE.md` for
context) — `Cargo.toml` and crates.io both moved to `0.3.0` without a
corresponding `v0.3.0` git tag. Noted here rather than silently starting the
changelog as if `0.3.0` didn't happen; `bump-version`'s automation picks up
cleanly from here regardless; the missing tag is a historical gap, not a
blocker.

## [0.2.0] and earlier

Predates this changelog. See `git log --oneline v0.2.0` and
`.jagent/planning/tickets/` for the historical record.
