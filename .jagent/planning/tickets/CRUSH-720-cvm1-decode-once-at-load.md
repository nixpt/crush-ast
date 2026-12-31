# CRUSH-720 — Decode CVM1 once at load: a decoded instruction form for the scheduler and PortableVm

| Field | Value |
|-------|-------|
| **ID** | CRUSH-720 |
| **Priority** | P2 |
| **Status** | Backlog |
| **Phase** | M10 — Performance ceiling |
| **Assignee** | unassigned |
| **Dependencies** | PR #740 (per-step overhead cuts) should land first |
| **Estimated effort** | L |
| **Filed by** | claude — 2026-12-23 review (VM comparison with exosphere's nanovm), measured at `main` `53807f6` |

## Problem

The scheduler decodes one CVM1 instruction per step from bytes: opcode, operand width, then the operand. It also looks up CALL targets by name and keeps per-step bookkeeping. On a plain `while` loop that costs about 27 ns per instruction. crush-vm's own inherited FastVM, which decodes once into fixed-width instructions with resolved call targets, runs the same loop at about 6 ns per instruction (release build, median of 5):

| bench | scheduler | FastVM (inherited) | crush-jit |
|---|---|---|---|
| sum `0..1_000_000` | 246 ms | 82 ms | 16 ms |
| `s = add(s, i)` ×200k | 78 ms | 26 ms | 6 ms |
| `fib(20)` | 5.4 ms | 1.9 ms | 2.8 ms |

FastVM is not the answer as is: it is off the CLI path and lacks the scheduler's quotas and capability gate. The useful idea is its decode-once dispatch, built into the scheduler so the scheduler keeps everything it checks today.

## Success criteria

- [ ] `Program::from_blob` (or a step right after it) produces a `Vec` of decoded instructions with operands unpacked, CALL targets resolved to entry indices and capability names resolved to constant-pool slots.
- [ ] The scheduler and PortableVm execute the decoded form; CVM1 bytes on disk are unchanged.
- [ ] All quotas, capability checks, transcripts and error messages behave exactly as before (existing crush-vm and crush-lang-sdk suites green, `--features transcript` too).
- [ ] Before/after numbers for the loop, call, fib, string and array benches (instruction counts with callgrind, plus wall time), quoted in the PR.

## Technical approach

- Decode in `bytecode.rs` once the existing load-time walk has accepted the program, so every decoded instruction is one the walk saw.
- Keep a map from decoded index back to the byte offset for transcripts, the debugger and error positions.
- Resolve CALL targets the way PR #740's `const_entry` already does, but at load rather than once per run.
- Leave room for CRUSH-721 (capability verdicts per constant slot) to hang its table off the same decoded form.

## Files to modify

- `crates/crush-vm/src/bytecode.rs` — decoded instruction type and the decode pass
- `crates/crush-vm/src/scheduler.rs` — `run_from` / `execute_one` over decoded instructions
- `crates/crush-vm/src/portable_vm.rs` — same
- `crates/crush-vm/src/transcript.rs` — map decoded index to byte offset

## Non-goals

- Switching `crush run` to FastVM or the JIT.
- Changing the CVM1 format.
