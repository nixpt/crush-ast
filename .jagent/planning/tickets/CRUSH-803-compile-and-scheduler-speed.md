# CRUSH-803 — Compile in linear time; cut the scheduler's per-step overhead

| Field | Value |
|-------|-------|
| **ID** | CRUSH-803 |
| **Issue** | PR #740 (merged in 0.15.97); this ticket and its follow-up record it |
| **Priority** | P2 |
| **Status** | Done |
| **Phase** | Performance |
| **Assignee** | rocinante |
| **Dependencies** | none |
| **Estimated effort** | S |

## Problem

- `crushc` on a file with 6,000 small functions took several seconds: `casm_to_vm_named` rebuilt
  the set of every function name once per function (O(functions²)).
- Each top-level function body was serialized to `serde_json::Value` twice for the binding analyses.
- The scheduler interpreter spent about 370 machine instructions per VM step, much of it on values
  built and dropped every step: an eager `VmError` in the size check, a large `StepAction`, fifteen
  arguments to `execute_one`, a string-hashed `CALL` lookup.
- String `+` copied the left operand three times.

## Success criteria

- [x] Compile time linear in the function count; same bytecode on the benchmark files
- [x] Fewer machine instructions per program on the scheduler, with outputs and step counts unchanged
- [x] `cargo test -p crush-vm -p crush-frontend -p crush-lang-sdk` and clippy clean

## Resolution

| Benchmark | Before | After |
|---|---|---|
| `crushc`, 6,000 functions | 5.9 s, 451 MB | 1.1 s, 347 MB |
| `fib(25)` | 73.5 ms | 52.4 ms |
| 3M-iteration `while` loop | 708 ms | 492 ms |
| `s = s + "x"`, 20K | 21.7 ms | 9.8 ms |

## Non-goals

- The capability-call path (`CAP_CALL`), which a separate change covers.
- `Value::Str` sharing (`Rc<str>`), compiler superinstructions, typed CASM args.
