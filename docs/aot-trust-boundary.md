# AOT trust boundary

Crush isolates a program in two layers: capability grants checked by the VM,
and the OS sandbox the VM process runs in. The AOT backends (`crush-aot`:
CASM to Rust or C, compiled to a native `.so` and loaded into the host
process) do not give you the first layer, so read this before running
AOT output from a source you do not trust.

## AOT output is not a sandbox

Treat an AOT-compiled artifact like any other native code: **run it under the
same OS sandbox you would use for an untrusted native binary** (a separate
process with a seccomp/namespace jail, a container, a VM). Do not rely on
Crush to contain it.

There are two reasons.

1. **Capabilities are not checked yet.** CVM1 checks every capability use
   against the program's manifest and the run's grants before dispatch. The
   AOT backends do not read the manifest, so an AOT-compiled program can call
   any capability it uses, whether or not it was declared or granted. Closing
   this gap is tracked in #473 (ruling 26: AOT enforces the same capability
   checks as CVM1). Until then, AOT native code runs with the authority of
   the process that loads it.
2. **The native toolchain is part of the trusted base.** The Rust backend
   hands generated source to `rustc`; the C backend hands it to `gcc` or
   `clang`. Soundness bugs in those compilers are known to exist: for
   example, `rustc` accepts some safe Rust that reads freed memory
   (rust-lang/rust#160525 is one; several dozen were reported in December
   2026). A compiled `.so` inherits whatever such bugs apply to the code it
   was built from. Even with #473 fixed, capability checks inside native code
   are only as strong as the compiler that built them.

## What a program can and cannot steer in the emitted Rust

The second point is narrower than it sounds for the Rust backend, because a
user program does not control the shape of the Rust it becomes (checked
against `crates/crush-aot/src/codegen.rs`, 2026-12-02):

- Every Crush function becomes the same template: an owned
  `Vec<RuntimeValue>` stack, an owned `HashMap<String, RuntimeValue>` of
  locals, and a `loop { match __pc { ... } }` dispatch where each CASM
  instruction is its own arm. Jumps assign an integer to `__pc`.
- Program input fills only integer literals, escaped string literals and
  mangled identifiers into that template (CRUSH-561). No user-derived
  struct, trait, impl, generic parameter, lifetime or closure is emitted;
  user struct kinds stay runtime data. Function values, `spawn` and the
  `ai_*`/DOM ops are refused by the AOT compiler.
- The only `unsafe` in the emitted file is the fixed `crush_run_free`
  (releasing the result string).

So a program cannot shape the borrows or moves that rustc checks; a compiler
bug would have to sit in the fixed runtime prelude, which is the same for
every program. That lowers the risk; it does not remove it, and it says
nothing about point 1.

The C backends (`crush-aot`'s C path and `crush-aotc`) are outside this
analysis; treat their output the same way.

## The VM paths

CVM1, PortableVm and FastVM interpret bytecode and check capabilities
themselves; no user program is compiled to native code. Their isolation is
the capability check plus the OS sandbox of the host process. The JIT is
experimental and has its own open capability gaps (#472).
