# Crush Execution Paths — Slow vs. Fast Breakdown

Captured 2026-12-03 on Linux x86_64 (AMD Ryzen 9 8940HX, 32 threads; `gcc 16.2.1`, `clang 23.1.5`, `rustc 1.100.0`) against **CPython 3.14.10** and **Node.js v26.13.1**, measuring PR #602 Phase 1 (`2109eab4` over `origin/main` `d8c67d32`, flat local slots in `aot-rust`). See [`py_vs_cpython/README.md`](py_vs_cpython/README.md) and [`js_vs_node/README.md`](js_vs_node/README.md) for the full AOT tables.

## Crush VM (Interpreter) Baseline

Median of 5 whole-process runs (`crush-run` release vs `python3` vs `node`, identical stdout):

| Workload | Crush VM | CPython 3.14.10 | Node v26.13.1 | Output |
|---|---:|---:|---:|---:|
| `fib(28)` | 293.7 ms | 30.3 ms | 21.8 ms | `317811` |
| `loop(500k)` | 159.0 ms | 44.3 ms | 24.1 ms | `124999750000` |
| `sieve(50k)` | 77.1 ms | 16.8 ms | 22.1 ms | `5133` |

---

## Why the Paths Differ in Speed

Ordered from slowest to fastest steady-state compute (as measured on the baseline above):

### 1. Crush VM (`crates/crush-vm`) — Bytecode Interpreter
- Dynamic opcode dispatch with per-step instruction quota, wall-clock deadline, and capability checks.
- Heap-boxed `Value` enum on a `Vec<Value>` operand stack.

### 2. Rust AOT (`crates/crush-aot/src/codegen.rs`, `aot-rust`)
*229–234 ms `fib(30)`, 2320–2682 ms `loop(20M)`, 696–803 ms `sieve(2M)` — ~2.0–3.8× slower than `aot-gcc`/`aot-clang`.*

- **Per-call heap stack allocation**: every function starts with `let mut stack: Vec<RuntimeValue> = Vec::with_capacity(64);`. On `fib(30)` (~2.7M recursive calls), that is 2.7M heap `malloc`/`free` pairs; `codegen_c.rs` uses a single reusable global `_stack[]`.
- **Non-`Copy` `RuntimeValue` + `Drop` glue**: `RuntimeValue` holds `String` and `Rc<RefCell<...>>`, so every `load` calls `.clone()` (branching on discriminant) and every `store`/pop runs drop glue.
- **No local-type inference**: unlike `codegen_c.rs`, `codegen.rs` has no `LocalType::I64`/`F64` pass — numeric loop counters stay boxed `Option<RuntimeValue>`.
- **`loop { match __pc { ... } }` dispatch**: every instruction sets `__pc = next; continue;`, and opaque `&mut Vec<RuntimeValue>` helper calls + unwind/drop edges inhibit LLVM jump-threading.

### 3. C AOT (`crates/crush-aot/src/codegen_c.rs`, `aot-gcc` / `aot-clang`)
*61–85 ms `fib(30)`, 637–997 ms `loop(20M)`, 269–402 ms `sieve(2M)` — beats CPython up to 3.3× on loops, 11–34× faster cold startup, ~3× less RAM than Node, yet 2.3–8.5× behind V8 on sustained compute at the `d8c67d32` baseline.*

What makes it 2.0–3.8× faster than `aot-rust`:
- Plain `Copy` C `Value` struct (no refcounting or `Drop` glue).
- Single global `_stack[]` (zero heap allocations per recursive call).
- `discover_locals` (`CRUSH-257`) emits raw `int64_t`/`double` C locals for provably numeric variables.

What held it back vs V8 (Node) on `d8c67d32`:
1. **Per-instruction GC safepoint + `switch (_pc)`** (`codegen_c.rs:1375-1377`): `while (1) { _gc_safepoint(); switch (_pc) { ... } }` checks `_gc_stress || _gc_allocated >= _gc_threshold` on *every single instruction*, even in allocation-free arithmetic loops. Moving `_gc_safepoint()` to loop back-edges/allocations and emitting straight-line basic blocks with `goto` labels removes the dispatch loop (addressed in PR #611).
2. **Global boxed operand stack (`_stack[_sp++]`)**: even when locals are unboxed `int64_t`, expressions still box (`mk_int(i)`) onto global `_stack[]` and unbox in the next `case`. Global aliasing limits register promotion across calls.
3. **Boxed 16-byte `CrushArray` elements (`Value* data`) (hypothesis)**: on `sieve(2M)`, the array is 32 MiB of tagged `Value` structs vs V8's packed SMI/byte array — ~4–16× more footprint. Memory bandwidth is one contributing factor (unboxing int arrays in PR #612 halved peak RSS and gained ~20% on `sieve(2M)`), while remaining gap vs V8 also reflects per-element bounds/tag checks and dispatch overhead.

### 4. Typed C AOT (`crates/crush-aotc`) — Register-Friendly Architecture (Narrow Subset)
- Lowers the operand stack to **virtual C temporaries** (`int64_t _s0`, `double _s1`) with **direct `goto _L<n>` labels** — no `switch (_pc)`, no global `_stack[]`, no per-instruction `_gc_safepoint()`.
- Lets `gcc`/`clang -O3` keep scalar numeric loops in registers (not benchmarked in this doc), though `crush-aotc` currently lacks objects/maps and full array support.

---

## Highest-Leverage Next Optimizations (from the `d8c67d32` Baseline)
1. **`codegen_c.rs` dispatch & safepoints** (PR #611): hoist `_gc_safepoint()` out of the `while (1)` head to allocations + backward jumps only, and fuse straight-line basic blocks (`goto` at jump targets instead of `switch (_pc)` per instruction).
2. **`codegen.rs` (`aot-rust`)** (PR #602 Phase 2): pool per-frame `Vec<RuntimeValue>` stacks across function calls and fuse basic blocks, and port `codegen_c.rs`'s `discover_locals` `i64`/`f64` typing pass.
3. **`codegen_c.rs` arrays** (PR #612): specialize homogeneous int arrays (with lazy boxing on non-int writes) to close the `sieve(2M)` memory-bandwidth and RSS gap against V8.
