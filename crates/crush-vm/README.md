# crush-vm

The CVM1 runtime for the Crush toolchain — a sandboxed stack virtual machine plus
a binary bytecode assembler and disassembler.

## Purpose

crush-vm executes CASM bytecode. It is the standalone Crush runtime (extracted
from exosphere): a stack VM with **resource quotas** and **capability gates**, so
untrusted programs run under explicit limits and a controlled host surface.

```
CASM bytecode → crush-vm (CVM1) → execution
```

## What's here

- **VM** — `run` / `run_with_caps` execute a program under `Quotas`; `VmError` /
  `VmResult` report faults.
- **Assembler** — `assemble` converts text assembly mnemonics (the same format
  produced by `crushc --emit casm`) into CVM1 binary bytecode; `disassemble`
  reverses it (`AssemblyError`). The text assembly format differs from the
  `casm::Program` JSON serialization — see the `casm` crate README for a
  comparison of the two representations.
- **Capabilities** — `HostCap` / `HostCaps` / `CapabilitySpec` describe and gate
  the host functions a program may call; `capabilities()` enumerates them.
  A `HostCap` can declare what a call costs (`HostCap::cost`, a `HostCapCost`): steps
  charged against `Quotas::max_steps`, fixed per call and by the size of the result.
- **Portable VM** — `PortableVm` with `Frame` / `VmYield` for embedding and
  step-wise execution.

## Example

```rust
use crush_vm::{assemble, run, Quotas};

let program = assemble(source_text)?;
let result = run(&program, Quotas::default())?;
```

## License

Licensed under either of MIT or Apache-2.0 at your option.
