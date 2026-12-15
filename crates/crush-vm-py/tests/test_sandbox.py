#!/usr/bin/env python3
"""CRUSH-696 prototype: the sandboxed guest (`run_blob_sandboxed`, `SandboxedWorker`).

Needs a wheel built with the `sandbox` feature, the `crush-vm-worker` binary
(`$CRUSH_VM_WORKER`), Linux with unprivileged user namespaces and landlock, and
a delegated cgroup v2 directory in `$ZANDBOX_CGROUP_PARENT` (pass
`cgroup_parent=""` to run without cgroup limits). Anything missing skips.
"""
from __future__ import annotations

import os
import sys
from pathlib import Path

try:
    import crush_vm
except ImportError:
    print("SKIP: crush_vm wheel not installed", file=sys.stderr)
    raise SystemExit(0)

if not hasattr(crush_vm, "run_blob_sandboxed") or not os.environ.get("CRUSH_VM_WORKER"):
    print("SKIP: wheel built without `sandbox`, or $CRUSH_VM_WORKER unset", file=sys.stderr)
    raise SystemExit(0)

FIXTURES = Path(__file__).parent / "fixtures"
CG = os.environ.get("ZANDBOX_CGROUP_PARENT", "")


def _blob(name: str) -> bytes:
    return (FIXTURES / name).read_bytes()


def test_sandboxed_matches_in_process():
    for name in ("print_hi.cvm1", "ret55.cvm1"):
        a = crush_vm.run_blob(_blob(name))
        b = crush_vm.run_blob_sandboxed(_blob(name), cgroup_parent=CG)
        assert a == b, (name, a, b)


def test_persistent_worker_serves_many_runs():
    with crush_vm.SandboxedWorker(cgroup_parent=CG) as w:
        for _ in range(20):
            assert w.run(_blob("ret55.cvm1"))["return_value"] == 55


def test_a_bad_blob_is_a_value_error_not_a_dead_worker():
    with crush_vm.SandboxedWorker(cgroup_parent=CG) as w:
        try:
            w.run(b"not a blob")
        except ValueError:
            pass
        else:
            raise AssertionError("expected ValueError")
        assert w.run(_blob("print_hi.cvm1"))["output"] == "hi"


if __name__ == "__main__":
    for name, fn in sorted(globals().items()):
        if name.startswith("test_") and callable(fn):
            fn()
            print("ok", name)
