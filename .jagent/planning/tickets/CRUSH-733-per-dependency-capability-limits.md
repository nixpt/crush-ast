# CRUSH-733 — Capability limits per dependency in crush-pkg (`caps` on `[[dependencies]]`, root `[[grants]]`)

| Field | Value |
|-------|-------|
| **ID** | CRUSH-733 |
| **Priority** | P2 |
| **Status** | Backlog |
| **Phase** | Package manager |
| **Assignee** | unassigned |
| **Dependencies** | none for stages 1–2; stage 3 waits on the decisions below. Related: CRUSH-721 (cheap lookup), #523 (per-module kinds) |
| **Estimated effort** | L (stages 1–2: M) |
| **Filed by** | claude — 2026-12-23 review (study of Blood's `Dep { caps }` / `Grant { via }`), read at `main` `53807f6` |

## Problem

Grants are program-wide: `--fs`, `--net` and the root `[capabilities]` cover every module, and `crush-pkg check` compares the program's total use against the root's list. An app that needs the file system and the network for its own code hands both to every dependency, and to every dependency of a dependency. Blood (anomalyco/blood) gives each fetched package nothing by default and lets only the root grant capabilities, per dependency and per dependency chain. Crush can do the same, with its finer vocabulary (`fs.read` vs `fs.write`, path scopes) and its run-time gate.

## Proposal

```toml
[[dependencies]]
name = "facet"
git  = "https://github.com/someone/facet"
tag  = "v1.2.0"
caps = ["fs.read:/etc/facet"]  # new. Missing means none

# A dependency of a dependency. Only the root's [[grants]] count.
[[grants]]
via  = ["http", "tls"]
caps = ["fs.read:/etc/ssl/certs"]
```

- Entries use the same forms as `[capabilities]` (exact, family, scoped).
- A dependency's own `[capabilities]` is what it asks for; it can only narrow what the root grants. `[[grants]]` inside a fetched package don't count.
- A package reached by two chains gets the union of the grants that reach it; `crush-pkg check` lists each chain.
- Effective limit per package: `allowed(p) = run_time_grants ∩ ceiling(p)`. Nothing here grants more than the run allows.
- Attribution is by the code that makes the call: a root closure called by a dependency runs with the root's authority, a dependency's closure called by the root with the dependency's.
- Polyglot blocks and native plugins get their own per-dependency switches (`polyglot = ["python"]`, `plugins = true`), off by default and documented as handing over the program's authority.
- `crush-pkg add` prints the exact `caps` / `[[grants]]` line a new dependency needs, and `capsule.lock` records each package's resolved limit so an update that starts using something new fails `build` with the line to add.

## Rollout

| Stage | What | Behavior change |
|---|---|---|
| 1 | Report capability use per package (the compiler already records `fn_packages` in COSM, V3b #522) | None |
| 2 | `crush-pkg check` reports use against limit per package | Warnings only |
| 3 | The scheduler and PortableVm enforce; FastVM, JIT and AOT refuse multi-package programs until they enforce too | Only for capsules that set `caps` |
| 4 | Missing `caps` on a Git dependency is an error; path dependencies get a dated grace period | Breaking for Git dependencies |
| 5 | Scopes enforced per package (`fs.read:/etc/ssl`), with `--fs-root` folded in | Narrower |

Stages 1 and 2 are prototyped on a local branch (not pushed): `crush_vm::capabilities_used_by_function` / `capabilities_used_by_package`, `Dependency.caps`, `Manifest.grants`, and per-package warnings in `crush-pkg check` with the exact line to add. Nothing is enforced and nothing that passed before fails; 8 end-to-end tests.

## Decisions needed before stage 3

1. Should `io.print`, `sys.args` and `sys.exit` stay ambient for dependencies? (Suggested: `io.print` ambient, the other two need a grant.)
2. Path dependencies: same rules as Git dependencies with a grace period, or trusted by default?
3. Bump the CVM1 format version for the per-package table, so an old VM refuses a program it can't enforce?
4. Stages 1–2 before the 1.0 freeze and the rest after, or all of it before?

## Success criteria

- [ ] Stage 1–2: per-package report in `crush-pkg check` text and `--json`, warnings only, a program with no dependencies prints exactly as before.
- [ ] Stage 3: a dependency calling `fs.read` without a grant fails `check` naming the package and fails at run time with a distinct `CapNotGrantedToPackage { cap, package }`; with `caps = ["fs.read"]` it passes.
- [ ] Root closure called by a dependency works; a dependency's closure called by the root is limited to the dependency's grants.
- [ ] Diamond: two chains grant different capabilities to one package; it gets the union.
- [ ] An old `.cvm1` without a package table runs exactly as today.

## Files to modify

- `crates/crush-vm/src/cap_inference.rs`, `lib.rs` — use per function and per package
- `crates/crush-pkg/src/manifest.rs` — `Dependency.caps`, `Manifest.grants`
- `crates/crush-pkg/src/builder.rs`, `capcheck.rs`, `main.rs` — chains, per-package findings and output
- `crates/crush-vm/src/scheduler.rs`, `portable_vm.rs` — stage 3 (`portable_vm.rs` already has `current_function_package`)

## Non-goals

- Sandboxing polyglot blocks, plugins or AOT output beyond who may use them (see CRUSH-696, CRUSH-737).
- Concatenation mode: per-dependency limits need import mode; `crush-pkg` refuses `caps` there and says to add `import` lines.
