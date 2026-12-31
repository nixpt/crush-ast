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

`crates/crush-vm/tests/instruction_set_ledger.rs`, on top of
[api-drift](https://github.com/nixpt/api-drift):

- reads the CVM1 opcodes from `bytecode.rs` and the CASM instructions from
  `Instruction::to_opcode`, with `syn`, and cross-checks both against the running
  code (`operand_kind` over all 256 bytes, `to_opcode` for every name), so an
  instruction can't be missing because nobody listed it;
- compares them, and the format version constants, with `api-drift/*.snapshot.json`;
- fails on any difference until `api-drift/ledger.jsonl` has a note for it, and says
  when the format version did not move along.

Changed or removed is rated Breaking, added Warning (older runtimes refuse it).

## Definition of done

- [x] Adding, removing and renumbering an instruction each fail with a message that
      names it and gives the command to record it (tried on CVM1 and CASM)
- [x] An opcode change with no format version change is called out
- [x] Undoing a recorded change, an empty note and a hand-edited snapshot fail too
- [x] `cargo test -p crush-vm -p casm` and clippy green

## Not here

- Whether v0.14.0 should have bumped a format version. §4.5 rules a new opcode a
  minor format bump, and CVM1 has no minor number.
- The CASM spec (`crates/casm/specs/casm_v1.0.md`, F4) does not mention most
  instructions. The CASM snapshot is the list a check for that could compare with.
- What an instruction does, and the `.cvms` mnemonics.
