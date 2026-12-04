# CRUSH-xps-8 — Preserve Rust integer widths, casts and overflow behavior

| Field | Value |
|-------|-------|
| **ID** | CRUSH-xps-8 |
| **Priority** | P1 |
| **Status** | In Progress; dynamic casts, bounded unsigned, narrow+i32/u32 overflow wrap, shifts and the division edges — silent policies removed (shifts/division: PR #650) |
| **Phase** | M2 / Rust parity |
| **Assignee** | nixp (user-directed) |
| **Dependencies** | CRUSH-xps-3, CRUSH-xps-5, CRUSH-xps-6, CRUSH-xps-7 |
| **Estimated effort** | L; deliver in 8a/8b/8c slices |
| **Spec** | [Rust parity completion](../designs/rust-parity-xps-8-13.md#xps-8-numeric-facts-and-the-bounded-integer-profile) |

## Problem and current evidence

At ticket creation, `Expr::Cast` lowered only its operand and literal suffixes
disappeared. xps-7's ownership `Kind::Copy` collapses numeric widths. Generic Crush
integers are checked signed i64 values; that is not Rust's narrow-integer
or release-overflow contract.

The shared corpus pins two silent failures:

| Fixture | rustc stdout | Original pinned Crush stdout |
|---|---|---|
| `audit_integer_cast`: `300i64 as u8` | `44` | `300` |
| `audit_integer_overflow`: `fn bump(n: u8) -> u8 { n + 10 }; bump(250)` | `4` | `260` |

A larger signed cast such as `3_000_000_000i64 as i32` must become
`-1294967296`. Normalizing a result after its intermediate has already
overflowed i64 is not sufficient.

## Contract and scope

- Source profile: Rust 2021, `rustc -O`, runtime overflow checks disabled for
  wrapping fixtures. Record rustc version, target and options in proof. Debug
  overflow panics and const-evaluation failures are different cases.
- Preserve signedness/width through suffixes, annotations, casts, locals,
  assignments, parameters/returns, closure parameters, and branch joins.
  Unknown facts must not imply i64. Unsuffixed fallback is i32 when Rust's
  supported inference constraints require it.
- Initial representable integer domain: i8/i16/i32/i64 and u8/u16/u32.
  Store canonical mathematical values in existing `Int`, retaining their
  Rust source type separately. Do not use negative `Int` as a hidden u64.
- Integer conversions truncate and interpret the target sign bit correctly;
  widening preserves source signedness. Evaluate each operand once.
- Narrow arithmetic/compound assignment/wrapping operations normalize at
  each typed operation only where the intermediate is proven safe. Refuse
  unsupported operations, including unrestricted u32 multiplication or i64
  overflow, until a reviewed shared implementation provides exact behavior.
- Explicit pointer-width arithmetic/casts require a declared matching source
  target or refusal. Bounded `len`/index facts can be preserved when their
  use is independent of pointer width.
- Unsupported large widths, aliases/generics, float/char/pointer casts and
  f32 arithmetic fail at the Rust boundary; casts must not be erased.
- Numeric methods must produce a compatible runtime result as well as retain
  source facts: reject integer `.pow` mapped to a Float-returning capability
  until a compatible width-aware operation is selected. xps-13 owns its AOT
  capability expansion, not permission to leave the VM result mistyped.
- Keep generic Crush and JavaScript arithmetic policies independent of Rust.

## Implementation slices

### 8a — Preserve facts and close acceptance holes

Introduce a numeric fact pass beside binding/value metadata. Keep annotations,
suffixes and casts before generic CAST loses them; consume unsupported numeric
forms with line:column diagnostics. Reuse xps-6 binding identities, and do not
weaken xps-7 ownership checks. Attach facts to returned/mapped method values
so xps-13 can distinguish integer `.pow`, float `.powi`, and float `.powf`.

### 8b — Exact fixed-width casts

Use the bounded normalization algorithm in the spec. A compiler-owned cast
intrinsic with literal width/signedness operands is an acceptable implementation
if semantic analysis validates it, optimization preserves it, and codegen
consumes it with a single evaluation of its value argument. Prefer existing
bit/comparison/control-flow operations where their contracts suffice. A new
shared numeric kernel requires an explicit backend support/refusal table.

### 8c — Typed operations and wrapping

Implement only operations with exact intermediate/width semantics. Cover unary
negation, signed minimum parsing, bitwise/shift distinctions and compound
assignment as well as binary arithmetic. Preserve assignment's unit result.
Keep unimplemented `wrapping_*`, shifts, division edge cases and width-sensitive
methods explicitly loud. A checked-overflow VM error is not proof of matching
Rust's unchecked release wrapping.

## Second implementation slice

Branch: `agent/nixp/CRUSH-xps-8-dynamic-casts`, stacked on the first slice
(PR #244, still open when main was refreshed to `2c4c354`).

- Run numeric provenance after lexical binding resolution and before ownership
  checking; retain canonical range proofs for bindings, direct parameters and
  acyclic function returns. Validate direct-call arguments and invalidate written
  storage, including writes inside captured closures.
- Expand dynamic casts in shared CASM with one operand evaluation, preserving
  truncation/sign interpretation across SDK VM and both AOT backends.
- Address #244 review priorities: proven `len()` conversions, bounded range-index
  casts, and small `u64`/`usize` arithmetic. `u64` stays in `0..=i64::MAX`.
  New integer-to-`usize` conversions stay in `0..=65535`; existing canonical
  `usize` provenance can retain guest-representable length bounds. No host
  pointer width is inferred. Mutable collection and NUL-text lengths are refused.
- Route Rust source free functions ahead of compiler helpers/builtins, evaluate
  their arguments left to right, and root owned arguments in compiler temporaries.
  Native `len()` methods keep their own arity even if a free `len` exists.
- Keep only the innermost source coordinate on nested lowering failures.
- Add 21 rustc-oracle fixtures; promote six former refusals to exact parity.
  The 89-fixture inventory expects VM 49 exact / 38 loud / 2 silent, and each
  AOT backend 41 exact / 46 loud / 2 silent. Overflow and Debug remain silent
  ticketed exceptions; this slice does not close xps-8.

Remaining work: general typed/wrapping arithmetic, mutable flow inference,
recursive/higher-order/capture proofs, explicit source-target width configuration,
and the existing overflow audit. The supported profile is a conservative
closed-program proof, not a Rust type checker.

Validation (Rust 1.98.1, Rust oracle edition 2021 with `-O`, x86_64 host):

- 11 Rust walker, 114 frontend, 323 SDK and 20 AOT tests pass (468 total).
- The 89-program inventory runs on SDK VM, Rust AOT and C AOT; expected outputs
  are freshly regenerated against rustc by the oracle freshness gate.
- C parity also passes with `CRUSH_GC_STRESS=1`, including two allocating array
  arguments rooted across left-to-right argument evaluation.
- Scoped Clippy passes the CI `never_loop` gate. SDK test targets retain the
  existing `approx_constant` allowance for unrelated fixture literals; warnings
  in existing workspace code remain.
- A standalone public SDK host matches native rustc for six accepted programs,
  refuses four unproven cases before output, and runs `.crush` with return Int(42).
- Targeted formatting and `git diff --check` pass. Full workspace tests were not
  run; verification covers the changed Rust pipeline and shared frontend.

## Third implementation slice

Branch: `agent/makalu/616` (crush-ast#616 suggested-order step 2), based on
`15ce1049`. Removes the overflow silent policy the corpus pinned as the only
known silent wrong in Tier A.

- Narrow typed arithmetic (`+`/`-`/`*` where both operands carry the same
  proven i8/i16/i32/u8/u16/u32 fact) normalizes at the typed operation: the
  numeric fact pass rewrites the binary node into the shared
  `__crush_rust_int_cast__` intrinsic, so the guest i64 intermediate wraps
  exactly like `rustc -O` on the SDK VM and both AOT backends. Unrestricted
  `u32 *` still refuses when the product range could overflow the i64
  intermediate.
- The proof domain now also activates when a `rust_numeric_*` hint names
  i8/i16/u8/u16; i32/u32-only programs keep the legacy generic arithmetic,
  so no proven program regresses and closures with i32 parameters are
  unaffected (lambda parameters stay unproven in the fact pass).
- Narrow `+`/`-`/`*` with unproven operands — written bindings, mixed
  widths, closure bodies — is refused at its source position, never silent.
  Division, remainder and shifts remain legacy (8c follow-up).
- Corpus: `audit_integer_overflow` prints `4` (was the pinned silent
  `260`); `numeric_cast_overflow_producer` and `numeric_cast_bad_argument`
  are exact — their refusals existed only because the producer was
  unproven. `debug_unproven_integer` becomes exact on the VM and Rust AOT
  because its Debug operand is now proven; the C backend's formatter-bridge
  refusal is pinned in C_ONLY. No silent entries remain in the corpus
  policy.
- Wrap results stay conservative: both operands must be proven canonical;
  written narrow bindings still refuse downstream casts; closure wraps are
  out of scope until capture analysis exists.

Validation (host rustc 1.100.0, oracle `.out` files unchanged):

- crush-lang-rust 19, SDK `rustc_corpus` + `rust_numeric` 17,
  `rust_formatting` 6, AOT `rust_parity` 6 — green.
- Full workspace `cargo test` green after the formatting pin update above;
  `cargo clippy --all-targets` clean; `rustfmt` clean on changed files (the
  SDK package carries pre-existing fmt drift in
  `src/{codebase,runtime,stdlib}.rs`, untouched).
- New coverage: `narrow_overflow_wraps_like_rustc_release` (four sources,
  including through casts, call arguments and the reserved-helper-name
  form), and a written-binding refusal case in
  `unproven_casts_fail_at_the_source_boundary`.

## Fourth implementation slice (#624)

Branch: `agent/makalu/624`, based on `db081dd6` (#623 merged). Closes the
i32/u32 half of the overflow silent policy that the captain's differential
probe pinned (2147483600 + 100 printed 2147483700; rustc -O wraps to
-2147483596).

- i32/u32 hints now activate the proof domain. Activation is split: a
  cast-domain program (dynamic casts or u64/usize hints) keeps demanding
  proven call arguments and refusing indirect calls; a narrow-only program
  wraps proven arithmetic and refuses unproven arithmetic at the operation
  itself. `closures.rs` — i32 parameters, lambdas passed as `impl Fn`
  values, indirect calls — stays exact.
- Proven i32/u32 `+`/`-`/`*` wraps at the width through the shared cast
  intrinsic unconditionally: the previous i64-intermediate range gate is
  gone, so unrestricted `u32 *` with full-range parameters wraps too. An
  extreme product can still hit the VM's loud arithmetic-overflow error
  where rustc -O wraps — a divergence that fails loudly, never silently.
- `binary()` no longer mints `Int(i32)` facts from the default-int
  fallback when it cannot prove ranges: unproven arithmetic under the
  `(LiteralInt, LiteralInt) => i32` guess stays `LiteralInt` (unresolved),
  so a closure-internal `w + 1` over an unbound `v * 10` is legacy, not
  "declared i32" that the narrow refusal would reject.
- Corpus: `numeric_i32_u32_wrap.rs` pins the three #624 differential cases
  plus `i32::MIN - 1` and u32 `65536 * 65536` (rustc `--edition=2021 -O`
  oracle); `narrow_overflow_wraps_like_rustc_release` covers the same
  through the public SDK. Still legacy: `/`, `%`, shifts, unsuffixed
  literal i32 default-typing (no narrow hint to activate on), i64/u64.

### Review amendments on #625 (seal f40d6d86)

The first #624 cut refused unproven narrow arithmetic, which broke
ordinary code that runs on main: a written loop accumulator (`let mut
s: i32 = 0; for i in 0..10 { s = s + i; }` → 45) and recursive i32 fib
(→ 6765) were refused. Per review, the wrap now applies to ANY
`+`/`-`/`*` with a narrow-typed operand — proven or not — which is
exactly rustc -O's per-operation wrapping and keeps every i32-range
intermediate inside the guest i64; narrow-typed returns normalize
through the same intrinsic (recursive calls yield canonical values, so
their summaries converge trusted in the fixed point); the narrow
refusal is gone. New exact corpus entries: `numeric_loop_accumulator`
(45), `numeric_fib_i32` (6765), `numeric_fnv_u32` (3795608245, a u32
multiply loop); the rustc_corpus VM quota moves 500k → 2M (a runaway
guard, not a policy line — normalized returns cost a few extra
instructions per call). Still refused loudly: casts of unproven values
(xps-8's conservative cast policy) and u64/usize arithmetic.

Validation (amended): rust walker 19, rustc_corpus 11, rust_numeric 6,
rust_methods 7, rust_formatting 6, AOT rust_parity 6 — green; full
workspace `cargo test` 336 suites green, `cargo clippy --all-targets`
clean, rustfmt clean on changed files.

## First implementation slice

Branch: `agent/nixp/CRUSH-xps-8`, based on integrated main `ca5c662` after
the SDK stack and design #237 merged. This is a bounded first slice of 8a/8b;
the ticket remains open.

- Lower literal integer casts exactly for i8/i16/i32/i64/u8/u16/u32, including
  direct negative literals, parentheses and chained casts. Integer cast targets
  constrain unsuffixed literal operands, as checked against rustc (e.g.
  `255 as i8` is an overflowing literal, while `255u8 as i8` is a valid cast).
  Host-side i128 constant evaluation produces
  only representable guest Int values and adds no runtime capability/opcode.
- Reject every other cast at its source location, including casts of variables,
  calls, computed operands, floats/chars and unsupported targets. The original
  `audit_integer_cast` becomes a pinned frontend refusal, not an erased cast.
- Parse direct signed minimum literals before parsing their positive magnitude
  into a guest Int. Validate explicitly suffixed integer literal bounds and
  refuse unsupported suffixes, including wide/pointer integers and f32.
- Retain literal suffixes and local/function/closure annotation syntax alongside
  lexical binding and ownership metadata. These are **source hints**, not a
  resolved numeric fact pass; unsuffixed literals remain unresolved in metadata.

Still required: binding/type inference (including target-sensitive annotations
and alias handling), dynamic cast lowering with single evaluation, typed
operations/wrapping, compatible numeric method results, and removal of the
remaining overflow silent policy. Do not mark full 8a/8b/8c acceptance complete
from this slice's tests.

### Slice validation (2026-10-15)

- Rust walker library: 8 passed; SDK default-feature library + Rust integration
  targets (`rust_source`, `rust_binding_scopes`, `rust_numeric`, `rustc_corpus`):
  321 passed; AOT library + `rust_parity`: 20 passed. Total: 349 tests.
- Ten new rustc-produced fixtures expand the corpus to 68. VM: 36 exact,
  30 pinned refusals, 2 known silent; each native AOT backend: 28 exact,
  38 pinned refusals, 2 known silent. The remaining silent cases are overflow
  (xps-8) and string Debug (xps-9). Freshness checks recompile every fixture.
- The old cast silent policy failed under the new lowering before its policy
  was changed; no other fixture changed behavior in that first audit.
- Standalone SDK host versus native rustc: literal conversions/bounds match,
  including `44 255 -1 -1294967296 -128` and downstream division `0 14`.
  An effectful cast is refused at `2:28` with empty stdout. A `.crush` program
  through the same host prints `crush sdk` and returns `Some(Int(42))`.
- Oracle: `rustc 1.98.1 (48a229cea 2026-09-01)`, edition 2021, `-O`, host
  `x86_64-unknown-linux-gnu`; C backend: GCC 16.2.1. No manual version bump.
- Rust walker Clippy library/tests pass. Both changed packages' library/tests
  pass with `-A clippy::approx_constant -D clippy::never_loop`; the unsuppressed
  broader run finds six existing `3.14` test errors in unchanged SDK
  `src/{caps,stdlib}.rs`. Targeted formatting and `git diff --check` pass.

Proof logs: `/tmp/crush-xps8-{walker,sdk-default,aot,live}.log`. Dedicated build
target: `/build/tmp/crush-xps8-target` with two jobs, debug data and incremental
compilation disabled. A Rust-only feature trial hit existing unguarded Python/JS
library tests; enabling the SDK defaults made the complete library target pass.

## Proposed fixture matrix

All runnable cases must compile with rustc; runtime arguments avoid accidental
constant-overflow diagnostics. These are proposed cases, not new passing claims.

| Case | Required result or boundary |
|---|---|
| Existing two audit fixtures | VM exact or source-located rejection; AOT exact or compile-time rejection; remove both silent policies |
| `300i64 as u8`; `-1i16 as u8`; `255u8 as i8` | `44`; `255`; `-1` when supported |
| `3_000_000_000i64 as i32`; widening negative i8 | `-1294967296`; preserve the negative value |
| Signed min/max and unsigned max for each supported width | Correct values, including parsing the signed minimum |
| Parameter/return/local suffix inference and shadowing | Width follows binding identity, including closure parameters |
| Narrow add/sub/mul and compound operations | Exact wrap at each supported step, not just on final assignment |
| `wrapping_add/sub/mul`, large u32 multiply, i64 overflow | Exact implementation or explicit frontend refusal |
| Division/remainder zero and `MIN / -1`; large shifts | Dedicated supported/error contract or source refusal, never a host panic/UB |
| u64/i128/u128, usize/isize target dependence, erased noninteger casts | Representability/target proof or source refusal |
| Calls used as cast operands | Exactly one source evaluation |
| Integer power used in later division | Integer result or source refusal; metadata must not relabel a float |

## Acceptance

- [ ] Numeric facts survive every supported source/optimization boundary;
      unknown facts cannot authorize a width-dependent operation.
- [ ] Supported casts and operations match rustc, including return type and
      downstream arithmetic; unsupported cases report source line:column.
- [ ] Existing exact fixtures remain exact, or any newly restricted boundary
      is justified, documented and given a narrow ticket-linked policy.
- [ ] No accepted narrow operation silently widens and no accepted conversion
      disappears. Every supported cast evaluates its operand once.
- [ ] Both xps-8 silent entries are removed only after SDK VM and both AOT
      gates pass; expected refusal has the correct phase and diagnostic.
- [ ] Live SDK/rustc proof and supported native AOT artifacts are recorded,
      along with compiler profile, docs and release-note updates.

## Dispatch and validation

After the SDK stack is integrated, refresh main and inspect
`crush-lang-rust/src/{lower_expr,lower_stmt,bindings,values}`, the compiler
intrinsic contract, generic arithmetic and the shared corpus policy. Reproduce
the two audit cases first in an isolated xps-8 worktree with a dedicated target.
Deliver one numeric slice per reviewable PR; keep this ticket open until its
acceptance criteria are met.

Planned checks: SDK/Rust library and integration suite, frontend helper tests,
SDK rustc freshness audit, and Rust/C AOT parity. Run real source through the
public SDK with explicit stdlib registration and compare with a rustc binary.

## Non-goals

A Rust type checker, arbitrary precision, a new generic integer ABI, debug
panic equivalence, Rust object/COSM production, or CLI/Cargo dispatch.

## Shift and division boundary (2026-12-04, PR #650)

The matrix row *"Division/remainder zero and `MIN / -1`; large shifts"* now has
a dedicated contract, measured against real `rustc --edition=2021 -O` first:

| Form | `rustc -O` | crush |
|---|---|---|
| runtime `1i32 << 33` / `1i32 << 32` / `3i32 << 30` | `2` / `1` / `-1073741824` | identical — count masked by the operand width, `<<` wrapped at it |
| runtime `-8i32 >> 33`, `200u8 << 33` | `-4`, `144` | identical |
| constant `let a: i32 = 1; a << 33` | compile error (`deny(arithmetic_overflow)`) | source refusal: `shift count 33 is out of range for i32; rustc refuses this at compile time` |
| constant `10 / z` with `z: i32 = 0` | compile error (`deny(unconditional_panic)`) | source refusal: `constant division by zero; rustc refuses this at compile time` |
| constant `i32::MIN / -1` | compile error (`deny(unconditional_panic)`) | source refusal naming `i32::MIN / -1` |
| runtime `MIN / -1` (divisor from a parameter) | panic, exit 101 | wraps to `MIN` at the operand width — the documented narrow-arithmetic contract, unlike rustc's panic |
| runtime division by zero | panic, exit 101 | the VM's existing loud `division by zero` error |

An unsuffixed shift operand takes Rust's default `i32`, and an unsuffixed
literal that does not fit `i32` is refused rather than silently widened. `i64`
shifts mask by 63 for the same reason. Division and remainder results now join
`+ - *` in wrapping at the operand width, so no accepted narrow operation
silently widens.

Proof: corpus `numeric_shift_mask` (exact, `.out` from `rustc -O`) and the LOUD
entries `numeric_shift_constant`, `numeric_divide_zero`, `numeric_divide_min`
(rustc refuses all three, so the rustc-freshness gate now accepts a LOUD
fixture whose program rustc itself refuses — the refusal is the reference).
SDK `rust_source::shifts_mask_their_count_and_division_edges_are_refused` pins
the runtime numbers, the refusals and the `MIN / -1` wrap.

### Wrapping methods and the unsuffixed boundary (2026-12-04)

`wrapping_*` is total arithmetic, so the guest now performs it exactly where
rustc defines it: `wrapping_add/sub/mul` wrap at the operand width through the
shared cast normalization, `wrapping_div`/`wrapping_rem` are exempt from the
constant `MIN / -1` refusal (rustc defines that result as `MIN`) and still
refuse constant division by zero, `wrapping_neg(MIN)` is `MIN`, and
`wrapping_shl/shr` mask the count like every other shift.

An unsuffixed receiver is refused with rustc's own reason: inherent methods
need a concrete type, so `2147483647.wrapping_add(1)` is E0689 even through a
fallback-bound variable (`let x = 5; x.wrapping_add(3)` is E0689 in rustc
too; crush currently accepts the variable form with the value-correct result
because the binding mints the default `Int(i32)` fact — the accepted-
divergence listed below). An `i64`/`u64`/`usize` receiver is refused: the
guest has no width below its own i64 to wrap in, and it already refuses i64
overflow loudly there.

Unsuffixed plain-literal arithmetic (`2147483647 + 1`) is refused at lowering
whenever the constant leaves i32 — rustc's `deny(arithmetic_overflow)` —
instead of silently computing in the guest i64.

Proof: corpus `numeric_wrapping_methods` (exact, `.out` from `rustc -O`,
including the `MIN` results, the masked shifts and the u8 case) plus LOUD
entries `numeric_wrapping_i64`, `numeric_wrapping_ambiguous` and
`numeric_default_overflow` (the rustc refusal is the reference). SDK
`rust_numeric::wrapping_methods_wrap_at_their_width_like_rustc_release` pins
five exact values and the refusals. AOT `rust_parity` runs the exact fixture
through both backends.

Still open on this ticket: i64/u64/usize overflow semantics (the guest
refuses loudly today), erased non-integer casts, and unsuffixed-literal
default typing — whose one known accepted-divergence is a fallback-bound
variable used as a method receiver, where rustc refuses (E0689) and crush
accepts with the value-correct result.

### The i64-word boundary (review of PR #651, 2026-12-04)

Two operations' full results do not fit the guest i64, so the *operation*
itself must be total, not just its normalization:

- **u32 `wrapping_mul`** — the product reaches ~1.8e19, past i64::MAX, so
  the guest multiply raised before any cast could wrap it. `*` with two
  `u32`-typed operands now rewrites into the `rust.num` kernel's
  `mul_wrap`, which computes the product in i128 and reduces mod 2^32;
  every engine runs the same kernel (the AOT backends embed its source
  verbatim). A constant product rustc refuses (`deny(arithmetic_overflow)`)
  is still refused at source; `wrapping_mul` is total, like rustc.
- **i64 `<<`** — a left shift that reaches the sign bit raised
  `ArithmeticOverflow` in the VM's checked SHL (ruling 46), while rustc -O
  wraps (`1i64 << 63` is `i64::MIN`). i64 `<<` now lowers to the kernel's
  `shl_wrap` (count masked, bit pattern shifted mod 2^64); `>>` is
  arithmetic and never overflows, so it keeps the masked guest shift.

The activation scan gained a precise i64-shift rule: an i64 hint alone
must not activate the proof domain (its length/bounded checks would refuse
programs that never entered it), so a left shift activates only when its
left operand carries an i64 suffix or the enclosing function's signature
is i64.

Proof: `numeric_shift_mask` gains the five i64 rows and
`numeric_wrapping_methods` the four u32 `wrapping_mul` rows plus
`i64::MIN.wrapping_shl(1)`, all `.out`-generated by `rustc -O`; a new LOUD
entry `numeric_mul_const_overflow` pins the constant-u32 refusal (rustc
refusal as the reference). The SDK pin covers the same cases through the
public API, and AOT parity runs both fixtures through both backends.

Which i64 `wrapping_*` forms work, per review question: only
`wrapping_shl`/`wrapping_shr`. Every other form on an `i64` receiver is
refused loudly — local binding, parameter and suffixed literal alike —
and `docs/rust-conformance.md` says so next to the shift contract.
