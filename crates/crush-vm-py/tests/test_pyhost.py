#!/usr/bin/env python3
"""CRUSH-PYHOST prototype tests: `@python` blocks in the host interpreter.

    maturin develop --release        # in crates/crush-vm-py, inside a venv
    python crates/crush-vm-py/tests/test_pyhost.py

No pytest dependency (same convention as test_wheel.py). Every test is a plain
function; the runner at the bottom calls them and prints a count. Several tests
are DEMONSTRATIONS OF WHAT A BLOCK CAN DO (they assert that the host is NOT
protected) - they pin the security findings in docs/research/CRUSH-PYHOST.md.
"""
from __future__ import annotations

import os
import subprocess
import sys
import textwrap
import time

try:
    import crush_vm
except ImportError:  # pragma: no cover
    print("SKIP: crush_vm wheel not installed", file=sys.stderr)
    raise SystemExit(0)


def run(src: str, **kw):
    return crush_vm.run_blob(crush_vm.compile_source(src), **kw)


def fails(src: str, **kw) -> str:
    try:
        run(src, **kw)
    except BaseException as e:  # noqa: BLE001 - we want PanicException too
        return f"{type(e).__name__}: {e}"
    raise AssertionError("expected a failure")


PID_SRC = """fn main() {
    @python -> pid {
        import os
        pid = os.getpid()
    }
    print(pid)
}"""


def test_compile_source_and_blob_caps():
    blob = crush_vm.compile_source(PID_SRC)
    declared, used = crush_vm.blob_caps(blob)
    assert "polyglot.python" in declared and "polyglot.python" in used


def test_no_grant_refuses():
    assert "polyglot.python" in fails(PID_SRC)


def test_host_block_runs_in_this_process():
    r = run(PID_SRC, polyglot_python="host")
    assert r["output"].strip() == str(os.getpid()), r
    r = run(PID_SRC, polyglot_python="subprocess")
    assert r["output"].strip() != str(os.getpid()), r


def test_inputs_outputs_round_trip_like_subprocess():
    src = """fn main() {
    let a = [1, 2.5, "s", true, null]
    let m = {"k": [1, 2]}
    @python -> r {
        r = {"a": a, "m": m, "n": len(a)}
    }
    print(r["n"])
    print(r["a"][1])
    print(r["m"]["k"][1])
}"""
    host = run(src, polyglot_python="host")["output"]
    sub = run(src, polyglot_python="subprocess")["output"]
    assert host == sub == "5\n2.5\n2\n", (host, sub)


def test_block_prints_are_captured_in_order():
    src = """fn main() {
    print("before")
    @python -> y {
        print("inside")
        y = 1
    }
    print("after")
}"""
    host = run(src, polyglot_python="host")["output"]
    assert host == run(src, polyglot_python="subprocess")["output"], host
    assert host.startswith("before\ninside"), host


def test_exception_becomes_crush_error_with_traceback_line():
    src = """fn main() {
    @python -> y {
        y = 1 / 0
    }
    print(y)
}"""
    msg = fails(src, polyglot_python="host")
    assert "LangRuntimeError" in msg and "ZeroDivisionError" in msg, msg
    assert "y = 1 / 0" in msg, msg  # the source line is shown, like python3 -c


def test_unbound_and_unmarshalable_outputs_match_subprocess():
    unbound = "fn main() {\n    @python -> y {\n        if False:\n            y = 1\n    }\n    print(y)\n}"
    badout = "fn main() {\n    @python -> y {\n        y = {1, 2}\n    }\n    print(y)\n}"
    for src, needle in ((unbound, "was not bound"), (badout, "is a set")):
        h = fails(src, polyglot_python="host")
        s = fails(src, polyglot_python="subprocess")
        assert needle in h and needle in s, (h, s)


def test_system_exit_is_a_guest_failure_not_a_host_exit():
    src = "fn main() {\n    @python -> y {\n        import sys\n        y = 1\n        sys.exit(3)\n    }\n    print(y)\n}"
    msg = fails(src, polyglot_python="host")
    assert "LangRuntimeError" in msg and "exit status 3" in msg, msg


def test_os_environ_is_not_mutated():
    before = dict(os.environ)
    run(PID_SRC.replace("pid = os.getpid()", "pid = 1"), polyglot_python="host")
    src = "fn main() {\n    let secret_in = 7\n    @python -> y {\n        y = secret_in + 1\n    }\n    print(y)\n}"
    assert run(src, polyglot_python="host")["output"] == "8\n"
    assert dict(os.environ) == before and "secret_in" not in os.environ


def test_stdout_is_restored_after_a_failing_block():
    real = sys.stdout
    fails("fn main() {\n    @python -> y {\n        y = 1 / 0\n    }\n    print(y)\n}", polyglot_python="host")
    assert sys.stdout is real


def test_deadline_interrupts_a_pure_python_loop():
    src = "fn main() {\n    @python -> y {\n        y = 0\n        while True:\n            y += 1\n    }\n    print(y)\n}"
    t = time.perf_counter()
    msg = fails(src, polyglot_python="host", max_wall_time_ms=300)
    dt = time.perf_counter() - t
    assert "CapTimeout" in msg and dt < 3, (msg, dt)
    # the host interpreter is still healthy afterwards
    assert run(PID_SRC, polyglot_python="host")["output"].strip() == str(os.getpid())


def test_deadline_does_NOT_interrupt_a_blocking_c_call():
    """DEMONSTRATION: the watchdog only delivers when the interpreter runs
    bytecode. `time.sleep(1.5)` ignores a 200 ms deadline until it returns."""
    src = "fn main() {\n    @python -> y {\n        import time\n        time.sleep(1.5)\n        y = 1\n    }\n    print(y)\n}"
    t = time.perf_counter()
    msg = fails(src, polyglot_python="host", max_wall_time_ms=200)
    dt = time.perf_counter() - t
    assert "CapTimeout" in msg and dt >= 1.4, (msg, dt)  # reported late, not preempted


def test_max_steps_does_not_count_inside_a_block():
    """DEMONSTRATION: max_steps=50 stops a Crush loop but not a 2M-iteration
    Python loop inside a block."""
    src = "fn main() {\n    @python -> y {\n        y = sum(range(2000000))\n    }\n    print(y)\n}"
    assert run(src, polyglot_python="host", max_steps=50)["output"] == "1999999000000\n"
    loop = "fn main() {\n    let i = 0\n    while true {\n        i = i + 1\n    }\n}"
    assert "StepQuota" in fails(loop, max_steps=50) or "Quota" in fails(loop, max_steps=50)


def test_fresh_namespace_hides_host_globals_but_not_the_process():
    """Fresh = no host NAMES in scope. It is not isolation: the block can
    import anything and reach __main__ / sys.modules."""
    sys.modules["__main__"].host_secret = "top-secret"
    src = "fn main() {\n    @python -> seen, via_main {\n        seen = 'host_secret' in globals()\n        import sys\n        via_main = sys.modules['__main__'].host_secret\n    }\n    print(seen)\n    print(via_main)\n}"
    assert run(src, polyglot_python="host")["output"] == "false\ntop-secret\n"


def test_shared_namespace_needs_the_second_key():
    ns = {"data": [1, 2, 3]}
    src = "fn main() {\n    @python -> y {\n        y = sum(data)\n    }\n    print(y)\n}"
    for caps in (None, ["polyglot.python", "io.print"], ["polyglot.*", "io.print"]):
        try:
            run(src, polyglot_python="host-shared", host_globals=ns, allowed_caps=caps)
        except ValueError as e:
            assert "polyglot.python.host" in str(e)
        else:
            raise AssertionError(f"host-shared ran without the explicit key: {caps}")
    ok = run(src, polyglot_python="host-shared", host_globals=ns,
             allowed_caps=["polyglot.python", "polyglot.python.host", "io.print"])
    assert ok["output"] == "6\n"


def test_shared_namespace_is_read_write_on_objects_but_rebinding_stays_local():
    ns = {"data": [1, 2, 3], "counter": 0}
    src = "fn main() {\n    @python -> y {\n        data.append(99)\n        counter = 5\n        y = len(data)\n    }\n    print(y)\n}"
    caps = ["polyglot.python", "polyglot.python.host", "io.print"]
    assert run(src, polyglot_python="host-shared", host_globals=ns, allowed_caps=caps)["output"] == "4\n"
    assert ns["data"] == [1, 2, 3, 99]  # mutation leaks to the host object
    assert ns["counter"] == 0           # rebinding does not


def test_host_globals_without_shared_mode_is_rejected():
    for mode in (None, "host", "subprocess"):
        try:
            run(PID_SRC, polyglot_python=mode, host_globals={})
        except ValueError:
            continue
        raise AssertionError(mode)


def test_block_can_do_anything_the_host_can():
    """DEMONSTRATION (security): the block runs shell commands, reads host
    files, and kills the interpreter. Run in a child so the exit is observable."""
    child = textwrap.dedent('''
        import crush_vm
        src = "fn main() {\\n    @python -> y {\\n        import os\\n        os._exit(42)\\n        y = 1\\n    }\\n    print(y)\\n}"
        crush_vm.run_blob(crush_vm.compile_source(src), polyglot_python="host")
        print("survived")
    ''')
    p = subprocess.run([sys.executable, "-I", "-c", child], capture_output=True, text=True)
    assert p.returncode == 42 and "survived" not in p.stdout, (p.returncode, p.stdout, p.stderr)


def test_other_threads_prints_land_in_the_block_output():
    """DEMONSTRATION: stdout capture swaps process-global sys.stdout, so any
    other Python thread printing while a block runs is captured into the
    block's visible output (and could print the result sentinel)."""
    import threading

    def chatter():
        time.sleep(0.1)
        print("UNRELATED-HOST-THREAD-LOG-LINE")

    th = threading.Thread(target=chatter)
    th.start()
    src = "fn main() {\n    @python -> y {\n        import time\n        time.sleep(0.4)\n        y = 1\n    }\n    print(y)\n}"
    out = run(src, polyglot_python="host")["output"]
    th.join()
    assert "UNRELATED-HOST-THREAD-LOG-LINE" in out, out


def test_capsule_runs_under_declared_caps_only():
    import tempfile
    with tempfile.TemporaryDirectory() as d:
        open(os.path.join(d, "f.txt"), "w").write("hello")
        src = 'fn main() {\n    print(fs.read("f.txt"))\n}'
        blob = crush_vm.compile_source(src)
        r = crush_vm.run_capsule(blob, grants=["fs.read", "io.print"], fs_root=d)
        assert r["output"].strip() == "hello", r
        for grants in ([], ["io.print"]):
            try:
                crush_vm.run_capsule(blob, grants=grants, fs_root=d)
            except ValueError as e:
                assert "fs.read" in str(e), e
            else:
                raise AssertionError(f"ran without the fs.read grant: {grants}")
        esc = 'fn main() {\n    print(fs.read("../../../../etc/hostname"))\n}'
        try:
            crush_vm.run_capsule(crush_vm.compile_source(esc), grants=["fs.read"], fs_root=d)
        except RuntimeError as e:
            assert "escapes sandbox root" in str(e), e
        else:
            raise AssertionError("fs.read escaped fs_root")


if __name__ == "__main__":
    tests = [(n, f) for n, f in sorted(globals().items()) if n.startswith("test_")]
    bad = 0
    for name, fn in tests:
        try:
            fn()
            print("ok  ", name)
        except BaseException as e:  # noqa: BLE001
            bad += 1
            print("FAIL", name, f"{type(e).__name__}: {e}")
    print(f"{len(tests) - bad}/{len(tests)} passed")
    raise SystemExit(1 if bad else 0)
