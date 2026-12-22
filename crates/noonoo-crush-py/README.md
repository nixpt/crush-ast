# noonoo-crush-py

PyO3 bindings: run a CVM1 Crush program against a live [noonoo](https://github.com/nixpt/noonoo) DOM.
Builds the `noonoo_crush` Python wheel.

## What it does

```python
import noonoo_crush

result = noonoo_crush.run_with_dom(
    cvm1_blob,          # bytes — a compiled .cvm1 binary
    html_string,        # str   — the document the program will read/mutate
    allowed_caps=[      # optional allowlist (same as crush_vm.run_blob)
        "io.print",
        "dom.query", "dom.text", "dom.set_text", "dom.set_attr",
    ],
)

print(result["output"])   # everything the program printed
print(result["html"])     # the full serialized noonoo document after the run
```

The `result` dict has the same keys as `crush_vm.run_blob` plus `"html"`:

| key | type | meaning |
|-----|------|---------|
| `output` | `str` | everything the program printed to `io.print` |
| `result` | any | top of the value stack (`None` if empty) |
| `return_value` | any | explicit `return` value, or `None` |
| `stack` | `list` | full value stack at halt |
| `steps` | `int` | VM instructions executed |
| `halted` | `bool` | `True` if the program reached `HALT` normally |
| `html` | `str` | serialized noonoo document after the program ran |

## DOM capabilities

The following `dom.*` capabilities are automatically registered:

| cap | args | returns |
|-----|------|---------|
| `dom.query` | `selector: str` | `int` (node\_id) or `null` |
| `dom.text` | `target: str\|int` | `str` |
| `dom.inner_html` | `target: str\|int` | `str` |
| `dom.tag` | `target: str\|int` | `str` or `null` |
| `dom.set_text` | `target: str\|int, text: str` | nothing |
| `dom.set_attr` | `target: str\|int, name: str, value: str` | nothing |

A *target* is either a CSS selector string (first match) or an integer
`node_id` returned by a previous `dom.query` call.

## Crush example

```
# demo.crush — compiled with:  crush build demo.crush --emit vm -o demo.cvm1
let id = dom.query("h1")
dom.set_text(id, "Hello from Crush!")
dom.set_attr(id, "class", "crush-title")
io.print("tag: " + dom.tag("h1"))
```

```python
import noonoo_crush
from pathlib import Path

result = noonoo_crush.run_with_dom(
    Path("demo.cvm1").read_bytes(),
    "<html><body><h1>Original</h1></body></html>",
)
print(result["html"])
# <html><head></head><body><h1 class="crush-title">Hello from Crush!</h1></body></html>
```

## Building the wheel

```bash
cd crates/noonoo-crush-py
maturin build --release
pip install target/wheels/noonoo_crush-*.whl
```

## Tests

The crate has no Rust unit tests (it is a `cdylib` excluded from the workspace,
so `cargo test --workspace` never reaches it). There is a Python smoke-test
suite that runs against an installed wheel:

```bash
maturin build --release
pip install target/wheels/noonoo_crush-*.whl
python crates/noonoo-crush-py/tests/test_wheel.py
```

Tests that compile Crush source (the DOM mutation tests) need `crush` on PATH —
the prebuilt binary from the latest release. Tests that only use the
pre-assembled `.cvm1` fixtures work without it.

## Relationship to `crush-vm-py`

| | `crush-vm-py` | `noonoo-crush-py` |
|---|---|---|
| Python module | `crush_vm` | `noonoo_crush` |
| Main function | `run_blob(blob, ...)` | `run_with_dom(blob, html, ...)` |
| DOM caps | — | `dom.query/text/tag/inner_html/set_text/set_attr` |
| Returns HTML | — | ✓ `result["html"]` |
| Crush-vm version | 0.13 | 0.13 |
| noonoo version | — | 0.21 |

Both wheels can be installed side-by-side. `crush_vm.run_blob` is lower-level
(no DOM, but accepts `host_caps` for custom Python callables);
`noonoo_crush.run_with_dom` wires up a real noonoo document automatically.

## Why `arniko-crush` is not bridged here

`arniko-crush 0.3.x` was published against `crush-vm 0.8`, which conflicts
with the `crush-vm 0.13` this wheel uses. The arniko component caps
(`arniko.button`, `arniko.card`, …) are HTML string generators with no VM
version dependency — they can be bridged via `crush_vm.run_blob`'s `host_caps`
parameter from pure Python once arniko-crush is re-published against 0.13.

## Ticket

CRUSH-618
