# CRUSH-693 — Rust walker: reject extern "C" fn / unsafe fn / #[link] / #[no_mangle] / #[export_name]

| Field | Value |
|-------|-------|
| **ID** | CRUSH-693 |
| **Issue** | https://github.com/nixpt/crush-ast/issues/693 |
| **Priority** | P3 |
| **Status** | Backlog |
| **Phase** | Rust walker |
| **Assignee** | unassigned |
| **Dependencies** | — |
| **Estimated effort** | S |
| **Found by** | gorkhali (CRUSH-PYHOST security review, #684) |

## Problem

The Rust walker should reject FFI/linkage items instead of lowering them as plain functions: `extern "C" fn`, `unsafe fn`, `#[link]`, `#[no_mangle]` and `#[export_name]`.

Today they compile as ordinary Crush functions. That grants no extra authority, but it misrepresents the source. Reject them loudly, the way `unsafe {}` blocks and `extern` blocks already are, and add tests.

Found in the CRUSH-PYHOST walker review by **gorkhali** (see #684).

## Success criteria

- [ ] Each of the five forms is a compile error with line:col
- [ ] Tests alongside the existing unsafe/extern block rejections

## Notes

Detailed reproductions are kept in the private review (not in this repo). Blocks the first crush-vm PyPI release
where noted in docs/research/CRUSH-PYHOST.md.
