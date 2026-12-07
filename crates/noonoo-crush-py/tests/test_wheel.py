#!/usr/bin/env python3
"""Smoke tests for the `noonoo_crush` wheel.

Build and install first:

    cd crates/noonoo-crush-py
    maturin build --release
    pip install target/wheels/noonoo_crush-*.whl
    python crates/noonoo-crush-py/tests/test_wheel.py

The CVM1 fixtures under tests/fixtures/ are shared with crush-vm-py.
The HTML fixture is an inline string — no extra files needed.
"""
from __future__ import annotations

import sys
from pathlib import Path

try:
    import noonoo_crush
except ImportError:
    print("SKIP: noonoo_crush wheel not installed", file=sys.stderr)
    raise SystemExit(0)

FIXTURES = Path(__file__).parent / "fixtures"
HTML = """
<html><body>
  <h1>Original</h1>
  <p>A paragraph.</p>
  <ul><li>Item one</li><li>Item two</li></ul>
</body></html>
"""


def _blob(name: str) -> bytes:
    return (FIXTURES / name).read_bytes()


def test_result_keys():
    r = noonoo_crush.run_with_dom(_blob("print_hi.cvm1"), HTML)
    assert set(r) == {
        "output", "result", "return_value", "stack", "steps", "halted", "html",
    }, sorted(r)
    assert r["output"] == "hi"
    assert r["halted"] is True
    assert isinstance(r["html"], str)
    assert "<html" in r["html"]


def test_dom_query_returns_node_id():
    """dom.query returns an integer node_id when the selector matches."""
    from pathlib import Path
    import crush_vm, tempfile, subprocess, os

    # Build a tiny CVM1 that calls dom.query and returns the id.
    # We use the prebuilt binary if it exists on PATH, otherwise skip.
    crush_bin = _find_crush()
    if crush_bin is None:
        print("SKIP test_dom_query_returns_node_id: crush binary not on PATH")
        return

    src = "let id = dom.query(\"h1\")\nreturn id\n"
    with tempfile.TemporaryDirectory() as d:
        src_path = Path(d) / "q.crush"
        out_path = Path(d) / "q.cvm1"
        src_path.write_text(src)
        r = subprocess.run(
            [crush_bin, "build", str(src_path), "--emit", "vm", "-o", str(out_path)],
            capture_output=True,
        )
        if r.returncode != 0:
            print(f"SKIP test_dom_query_returns_node_id: crushc failed: {r.stderr.decode()}")
            return
        blob = out_path.read_bytes()

    result = noonoo_crush.run_with_dom(
        blob, HTML, allowed_caps=["dom.query"]
    )
    assert isinstance(result["return_value"], int), result
    assert result["return_value"] > 0


def test_dom_mutation_reflected_in_html():
    """dom.set_text and dom.set_attr changes appear in result['html']."""
    crush_bin = _find_crush()
    if crush_bin is None:
        print("SKIP test_dom_mutation_reflected_in_html: crush binary not on PATH")
        return

    src = (
        "dom.set_text(\"h1\", \"Changed\")\n"
        "dom.set_attr(\"h1\", \"data-ok\", \"yes\")\n"
    )
    with __import__("tempfile").TemporaryDirectory() as d:
        from pathlib import Path
        import subprocess
        sp = Path(d) / "m.crush"
        op = Path(d) / "m.cvm1"
        sp.write_text(src)
        r = subprocess.run(
            [crush_bin, "build", str(sp), "--emit", "vm", "-o", str(op)],
            capture_output=True,
        )
        if r.returncode != 0:
            print(f"SKIP test_dom_mutation_reflected_in_html: {r.stderr.decode()}")
            return
        blob = op.read_bytes()

    result = noonoo_crush.run_with_dom(
        blob, HTML,
        allowed_caps=["dom.set_text", "dom.set_attr"],
    )
    assert "Changed" in result["html"], result["html"]
    assert 'data-ok="yes"' in result["html"], result["html"]
    assert "Original" not in result["html"], result["html"]


def test_bad_blob_raises():
    try:
        noonoo_crush.run_with_dom(b"not a blob", HTML)
    except (RuntimeError, ValueError):
        pass
    else:
        raise AssertionError("bad blob should raise")


def test_html_unmodified_when_no_dom_caps_used():
    r = noonoo_crush.run_with_dom(_blob("print_hi.cvm1"), HTML)
    # The noonoo parser normalises whitespace and adds <head>; the h1/p
    # text should still be present unchanged.
    assert "Original" in r["html"]
    assert "A paragraph" in r["html"]


def _find_crush() -> str | None:
    import shutil
    return shutil.which("crush")


def main() -> int:
    failures = 0
    for name, fn in sorted(globals().items()):
        if not name.startswith("test_") or not callable(fn):
            continue
        try:
            fn()
        except Exception as exc:
            failures += 1
            print(f"FAIL {name}: {type(exc).__name__}: {exc}")
        else:
            print(f"ok   {name}")
    if failures:
        print(f"\n{failures} failure(s)")
        return 1
    print("\nall wheel smoke tests passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
