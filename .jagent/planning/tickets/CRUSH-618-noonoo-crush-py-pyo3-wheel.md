# CRUSH-618: noonoo-crush-py — PyO3 wheel for running Crush against a live noonoo DOM

**Status:** in-progress
**Category:** python-bindings

## Summary

Add `crates/noonoo-crush-py`: a new standalone PyO3 crate (excluded from the
workspace, same as `crush-vm-py`) that builds a `noonoo_crush` Python wheel.

The wheel exposes one function:

```python
noonoo_crush.run_with_dom(blob: bytes, html: str, **quotas) -> dict
```

It parses `html` into a real noonoo `Document`, wires the full `dom.*`
capability suite to that document, runs the CVM1 blob via `crush-vm`'s
`run_with_caps`, serialises the modified document back to HTML, and returns
the standard `crush_vm.run_blob` result dict plus a `"html"` key.

## Motivation

`crush-vm-py` already lets Python run Crush programs. The missing piece was
the other direction of the noonoo/arniko bridge: a Crush program that queries
and mutates a live HTML document, with the result visible from Python.
This wheel closes that gap, making the full `crush ↔ noonoo ↔ Python` loop
usable from a plain `pip install`.

## Files changed

- `crates/noonoo-crush-py/Cargo.toml` — excluded cdylib crate
- `crates/noonoo-crush-py/pyproject.toml` — maturin build config
- `crates/noonoo-crush-py/src/lib.rs` — PyO3 bindings + dom cap implementations
- `crates/noonoo-crush-py/README.md`
- `crates/noonoo-crush-py/tests/test_wheel.py` — Python smoke tests
- `crates/noonoo-crush-py/tests/fixtures/` — shared CVM1 blobs (from crush-vm-py)
- `crates/noonoo-crush-py/examples/dom_demo.py` — end-to-end demo
- `Cargo.toml` — added `crates/noonoo-crush-py` to workspace `exclude`

## DOM caps implemented

| cap | args | returns |
|-----|------|---------|
| `dom.query` | selector | int (node_id) or null |
| `dom.text` | target | str |
| `dom.inner_html` | target | str |
| `dom.tag` | target | str or null |
| `dom.set_text` | target, text | nothing |
| `dom.set_attr` | target, name, value | nothing |

A target is a CSS selector string (first match) or an integer node_id from
`dom.query`.

## Not in scope

- `dom.set_style` / `dom.remove_style` — needs `noonoo-caps::GatedMutator`;
  deferred until noonoo-caps API is stabilised in a follow-up.
- `dom.query_all` — returns an array; deferred (array → Python list conversion
  works in `value_to_py` but the cap itself wasn't needed for the initial demo).
- `arniko.*` caps — `arniko-crush 0.3.x` is pinned to `crush-vm 0.8` which
  conflicts with 0.13. Needs a re-publish of arniko-crush against 0.13.
- CI wheel build job — tracked as a follow-up (see CRUSH-285 for the
  crush-vm-py equivalent).

## Dependencies (crates.io)

- `crush-vm = "0.13"` — same version as crush-vm-py
- `noonoo-dom = "0.21"`, `noonoo-html = "0.21"`, `noonoo-query = "0.21"`
- `pyo3 = "0.23"` — abi3 stable ABI wheel (Python 3.11+)
