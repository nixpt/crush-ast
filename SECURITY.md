# Security policy

Crush is a capability-based language: a program can only touch the host through capabilities
granted for the run (`--fs`, `--net`, `--tcp`, `--process`, `--polyglot`, …), and CVM1 checks every
capability use against those grants before dispatch. A bug that breaks that promise, or that lets
untrusted Crush code corrupt the host process, is a security bug.

## In scope

- A program reaching a capability it was not granted, or more of one than its grant allows, under
  CVM1 (`crush-vm`, `crush-run`, `crush`), including through the debugger or polyglot exec.
- Memory unsafety reachable from Crush code or from documented API use: the VM, `crush-jit`,
  `crush-ffi`, the C API (`crush-vm-capi`), and the Python bindings (`crush-vm-py`, `crush-python`).
- Package integrity in `crush-pkg`: a tampered or unsigned package accepted as valid.
- Anything in the playground (`crush-web`) that lets a shared program act outside the page's sandbox.

## Out of scope

- **AOT output is not a sandbox.** Native code produced by `crush-aot` (its `crush-aotc` binary) does not check
  capabilities yet, and compiling a program runs a native compiler over it. Run AOT artifacts from
  sources you don't trust under an OS sandbox. See [docs/aot-trust-boundary.md](docs/aot-trust-boundary.md).
  A bug that makes AOT output *worse* than that document says is still in scope.
- Programs run with a capability you granted doing what that capability allows (for example a
  program granted `--fs` reading your files).
- Denial of service from a program you chose to run (unbounded loops, large allocations), unless it
  escapes a resource limit the runtime claims to enforce.

## Supported versions

| Version | Supported |
|---|---|
| 0.12.x | yes |
| < 0.12 | no: upgrade to 0.12 |

## Reporting a vulnerability

Please report privately through GitHub: on the repository's **Security** tab, choose
**Report a vulnerability**. Don't open a public issue, pull request or discussion for a suspected
vulnerability.

Include the crush-ast version (`crush --version`), the crate and backend involved (VM, JIT, AOT,
FFI), the grants you ran with, and a reproducer if you have one. We aim to acknowledge within a few
days, fix in a private fork, release a patched version, and then publish a GitHub security advisory
(with a CVE where it applies).
