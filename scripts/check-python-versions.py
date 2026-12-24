#!/usr/bin/env python3
"""Check that the Python packages carry the workspace version.

    scripts/check-python-versions.py            # check
    scripts/check-python-versions.py --write    # copy the workspace version in

Covers every crate with a pyproject.toml (crush-python, crush-vm-py). maturin
takes a wheel's version from the crate's Cargo.toml when pyproject.toml lists it
as dynamic, so there is one number to keep right per crate.

Fails (exit 1) when pyproject.toml has a version of its own, or when a crate is
ahead of the workspace.

Warns (exit 0) when a crate that can't inherit the version is behind.
crush-vm-py is outside the workspace, so its Cargo.toml needs a literal, and the
version bump happens at merge time, outside the pull request. Failing on that
lag would turn every open pull request red after every merge. Once the bump runs
this script with --write, make it an error.

--write needs the sibling `buckets` checkout, because cargo refreshes the
crate's lockfile.
"""

import argparse
import os
import pathlib
import re
import subprocess
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent


def annotate(level, path, message):
    shown = path.relative_to(ROOT)
    if os.environ.get("GITHUB_ACTIONS") == "true":
        print(f"::{level} file={shown}::{message}")
    else:
        print(f"{level}: {shown}: {message}")


def numbers(version):
    """The release part, for ordering: `0.15.5` -> (0, 15, 5)."""
    return tuple(int(part) for part in version.split("-")[0].split("."))


def write_version(manifest, version):
    """Replace the literal under [package] and refresh the crate's lockfile."""
    text, count = re.subn(
        r'(?ms)(^\[package\]$(?:(?!^\[).)*?^version = ")[^"]*(")',
        rf"\g<1>{version}\g<2>",
        manifest.read_text(),
        count=1,
    )
    if count != 1:
        sys.exit(f"no literal version under [package] in {manifest}")
    manifest.write_text(text)
    subprocess.run(
        ["cargo", "metadata", "--format-version", "1"],
        cwd=manifest.parent,
        stdout=subprocess.DEVNULL,
        check=True,
    )


def check(pyproject, workspace, write):
    """True unless this package's version is wrong in a way that must be fixed."""
    project = tomllib.loads(pyproject.read_text())["project"]
    if "version" in project or "version" not in project.get("dynamic", []):
        annotate(
            "error",
            pyproject,
            "has its own version; use dynamic = [\"version\"] so maturin reads Cargo.toml",
        )
        return False

    manifest = pyproject.parent / "Cargo.toml"
    version = tomllib.loads(manifest.read_text())["package"]["version"]
    if version == {"workspace": True} or version == workspace:
        print(f"ok: {manifest.relative_to(ROOT)} ({workspace})")
        return True
    if write:
        write_version(manifest, workspace)
        print(f"wrote: {manifest.relative_to(ROOT)} {version} -> {workspace}")
        return True

    message = (
        f"is {version}, the workspace is {workspace}: "
        "run 'python3 scripts/check-python-versions.py --write'"
    )
    behind = numbers(version) <= numbers(workspace)
    annotate("warning" if behind else "error", manifest, message)
    return behind


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--write", action="store_true", help="copy the workspace version in")
    args = parser.parse_args()

    root = tomllib.loads((ROOT / "Cargo.toml").read_text())
    workspace = root["workspace"]["package"]["version"]
    packages = sorted(ROOT.glob("crates/*/pyproject.toml"))
    results = [check(path, workspace, args.write) for path in packages]
    sys.exit(0 if all(results) else 1)


if __name__ == "__main__":
    main()
