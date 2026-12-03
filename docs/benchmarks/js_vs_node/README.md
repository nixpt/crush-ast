# JS → crush AOT vs Node (CRUSH-261)

JavaScript compiled through crush — swc walker → CAST → CASM → AOT `.so` (rustc, gcc or clang),
run by `crush-aot-runner` — against the same file under `node`. Progress gate for CRUSH-257..260.

```sh
export CARGO_TARGET_DIR=$PWD/target                                 # repo root; one dir for both
cargo build --release -p crush-aot --bin crush-aot-runner
cargo build --release --manifest-path docs/benchmarks/js_vs_node/jsaot/Cargo.toml
cd docs/benchmarks/js_vs_node
python3 run.py check --target $CARGO_TARGET_DIR/release   # outputs must equal Node's
python3 run.py perf  --target $CARGO_TARGET_DIR/release
```

`check` compares stdout with Node on every backend; `perf` takes the median of 7 whole-process runs (wall
time, peak RSS) at a startup size and a work size, plus artifact size (`.so` + runner vs the `node` binary).

## Baseline — 2026-10-12, `main` @ c0a3fd7, Node v26.11.1, Linux x86_64

| program | n | Node | AOT rustc | AOT gcc | AOT clang |
|---|---|---|---|---|---|
| fib | 5 (startup) | 26.0 ms | 0.7 | 0.6 | 0.6 |
| fib | 30 | **24.9 ms** | 360.6 | 62.9 | 68.3 |
| loop | 10 (startup) | 18.0 ms | 0.6 | 0.7 | 0.5 |
| loop | 20,000,000 | **321 ms** | 3348 | 990 | 747 |
| sieve | 10 (startup) | 18.6 ms | 0.7 | 0.5 | 0.5 |
| sieve | 2,000,000 | **48 ms** | 1053 | 278 | 339 |

| | Node | AOT gcc/clang | AOT rustc |
|---|---|---|---|
| artifact | 52.5 MiB | **0.45 MiB** (runner 0.42 + `.so` 25-45 KiB) | 2.6 MiB |
| peak RSS, small | 44 MiB | **13 MiB** | 13 MiB |
| peak RSS, sieve 2M | 117 MiB | **33-36 MiB** | 49 MiB |

`strings.js` doesn't run yet: `.length` lowers to a field read (CRUSH-260).

**Reading:** AOT is ~115x smaller to ship, uses 3-4x less memory and starts ~30x faster — short-lived
programs win outright. Under sustained compute Node's JIT is 2.5-6x faster, because the AOT output is a
per-instruction `switch` over boxed values with unboxed locals switched off (CRUSH-257, CRUSH-258); the
rustc backend adds more (CRUSH-259).

## Results log

Append a row set here after each of CRUSH-257 / 258 / 259 / 260 lands.

### 2026-12-03 — `agent/vyoma/CRUSH-AOT-RUST-PERF` (PR #602 Phase 1 over `d8c67d32`), Node v26.13.1, Linux x86_64

Hardware/toolchain: AMD Ryzen 9 8940HX (32 threads), `gcc 16.2.1`, `clang 23.1.5`, `rustc 1.100.0`, Node v26.13.1.
Flat `Option<RuntimeValue>` local slots in `aot-rust` (replacing per-function `HashMap<String, RuntimeValue>`):

| program | n | Node v26.13.1 | AOT rustc | AOT gcc | AOT clang |
|---|---|---|---|---|---|
| fib | 5 (startup) | 20.2 ms | **0.6** | 0.7 | **0.6** |
| fib | 30 | **25.4 ms** | 234.3 | 61.3 | 72.4 |
| loop | 10 (startup) | 18.7 ms | **0.6** | 0.8 | 0.7 |
| loop | 20,000,000 | **324.3 ms** | 2682.2 | 996.8 | 749.3 |
| sieve | 10 (startup) | 19.9 ms | **0.6** | 0.7 | **0.6** |
| sieve | 2,000,000 | **47.1 ms** | 802.6 | 323.5 | 401.9 |

Peak RSS: Node 45.7–52.0 MiB (117.9 MiB on sieve 2M) vs AOT 16.8 MiB small (33.0–35.8 MiB C / 49.7 MiB rustc on sieve 2M).
Artifacts: Node 56.12 MiB vs AOT gcc/clang 0.44–0.48 MiB, AOT rustc 2.60–2.69 MiB.
Compared against same-machine `origin/main` (`d8c67d32`), `aot-rust` improved **1.54×** on `fib(30)` (360.6 → 234.3 ms), **1.25×** on `loop(20M)` (3348 → 2682.2 ms), and **1.31×** on `sieve(2M)` (1053 → 802.6 ms). See [`../PATH-ANALYSIS.md`](../PATH-ANALYSIS.md) for the slow-vs-fast path breakdown.
