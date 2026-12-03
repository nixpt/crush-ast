# Python → crush AOT vs CPython (CRUSH-262)

Python compiled through crush — rustpython walker → CAST → CASM → AOT `.so` (rustc, gcc or clang),
run by `crush-aot-runner` — against the same file under `python3`. Twin of `docs/benchmarks/js_vs_node/`
(CRUSH-261). Progress gate for Python walker/AOT parity after CRUSH-200.

```sh
export CARGO_TARGET_DIR=$PWD/target                                 # repo root; one dir for both
cargo build --release -p crush-aot --bin crush-aot-runner
cargo build --release --manifest-path docs/benchmarks/py_vs_cpython/pyaot/Cargo.toml
cd docs/benchmarks/py_vs_cpython
python3 run.py check --target $CARGO_TARGET_DIR/release   # outputs must equal CPython's
python3 run.py perf  --target $CARGO_TARGET_DIR/release
```

`check` compares stdout with CPython on every backend; `perf` takes the median of 7 whole-process
runs (wall time, peak RSS) at a startup size and a work size, plus artifact size (`.so` + runner
vs the realpath'd `python3` binary).

## Baseline — 2026-10-12, `agent/nixp/CRUSH-200`, CPython 3.14.7, Linux x86_64

| program | n | CPython | AOT rustc | AOT gcc | AOT clang |
|---|---|---|---|---|---|
| fib | 5 (startup) | 9.5 ms | 1.4 | 1.0 | 5.5 |
| fib | 30 | 163 ms | 593 | **103** | 140 |
| loop | 10 (startup) | 11.6 ms | 0.7 | 0.8 | 0.6 |
| loop | 20,000,000 | 4493 ms | 6467 | 1582 | **1252** |
| sieve | 10 (startup) | 13.1 ms | 0.7 | 0.8 | 0.8 |
| sieve | 2,000,000 | 444 ms | 1519 | **302** | 403 |

| | CPython 3.14 | AOT gcc/clang | AOT rustc |
|---|---|---|---|
| artifact | ~6–20 MiB (interpreter; path-dependent) | **0.45 MiB** (runner 0.42 + `.so` 25–45 KiB) | 2.6 MiB |
| peak RSS, small | 17 MiB | 17 MiB | 17 MiB |
| peak RSS, sieve 2M | 25 MiB | 34–36 MiB | 50 MiB |

`check` is green on fib / loop / sieve / strings for rust + gcc + clang (stdout matches CPython).

**Reading:** Unlike the Node comparison (where V8's JIT won sustained compute), AOT **gcc/clang beat CPython** on fib(30), the 20M loop, and sieve(2M) here — CPython 3.14 on this box is a slower baseline than Node was for JS. Startup still favors AOT (~10×). The rustc backend stays the slow/large outlier (CRUSH-259). Shared AOT compute-gap work (CRUSH-257/258) should improve absolute numbers further.

## Results log

Append a row set here after material AOT / Python-walker changes land.

### 2026-12-03 — `agent/vyoma/CRUSH-AOT-RUST-PERF` (PR #602 Phase 1 over `d8c67d32`), CPython 3.14.10, Linux x86_64

Hardware/toolchain: AMD Ryzen 9 8940HX (32 threads), `gcc 16.2.1`, `clang 23.1.5`, `rustc 1.100.0`, CPython 3.14.10.
Flat `Option<RuntimeValue>` local slots in `aot-rust` (replacing per-function `HashMap<String, RuntimeValue>`):

| program | n | CPython 3.14.10 | AOT rustc | AOT gcc | AOT clang |
|---|---|---|---|---|---|
| fib | 5 (startup) | 6.9 ms | **0.6** | **0.6** | **0.6** |
| fib | 30 | 66.9 ms | 228.6 | **64.4** | 85.1 |
| loop | 10 (startup) | 7.2 ms | **0.5** | 0.7 | 0.6 |
| loop | 20,000,000 | 2095.4 ms | 2319.7 | 785.0 | **636.7** |
| sieve | 10 (startup) | 7.6 ms | **0.6** | **0.6** | **0.6** |
| sieve | 2,000,000 | **210.5 ms** | 695.8 | 269.4 | 330.9 |

Peak RSS: 17.2 MiB small (all); sieve 2M: CPython 24.9 MiB, AOT gcc 35.8 MiB, AOT clang 33.3 MiB, AOT rustc 48.4 MiB.
Artifacts: AOT gcc/clang 0.44–0.46 MiB, AOT rustc 2.52–2.55 MiB.
Compared against same-machine `origin/main` (`d8c67d32`), `aot-rust` improved **1.57×** on `fib(30)` (360 → 228.6 ms), **1.46×** on `loop(20M)` (3393 → 2319.7 ms), and **1.51×** on `sieve(2M)` (1050 → 695.8 ms). (Note: the 2026-10-12 entry above was recorded on different hardware and is not directly comparable.) See [`../PATH-ANALYSIS.md`](../PATH-ANALYSIS.md) for why `aot-rust` still trails `aot-gcc`/`aot-clang` and what separates AOT C from V8.
