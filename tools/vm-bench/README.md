# vm-bench

Speed of each crush execution engine on a set of capsules, with a check that
they all print the same thing.

```bash
cargo run --release -p vm-bench -- run tools/vm-bench/capsules
cargo run --release -p vm-bench -- run DIR --rounds 9 --engines interpreter,fastvm --json report.json
cargo run --release -p vm-bench -- compare --baseline ../crush-base --branch . DIR
```

A capsule is a `*.crush` file in the directory, or a folder with a `main.crush`.
It is compiled from source without import resolution or host grants, so it must
be a self-contained program that uses `print` and pure operations.

Engines: `interpreter`, `portable`, `fastvm`, `jit`, `aot-rust` (needs
`rustc`), `aot-c` (needs a C compiler, `--cc`, default `gcc`). The entry points
are the ones `crush_lang_sdk::differential` and the AOT differential tests use.

## What the numbers are

- **wall ms**: best of `--rounds` rounds of execution alone. The front-end, the
  lowering and the AOT build are outside the timer. `jit` is the exception: its
  engine compiles inside `run`, so its time includes Cranelift.
- Each measurement is its own process. Rounds are interleaved: a round runs
  every capsule on every engine once.
- **steps**: instructions the engine counted. `interpreter` and `portable`
  report them; `fastvm` is counted by a second, untimed run; `jit` and the AOT
  engines count none. Step counts of different engines are not the same unit.
- **steps/s**: the engine's own steps over its wall time.
- **interp-st/s**: the interpreter's step count over this engine's wall time.
  Use it to compare engines. It needs `interpreter` in `--engines`.
- The VM engines buffer program output in memory; the AOT engines write it to
  stdout as they run. Keep capsule output small.

## The gate

Every run's stdout is compared byte for byte, per capsule, across engines,
rounds and (in `compare`) checkouts.

| exit | meaning |
|------|---------|
| 0 | all outputs agreed |
| 1 | an output differed, or an engine failed or timed out |
| 2 | the harness could not run |

A failed or mismatching row has no time.

A `jit` row reading `jit-fallback` has no time either, and **is not a failure**:
the JIT could not compile the capsule and FastVM ran it. Its output is still
checked like any other, and the exit code is not affected by the fallback.

On Unix, `--timeout` (and Ctrl-C) kills the worker's whole process group, so a
`rustc` or C compiler it started stops with it.

The exit code says nothing about speed: a slower branch exits 0. Read the
`branch/baseline` column (above 1 is slower).

## compare

`compare` writes this tool's sources into the work directory as a standalone
package that path-depends on each checkout, and builds it once per checkout in
release mode, with the checkout's `Cargo.lock` and toolchain. The checkouts are
not modified, and the baseline need not contain `tools/vm-bench`. It must have
the engine APIs the harness calls, or the build fails (exit 2). A baseline from
before the move to `crush-buckets` on crates.io also needs its `../buckets`
sibling. The side that runs first alternates each round.

**Expect a long build.** `compare` builds both sides in release mode with thin
LTO and one codegen unit, two separate trees from nothing: allow several
minutes (about two per side on one loaded Linux machine) and a few gigabytes of
disk before the first round. Pass `--work-dir` to keep the builds for the next
run.
