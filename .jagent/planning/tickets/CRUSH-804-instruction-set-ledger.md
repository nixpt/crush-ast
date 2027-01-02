# CRUSH-804 — hold the instruction sets against a committed ledger

| Field | Value |
|-------|-------|
| **ID** | CRUSH-804 |
| **Priority** | P2 |
| **Status** | In review |
| **Phase** | 1.0 formats (F1, F2, F4 in `docs/planning/RELEASE-1.0-CRITERIA.md`) |

## Problem

Nothing notices when the bytecode changes. v0.14.0 (#679) added `SCOPE_BEGIN`,
`SCOPE_END` and `SCOPE_DRAIN` to CVM1 and CASM; both format versions stayed where
they were, and nothing asked whether they should. A renumbered opcode is worse,
because it is silent. With `ADD` and `SUB` swapped, a `.cvm1` built before the swap
that prints 40 + 2 prints 38, with no error.

## Approach

`crates/crush-lang-sdk/tests/instruction_set_ledger.rs`, on top of
[api-drift](https://github.com/nixpt/api-drift):

- **CVM1:** reads the opcodes from `bytecode.rs` with `syn` and cross-checks them
  with the running `operand_kind` over all 256 bytes; records the bytes the assembler
  writes for one instruction of each operand kind.
- **CASM:** reads the instruction names and their fields from the `match` in
  `casm_to_vm`, the lowering a `.casm` goes through to run, then lowers a few samples
  of each and one small program, and records the assembly and the capabilities it
  declares. Code outside that `match` may not handle instructions. `Instruction::to_opcode` is not used: outside
  tests only crush-ptx calls it, for jumps, and it lacks six instructions the frontend emits
  (`make_closure`, `call_value`, `cell_new`, `load_cell`, `store_cell`, `map_keys`).
- compares both, and the format version constants, with `api-drift/*.snapshot.json`;
- fails on any difference until `api-drift/ledger.jsonl` has a note for it, and says
  when the format version did not move along.

Changed or removed is rated Breaking, added Warning (older runtimes refuse it).

## Definition of done

- [x] Adding, removing and renumbering an opcode, and adding, removing, renaming and
      re-fielding a CASM instruction, each fail with a message that names it and gives
      the command to record it
- [x] An instruction change with no format version change is called out
- [x] Undoing a recorded change, an empty note and a hand-edited snapshot or version
      label fail too
- [x] After a merge conflict in `api-drift/` the message says how to recover
- [x] `cargo test -p crush-vm -p casm`, the SDK tests and clippy green

## Not here

- A change that shows only for a value or a sequence of instructions that no sample has.
- Whether v0.14.0 should have bumped a format version. §4.5 rules a new opcode a
  minor format bump, and CVM1 has no minor number.
- The containers: a renamed JSON field, another MessagePack encoding or a changed
  `.cvm1` header passes this test. Real files from older releases that must still
  load and run would catch those (F5).
- FastVM and the JIT, AOT and PTX, which lower CASM with their own tables.
- The CASM spec (`crates/casm/specs/casm_v1.0.md`, F4) does not mention most
  instructions. The CASM snapshot is the list a check for that could compare with.
- `crates/crush-vm/opcodes.json`, an older opcode table with no `SCOPE_*`, closure or
  COSM opcodes. Nothing checks it against `bytecode.rs`.
