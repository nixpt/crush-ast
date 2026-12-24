#!/usr/bin/env python3
"""Check the Cargo.lock of every crate the root workspace excludes.

    scripts/check-excluded-locks.py            # check, leave the tree unchanged
    scripts/check-excluded-locks.py --write    # same check, keep the refreshed locks

An excluded crate (crush-web, crush-vm-py) is its own workspace root with its
own Cargo.lock, so nothing that builds the main workspace notices when that
lock goes stale. This lets cargo resolve each one and compares the result with
what is committed.

Fails (exit 1) when the resolve changed: a registry package added, removed or
moved to another version, a new path crate, a different dependency list. A
`--locked` build of that crate would refuse to start, as v0.15.0's web package
did. Fix: run with --write and commit the lock.

Warns (exit 0) when only the versions of our own path crates are behind. The
version bump happens at merge time, outside the pull request, and refreshes
the root Cargo.lock only. Failing on that lag would turn every open pull
request red after every merge. Once the bump refreshes these locks too, make
this an error.

Needs the sibling `buckets` checkout, like any other cargo command here.
"""

import argparse
import os
import pathlib
import subprocess
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent


def packages(lock_text):
    """(name, version-or-None, source) -> entry, path crates without a version.

    A path crate has no `source`; its version is only a copy of the one in its
    Cargo.toml, so it is returned separately.
    """
    entries, path_versions = {}, {}
    for pkg in tomllib.loads(lock_text).get("package", []):
        pkg = dict(pkg)
        if "source" not in pkg:
            path_versions[pkg["name"]] = pkg.pop("version")
        entries[(pkg["name"], pkg.get("version", ""), pkg.get("source", ""))] = pkg
    return entries, path_versions


def label(key):
    name, version, source = key
    return f"{name} {version}" if source else f"{name} (path crate)"


def annotate(level, lock, message):
    if os.environ.get("GITHUB_ACTIONS") == "true":
        print(f"::{level} file={lock}::{message}")
    else:
        print(f"{level}: {lock}: {message}")


def check(crate, write):
    """True unless the committed lock no longer resolves as it is."""
    lock = ROOT / crate / "Cargo.lock"
    shown = lock.relative_to(ROOT)
    if not lock.is_file():
        annotate("error", shown, "missing; commit a lockfile for this excluded crate")
        return False

    committed = lock.read_text()
    # `metadata` resolves and rewrites the lock with the smallest change that
    # satisfies the manifests; it compiles nothing.
    try:
        run = subprocess.run(
            ["cargo", "metadata", "--format-version", "1"],
            cwd=ROOT / crate,
            stdout=subprocess.DEVNULL,
        )
        resolved = lock.read_text()
    finally:
        if not write:
            lock.write_text(committed)
    if run.returncode != 0:
        annotate("error", shown, "cargo could not resolve this crate (see above)")
        return False

    old, old_versions = packages(committed)
    new, new_versions = packages(resolved)
    if old != new:
        for key in sorted(old.keys() - new.keys()):
            print(f"  - {label(key)}")
        for key in sorted(new.keys() - old.keys()):
            print(f"  + {label(key)}")
        for key in sorted(k for k in old.keys() & new.keys() if old[k] != new[k]):
            print(f"  ~ {label(key)}: dependencies or checksum differ")
        annotate(
            "error",
            shown,
            "stale: run 'python3 scripts/check-excluded-locks.py --write' and commit the lock",
        )
        return False

    behind = {n: v for n, v in old_versions.items() if new_versions[n] != v}
    if behind:
        name, version = next(iter(behind.items()))
        annotate(
            "warning",
            shown,
            f"{len(behind)} path crate(s) still at an older version "
            f"({name} {version}, now {new_versions[name]}); a --locked build needs the refresh",
        )
    else:
        print(f"ok: {shown}")
    return True


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--write", action="store_true", help="keep the refreshed lockfiles")
    args = parser.parse_args()

    crates = tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"]["exclude"]
    results = [check(crate, args.write) for crate in crates]
    sys.exit(0 if all(results) else 1)


if __name__ == "__main__":
    main()
