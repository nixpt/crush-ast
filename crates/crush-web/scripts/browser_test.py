#!/usr/bin/env python3
"""Play blackjack_interactive.crush in headless Chromium via crush-web, run a
lowered @python block (CRUSH-272), and run a session granted `fs` (#534).

usage: browser_test.py <site-dir>   (a dir holding index.html, pkg/, fixtures/;
                                     scripts/browser-test.sh stages one)

Serves <site-dir> on a free localhost port, loads index.html?auto (one scripted
round through `Session`, and the same answers through `execute_with`), prints
both transcripts, and exits non-zero unless the session paused for input before
every answer, finished after the last one, and printed exactly what the
one-shot run printed. The server is a child process and is always terminated.
"""
import json
import socket
import subprocess
import sys
import time

from playwright.sync_api import sync_playwright


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def main(site):
    port = free_port()
    server = subprocess.Popen(
        [sys.executable, "-m", "http.server", str(port), "--bind", "127.0.0.1", "--directory", site],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        time.sleep(0.5)
        with sync_playwright() as p:
            browser = p.chromium.launch()
            page = browser.new_page()
            errors = []
            page.on("pageerror", lambda e: errors.append(f"page error: {e}"))
            page.goto(f"http://127.0.0.1:{port}/index.html?auto")
            page.wait_for_function("window.__crushResults !== undefined", timeout=30000)
            data = page.evaluate("window.__crushResults")
            ua = page.evaluate("navigator.userAgent")
            browser.close()
    finally:
        server.terminate()
        server.wait(timeout=10)

    reports = data["session"]["reports"]
    transcript = data["session"]["transcript"]
    one_shot = data["executeWith"]
    print(f"# {ua}")
    for answer, report in zip([None] + data["answers"], reports):
        if answer is not None:
            print(f"> {answer}")
        print(report["output"], end="")
        print(f"[{report['status']}, steps={report['steps']}]")
    print("# execute_with:", json.dumps({k: v for k, v in one_shot.items() if k != "output"}))
    print(one_shot["output"], end="")

    failures = list(errors)
    statuses = [r["status"] for r in reports]
    want = ["need_input"] * len(data["answers"]) + ["done"]
    if statuses != want:
        failures.append(f"session statuses {statuses}, expected {want}")
    if "".join(r["output"] for r in reports) != transcript:
        failures.append("per-call outputs don't add up to the transcript")
    if not one_shot["ok"]:
        failures.append(f"execute_with failed: {one_shot.get('error')}")
    if one_shot["output"] != transcript:
        failures.append("execute_with output differs from the session transcript")
    for needle in ("Dealing (bet: $10)...", "Drew: ", "You stand at ", "You leave the table with $"):
        if needle not in transcript:
            failures.append(f"transcript lacks {needle!r}")
    # CRUSH-272: an @python block lowered into the program runs with no grant
    # and no executor; one the walker can't lower is a compile error.
    lowered, refused = data["lowered"], data["loweredRefused"]
    print("# lowered @python:", json.dumps(lowered))
    if not lowered["ok"] or lowered["output"] != "125\n3\n2\n":
        failures.append(f"lowered @python block: {lowered}")
    if refused["ok"] or "class definitions" not in refused.get("error", ""):
        failures.append(f"unlowerable @python block was not refused: {refused}")
    # Numbers of 2^32 and up don't wrap to small ones (wasm32's usize is 32 bits).
    big = data["bigNumbers"]
    want_big = "out of range\nout of range\nhello\n[]\n[]\n[[1, 2, 3]]\n[l1, l2]\n[l1, l2]\n6\n0\n"
    if not big["ok"] or big["output"] != want_big:
        failures.append(f"numbers past 2^32: {big}")
    # #534: a session granted `fs` runs (it used to abort with "unreachable"),
    # and `fs.stat`'s modified time is the browser's clock, not a constant.
    fs_run = data["fsSession"]
    print("# fs session:", json.dumps(fs_run))
    report = fs_run.get("report")
    if report is None:
        failures.append(f"fs session threw: {fs_run.get('thrown')}")
    elif report["status"] != "done" or not report["output"].startswith("1\nhello\n5\n"):
        failures.append(f"fs session: {report}")
    else:
        modified = int(report["output"].split("\n")[3])
        if not fs_run["before"] // 1000 <= modified <= fs_run["after"] // 1000:
            failures.append(
                f"fs.stat modified {modified} is not the browser clock "
                f"({fs_run['before'] // 1000}..{fs_run['after'] // 1000})"
            )
    # Source nested too deeply, or chained too long, is refused, and the module
    # survives it.
    for i, case in enumerate(data["deep"]):
        if case.get("thrown") or case["ok"] or not (
            "maximum nesting depth" in case["error"] or "is too long (limit 1000)" in case["error"]
        ):
            failures.append(f"deeply nested source {i} was not refused: {case}")
        if case["after"].get("output") != "1\n":
            failures.append(f"the module is unusable after deeply nested source {i}: {case['after']}")
    if data["nested"].get("output") != "1\n":
        failures.append(f"200 nested parentheses did not run: {data['nested']}")
    if data["chained"].get("output") != "900\n":
        failures.append(f"chains of 900 did not run: {data['chained']}")
    for f in failures:
        print("FAIL", f, file=sys.stderr)
    print("PASS" if not failures else f"{len(failures)} failure(s)", file=sys.stderr)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
