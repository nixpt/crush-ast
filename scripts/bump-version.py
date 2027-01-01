#!/usr/bin/env python3
"""Bump crush-ast's version, commit it and tag it (CRUSH-806).

    scripts/bump-version.py [auto|patch|minor|major] [--dry-run] [--no-push]

Run from the repository root, on main, with a clean tree. Used by
.github/workflows/release.yml after every merge; it also works by hand.

What it does:
  1. Picks the bump. `auto` (the default) is patch, raised to minor when a PR
     merged since the last tag carries the `release:minor` label (read with
     `gh api`; needs GH_TOKEN and REPO or GITHUB_REPOSITORY). There is no major
     label: 1.0.0 is cut only on purpose, by running it with `major`. If main already ends in a `chore(release):` commit,
     nothing was merged since the last bump and it exits without doing anything.
  2. Computes the next version from the higher of [workspace.package] version
     and the newest vX.Y.Z tag, so it never mints a tag that already exists
     (tags can be ahead of Cargo.toml, e.g. after the v0.16.9..v0.16.26 backfill).
  3. Writes the new version to:
       - [workspace.package] version in the root Cargo.toml;
       - every `version = "..."` pin on a workspace member in any tracked
         Cargo.toml, renamed deps (`alias = { package = "member", ... }`) included;
       - the [package] version of a crate outside the workspace that sets
         `[package.metadata.bump-version] follow-workspace = true` (crush-vm-py);
         crush-web keeps a version of its own;
       - those crates' entries in the root Cargo.lock and in the Cargo.lock of
         each excluded crate (crush-vm-py, crush-web).
  4. Adds `## [X.Y.Z] - date` to CHANGELOG.md, below the hand-written
     [Unreleased] entries, listing the titles of the PRs merged since the last
     tag. A minor or major bump (the release cut) moves the [Unreleased] entries
     into the new section as well.
  5. Checks its own work: no member pin may be left on another version, and when
     cargo and the sibling ../buckets checkout are there, cargo resolves each
     workspace (its lock is put back afterwards) and must agree with the bump on
     our own crates' versions. Any other difference from cargo's lock is drift
     the bump did not cause, e.g. a newer ../buckets (the run after #880), and
     only warns. Online: a fresh CI runner has no registry cache, and offline
     resolution fails on any crates.io dependency (the run after #879). Any
     failure stops it before the commit.
  6. Commits `chore(release): vX.Y.Z [skip ci]`, tags that commit vX.Y.Z, then
     pushes the commit and, only once the commit is on origin, the tag. A
     refused push (main moved meanwhile) leaves no tag on origin and exits 3, so
     the caller can retry on the new main.

--dry-run prints the plan and the files it would change, and writes nothing.
--no-push commits and tags locally only.
Under GitHub Actions it writes `version=` and `skipped=` to $GITHUB_OUTPUT.
"""
from __future__ import annotations

import datetime
import os
import re
import subprocess
import sys
import tomllib
from pathlib import Path

ROOT = Path.cwd()
BOT_NAME = "crush-ast-release"
BOT_EMAIL = "release@crush-ast.local"
REFUSED_PUSH = 3


def git(*args: str, check: bool = True) -> str:
    r = subprocess.run(["git", *args], capture_output=True, text=True)
    if check and r.returncode != 0:
        sys.exit(f"git {' '.join(args)}: {r.stderr.strip()}")
    return r.stdout.strip()


def log(msg: str) -> None:
    print(f"bump-version: {msg}", file=sys.stderr)


def vkey(v: str) -> tuple[int, int, int]:
    a, b, c = (int(x) for x in v.split("."))
    return a, b, c


def gh_output(**kv: str) -> None:
    path = os.environ.get("GITHUB_OUTPUT")
    if path:
        with open(path, "a") as f:
            for k, v in kv.items():
                f.write(f"{k}={v}\n")


# ── what shares the version ──────────────────────────────────────────────────

def workspace_members(root_toml: dict) -> list[Path]:
    dirs: list[Path] = []
    for pat in root_toml["workspace"]["members"]:
        dirs += sorted(p for p in ROOT.glob(pat) if (p / "Cargo.toml").is_file())
    return dirs


def versioned_crates(root_toml: dict) -> tuple[set[str], list[Path]]:
    """Names of every crate on the workspace version, and the manifests outside
    the workspace whose own [package] version follows it. A member with a
    version of its own (xtask, 0.1.0) is left alone."""
    names = set()
    for d in workspace_members(root_toml):
        pkg = tomllib.loads((d / "Cargo.toml").read_text())["package"]
        if pkg.get("version") == {"workspace": True}:
            names.add(pkg["name"])
    followers = []
    for rel in root_toml["workspace"].get("exclude", []):
        m = ROOT / rel / "Cargo.toml"
        if not m.is_file():
            continue
        pkg = tomllib.loads(m.read_text())["package"]
        if pkg.get("metadata", {}).get("bump-version", {}).get("follow-workspace") is True:
            names.add(pkg["name"])
            followers.append(m)
    return names, followers


# ── edits (line-based, so formatting and comments stay as they are) ─────────

DEP_LINE = re.compile(r'^(\s*)([A-Za-z0-9_-]+)(\s*=\s*\{.*)$')
VERSION_FIELD = re.compile(r'(\bversion\s*=\s*")[^"]*(")')
PACKAGE_FIELD = re.compile(r'\bpackage\s*=\s*"([^"]+)"')


def member_pins(text: str, names: set[str]):
    """Yield (line index, crate name, pinned version) for inline deps on our crates."""
    for i, line in enumerate(text.split("\n")):
        m = DEP_LINE.match(line)
        if not m or "path" not in m.group(3):
            continue
        v = re.search(r'\bversion\s*=\s*"([^"]*)"', m.group(3))
        if not v:
            continue
        p = PACKAGE_FIELD.search(m.group(3))
        name = p.group(1) if p else m.group(2)
        if name in names:
            yield i, name, v.group(1)


def set_pins(text: str, names: set[str], new: str) -> str:
    lines = text.split("\n")
    for i, _, _ in list(member_pins(text, names)):
        lines[i] = VERSION_FIELD.sub(rf'\g<1>{new}\g<2>', lines[i], count=1)
    return "\n".join(lines)


def set_table_version(text: str, table: str, new: str) -> str:
    """Set `version = "..."` inside [table] (the first one, before the next table)."""
    out, inside, done = [], False, False
    for line in text.split("\n"):
        if re.match(r'^\s*\[', line):
            inside = line.strip() == f"[{table}]"
        elif inside and not done and re.match(r'^\s*version\s*=\s*"', line):
            line = VERSION_FIELD.sub(rf'\g<1>{new}\g<2>', line, count=1)
            done = True
        out.append(line)
    if not done:
        sys.exit(f"no version under [{table}]")
    return "\n".join(out)


def set_lock_versions(text: str, names: set[str], new: str) -> str:
    """In a Cargo.lock, move our own crates (path packages: no `source`) to `new`."""
    blocks = text.split("\n[[package]]\n")
    for i, b in enumerate(blocks):
        name = re.search(r'^name = "([^"]+)"$', b, re.M)
        if name and name.group(1) in names and not re.search(r'^source = ', b, re.M):
            blocks[i] = re.sub(r'^version = "[^"]*"$', f'version = "{new}"', b, count=1, flags=re.M)
    return "\n[[package]]\n".join(blocks)


def changelog(text: str, new: str, lines: list[str], cut: bool) -> str:
    head = re.search(r'^## \[Unreleased\][^\n]*\n', text, re.M | re.I)
    if not head:
        sys.exit("CHANGELOG.md has no ## [Unreleased] heading")
    nxt = re.search(r'^## \[', text[head.end():], re.M)
    end = head.end() + (nxt.start() if nxt else len(text[head.end():]))
    unreleased = text[head.end():end].strip("\n")
    date = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d")
    body = "\n".join(f"- {t}" for t in lines) or "- (no pull requests since the last tag)"
    if cut and unreleased:
        section = f"## [{new}] - {date}\n\n{unreleased}\n\n{body}\n\n"
        return text[:head.end()] + "\n" + section + text[end:]
    keep = f"\n{unreleased}\n\n" if unreleased else "\n"
    return text[:head.end()] + keep + f"## [{new}] - {date}\n\n{body}\n\n" + text[end:]


# ── the bump ─────────────────────────────────────────────────────────────────

def merged_prs(since: str) -> list[tuple[str, str | None, str]]:
    """(sha, PR number or None, title) for each first-parent commit since `since`."""
    out = []
    raw = git("log", "--first-parent", "--reverse", "--format=%H%x1f%s%x1f%b%x1e", f"{since}..HEAD")
    for rec in filter(None, (r.strip("\n") for r in raw.split("\x1e"))):
        sha, subject, body = (rec.split("\x1f") + ["", ""])[:3]
        m = re.match(r'Merge pull request #(\d+) from ', subject)
        if m:
            title = next((l.strip() for l in body.splitlines() if l.strip()), subject)
            out.append((sha, m.group(1), title))
        elif not subject.startswith("chore(release): "):
            out.append((sha, None, subject))
    return out


def labelled_bump(prs: list[tuple[str, str | None, str]]) -> str:
    repo = os.environ.get("REPO") or os.environ.get("GITHUB_REPOSITORY")
    bump = "patch"
    for _, num, _ in prs:
        if not num:
            continue
        if not repo:
            log("no REPO/GITHUB_REPOSITORY: not reading PR labels, assuming patch")
            return bump
        r = subprocess.run(["gh", "api", f"repos/{repo}/issues/{num}/labels", "--jq", ".[].name"],
                           capture_output=True, text=True)
        if r.returncode != 0:
            log(f"could not read the labels of #{num} ({r.stderr.strip()}); counting it as a patch")
            continue
        if "release:minor" in r.stdout.split():
            bump = "minor"
    return bump


def path_versions(lock_text: str) -> dict[str, str]:
    """name -> version of the path packages (no `source`) in a Cargo.lock."""
    out = {}
    for b in lock_text.split("\n[[package]]\n"):
        name = re.search(r'^name = "([^"]+)"$', b, re.M)
        ver = re.search(r'^version = "([^"]+)"$', b, re.M)
        if name and ver and not re.search(r'^source = ', b, re.M):
            out[name.group(1)] = ver.group(1)
    return out


def verify(names: set[str], new: str, manifests: list[Path]) -> None:
    stale = [f"{m.relative_to(ROOT)}:{i + 1}: {n} = {v}"
             for m in manifests for i, n, v in member_pins(m.read_text(), names) if v != new]
    if stale:
        sys.exit("member pins not on the new version:\n  " + "\n  ".join(stale))
    if not (ROOT.parent / "buckets").is_dir() or subprocess.run(["cargo", "--version"], capture_output=True).returncode:
        log("no cargo or no ../buckets: skipping the Cargo.lock check")
        return
    # Let cargo write the lock it wants for each workspace, then put ours back. The bump is wrong
    # only if cargo disagrees with it on our own crates' versions. Any other difference is drift
    # the bump did not cause (most often a newer ../buckets, whose path crates can change their
    # dependencies under us): it must not block a release, so it only warns.
    for d in ["."] + tomllib.loads((ROOT / "Cargo.toml").read_text())["workspace"].get("exclude", []):
        lock = ROOT / d / "Cargo.lock"
        ours = lock.read_text()
        r = subprocess.run(["cargo", "metadata", "--format-version", "1",
                            "--manifest-path", str(ROOT / d / "Cargo.toml")], capture_output=True, text=True)
        cargos = lock.read_text()
        lock.write_text(ours)
        if r.returncode != 0:
            sys.exit(f"cargo cannot resolve {d} after the bump:\n{r.stderr.strip()[-2000:]}")
        want, have = path_versions(cargos), path_versions(ours)
        wrong = [f"{n}: bump wrote {have.get(n)}, cargo wants {want.get(n)}"
                 for n in sorted(names) if (n in want or n in have) and want.get(n) != have.get(n)]
        if wrong:
            sys.exit(f"{d}/Cargo.lock: the bump got our crates' versions wrong:\n  " + "\n  ".join(wrong))
        if cargos != ours:
            log(f"{d}/Cargo.lock differs from what cargo resolves, outside our crates' versions")
            print(f"::warning::{d}/Cargo.lock is out of date for a reason other than the version bump "
                  f"(a newer ../buckets is the usual cause); refresh it in a PR.", flush=True)
    log("every Cargo.lock has our crates at the new version, as cargo resolves them")


def main() -> int:
    args = [a for a in sys.argv[1:] if not a.startswith("--")]
    flags = {a for a in sys.argv[1:] if a.startswith("--")}
    if flags - {"--dry-run", "--no-push", "--help"} or len(args) > 1:
        sys.exit(__doc__)
    if "--help" in flags:
        print(__doc__)
        return 0
    want = args[0] if args else "auto"
    if want not in ("auto", "patch", "minor", "major"):
        sys.exit(f"unknown bump {want!r}: auto, patch, minor or major")
    dry, push = "--dry-run" in flags, "--no-push" not in flags

    if git("status", "--porcelain", "--untracked-files=no"):
        sys.exit("the working tree has changes: commit or stash them first")
    if git("log", "-1", "--format=%s").startswith("chore(release): "):
        log("HEAD is already a release commit: nothing merged since the last bump")
        gh_output(skipped="true")
        return 0

    root_toml = tomllib.loads((ROOT / "Cargo.toml").read_text())
    cur = root_toml["workspace"]["package"]["version"]
    tags = [t[1:] for t in git("tag", "--list", "v*").split() if re.fullmatch(r'v\d+\.\d+\.\d+', t)]
    newest = max(tags, key=vkey)
    last_tag = git("describe", "--tags", "--abbrev=0", "--match", "v[0-9]*.[0-9]*.[0-9]*", "HEAD")
    prs = merged_prs(last_tag)
    bump = labelled_bump(prs) if want == "auto" else want

    base = max(cur, newest, key=vkey)
    a, b, c = vkey(base)
    new = {"patch": f"{a}.{b}.{c + 1}", "minor": f"{a}.{b + 1}.0", "major": f"{a + 1}.0.0"}[bump]
    if new in tags:
        sys.exit(f"v{new} already exists")
    log(f"Cargo.toml {cur}, newest tag v{newest}, last tag on this branch {last_tag}, "
        f"{len(prs)} change(s) since, bump {bump}: v{new}")

    names, followers = versioned_crates(root_toml)
    manifests = [ROOT / p for p in git("ls-files", "*Cargo.toml").split()]
    locks = [ROOT / p for p in git("ls-files", "*Cargo.lock").split()]
    edits: dict[Path, str] = {}
    for m in manifests:
        t = set_pins(m.read_text(), names, new)
        if m == ROOT / "Cargo.toml":
            t = set_table_version(t, "workspace.package", new)
        if m in followers:
            t = set_table_version(t, "package", new)
        edits[m] = t
    for lk in locks:
        edits[lk] = set_lock_versions(lk.read_text(), names, new)
    cl = ROOT / "CHANGELOG.md"
    edits[cl] = changelog(cl.read_text(), new, [t for _, _, t in prs], cut=bump != "patch")
    changed = [p for p, t in edits.items() if t != p.read_text()]

    if dry:
        log("dry run, would change: " + ", ".join(str(p.relative_to(ROOT)) for p in changed))
        return 0
    for p in changed:
        p.write_text(edits[p])
    verify(names, new, manifests)

    env = dict(os.environ, GIT_AUTHOR_NAME=BOT_NAME, GIT_AUTHOR_EMAIL=BOT_EMAIL,
               GIT_COMMITTER_NAME=BOT_NAME, GIT_COMMITTER_EMAIL=BOT_EMAIL)
    subprocess.run(["git", "add", "--", *map(str, changed)], check=True)
    subprocess.run(["git", "commit", "-q", "-m", f"chore(release): v{new} [skip ci]"], check=True, env=env)
    git("tag", f"v{new}")
    log(f"committed and tagged v{new} ({len(changed)} files)")
    if not push:
        gh_output(version=new, skipped="false")
        return 0

    branch = git("rev-parse", "--abbrev-ref", "HEAD")
    if subprocess.run(["git", "push", "-q", "origin", f"HEAD:refs/heads/{branch}"]).returncode != 0:
        git("tag", "-d", f"v{new}")
        log(f"origin refused the bump commit (has {branch} moved?); local tag dropped, nothing pushed")
        return REFUSED_PUSH
    subprocess.run(["git", "push", "-q", "origin", f"refs/tags/v{new}"], check=True)
    log(f"pushed {branch} and v{new}")
    gh_output(version=new, skipped="false")
    return 0


if __name__ == "__main__":
    sys.exit(main())
