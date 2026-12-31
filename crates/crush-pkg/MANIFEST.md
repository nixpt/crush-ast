# `capsule.toml` — the crush-pkg manifest

`crush-pkg` looks for `capsule.toml` (also `Capsule.toml`, `crush.toml`,
`Crush.toml`) in the current directory and its parents. The source of truth
is `src/manifest.rs` (`Manifest`, `CapsuleSection`); this page covers the
fields most packages use.

```toml
[capsule]
name        = "life"              # required
version     = "0.1.0"             # default "0.1.0"
description = "Conway's Game of Life in Crush"
entry       = "src/main.crush"    # default "src/main.crush"
language    = "crush"             # crush | python | node | bun | deno | sona | native …
                                  # empty = detected from the entry's extension
runtime_version = "3.11"          # script capsules only: buckets version constraint
category    = "game"              # optional, see below
platforms   = ["linux", "macos", "web"]  # optional, see below

[capabilities]
required = ["io.print"]
optional = []

[[dependencies]]
name = "util"
path = "../util"                  # path deps are compiled into the package
```

`crush-pkg show` prints the parsed manifest, including `category` and
`platforms` when they're set.

## Build outputs and entry formats

`crush-pkg build` writes `target/<name>.cvm1` (CVM1 bytecode; it was
`target/<name>.cvm` before #365) and `target/<name>.casm` (the CASM IR as
CASM JSON, which `crush-run run` runs too; before #365 this was a
`.casm.json` summary no tool could load). An `entry` may also be
pre-compiled, by extension:

| `entry` extension | Treated as |
|---|---|
| `.crush` | Crush source, compiled with its dependencies |
| `.casm`, `.sno`, `.casmb` | CASM IR — `.sno` is what Sona compiles a `.sn` program to (CASM JSON under its own name) |
| `.cvms` | CVM1 assembly (its `.cap` lines declare its capabilities) |
| `.cvm1`, `.cvm` | CVM1 bytecode |
| `.casm.json`, a text `.casm` | accepted for one release, with a note: rename to `.casm` / `.cvms` |

Bundles carry a `.casm` or `.cvm1` (or `.cvm`) payload. The full table is
[`docs/FILE-FORMATS.md`](../../docs/FILE-FORMATS.md).

## The standard layout

`crush-pkg new NAME` (and `squeeze new NAME`) generate:

```text
NAME/
  capsule.toml     name, version, entry = "src/main.crush", [[dependencies]], [capabilities]
  capsule.lock     pinned git revs, written by the first build (commit it)
  src/main.crush   fn main(); `import cli` → src/cli.crush, `import util.strings` → src/util/strings.crush
  tests/*.crush    one program per file; passes when it exits 0 (`squeeze test`)
  target/          build output (in .gitignore)
```

`--lib` makes `src/lib.crush` (no `main`, category `library`) instead;
`--cli` adds facet (below). Each scaffold ships one sample test.

## Imports and dependencies

A package whose entry file has a top-level `import` builds in **import
mode** (crush-ast CRUSH-367): the entry is compiled as a file and reaches
other code only through `import` (the language rules are in
`crush-frontend/src/import_system.rs`). crush-pkg adds two kinds of root:

- **`src/`** — the entry file's directory is a search root, so a file deep
  in the tree imports by its path from `src/` (`import util.strings` from
  `src/cli/args.crush` finds `src/util/strings.crush`). `CRUSH_PATH` follows.
- **Packages by name** — each dependency, and the package itself, is
  importable by its `name` (`-` becomes `_`: `my-lib` → `import my_lib`).
  `import facet` loads that dependency's `entry` file, whatever it is
  called; `import facet.env` loads `env.crush` next to the entry. A
  dependency name wins over a same-named file in `src/`. The package's own
  name is how `tests/*.crush` reach `src/` (`import myapp { helper }`).

```crush
import facet { facet_run }        // a git dependency, by name
import cli                        // src/cli.crush

fn main() {
    facet_run(cli.spec(), { main: |args| => cli.run(args) })
}
```

Nothing is concatenated in import mode; a dependency that is never imported
adds nothing to the program.

**Concatenation mode (legacy).** An entry with no `import` keeps the old
behaviour: the entry and each dependency's entry file are pasted into one
program, so the consumer calls a dependency's functions bare
(`facet_parse(spec)`). It stays for packages written before imports existed
and will be retired once none are left; new code should `import`.

`crush-pkg run`, `build`, `check` and a bare `crush-pkg` all build the same
way. A dependency row has exactly one
source:A row has exactly one
source:

```toml
[[dependencies]]                  # a directory on disk
name = "util"
path = "../util"

[[dependencies]]                  # a git repository: exactly one of tag / rev / branch
name = "facet"
git  = "https://github.com/nixpt/facet"
tag  = "v0.2.0"                   # or rev = "<sha>" / branch = "main"
```

Git dependencies (CRUSH-351) are fetched with the `git` command, so git must
be installed. The checkout is cached, then treated like a path dependency
(importable by name; its `capsule.toml` `entry` is what `import <name>` loads).

- **Cache:** `$CRUSH_PKG_CACHE`, else `$XDG_CACHE_HOME/crush-pkg`, else
  `~/.cache/crush-pkg`; one tree per commit at
  `git/<host>/<repo>-<urlhash>/<full-sha>/` (no `.git`). `rev`/`tag`/`branch`
  all end up as a full commit sha; the fetch is shallow where the server allows.
- **Lockfile:** the first build writes `capsule.lock` beside `capsule.toml`
  (commit it). It pins each git dependency's `tag`/`branch`/`rev` to the
  commit it resolved to, so later builds ignore a moved tag or a branch that
  advanced. Delete the file (or the entry) to re-resolve.
- **`--offline`** (or `CRUSH_PKG_OFFLINE=1`): never touch the network;
  resolve from `capsule.lock` and the cache only, and fail saying so if the
  commit isn't cached.
- **Errors:** an unknown tag/branch/revision names the remote; a network
  failure suggests `--offline`; a dependency whose `capsule.toml` has no
  readable `entry` says which one.
- **Transitive dependencies:** each dependency's own `[[dependencies]]` are
  resolved recursively into one graph, with every direct and transitive git
  commit pinned in `capsule.lock` (so `--offline` and `CRUSH_PKG_CACHE` work
  for transitive entries too). Cycles are rejected, and requiring the same
  dependency name with two different sources/tags/revs is an error.

## Starting a command-line program

```sh
crush-pkg new mytool --cli            # facet from https://github.com/nixpt/facet @ v0.2.0
crush-pkg new mytool --cli --facet-path ~/src/facet   # a local checkout instead
cd mytool && crush-pkg run -- --help
```

`--cli` (CRUSH-352) writes the standard layout with `capsule.toml` (category
`cli`, capabilities `io.print`, `sys.args`, `sys.exit`, facet as a git
dependency), a `src/main.crush` that does `import facet { facet_run }` with a
working spec (a `--verbose` flag, a typed `--repeat` option with a default, a
`words` positional, automatic `--help`), a `tests/render.crush` and a
`.gitignore`. A program ends with `sys.exit(n)` and `crush-pkg` exits with
`n`, so `--help` is 0 and a usage error is 2.

## `[capabilities]` and `crush-pkg check`

`required` (and `optional`) list the capabilities the program calls.
`crush-pkg check` compiles the package the way `build` does (in import or
concatenation mode), works out which capabilities that program can call,
and compares the two:

| Finding | Level |
|---|---|
| the program uses a capability `[capabilities]` doesn't declare | error (check fails) |
| a `required` entry covers nothing the program uses | warning |
| `platforms` includes `web`, and the program uses a capability the browser lacks | warning |

`--message-format=json` prints each finding as an `E-CAPS` NDJSON record.

An entry covers a capability when it's the same name (`"fs.cat"`), the same
name with a scope (`"fs.read:/var/log"`; the scope isn't checked), or a
family (`"fs"` or `"fs.*"` covers every `fs.<x>`). Capabilities the runtime
always provides don't need declaring: the VM built-ins (`io.print`, `str.*`,
`conv.chr/ord`, …), `caison.parse`, and the pure standard library.
Everything else does, including `polyglot.<lang>` for each `@lang` block and
any name check doesn't recognise (a host-specific capability, or
`module.load` from an `import`).

How "used" is worked out, and where it can be wrong:

- It reads the compiled bytecode, so it sees every lowering: a builtin that
  becomes a capability call counts, and capability names are always
  constants. There are no dynamic capability names.
- Every function of the package's own in the compiled program counts,
  whether or not the entry function calls it, so a library's `pub fn`s and
  dead code are checked too. A dependency's functions count only when the
  package reaches them, so a dependency's functions that are never called
  don't add anything. A function counts as reachable if it's called, or if
  its name appears as a string constant (that's how `spawn` names its
  target). A spawn target whose name is built at run time is missed.
- It's per program, not per path: a capability behind an `if` that never
  runs still counts as used.

### What each dependency uses (`caps`, `[[grants]]`)

`crush-pkg check` also reports what each dependency's own code uses, next to
a limit the root capsule can give it. This is reporting only: nothing is
enforced, and every finding here is a warning.

```toml
[[dependencies]]
name = "reader"
path = "../reader"
caps = ["fs.cat"]          # what `reader` may use

[[grants]]                 # a dependency of a dependency
via  = ["http", "tls"]     # the chain from a direct dependency
caps = ["fs.read"]
```

- `caps` and `[[grants]]` take the same forms as `[capabilities]`. Only the
  root capsule's count; a dependency's own `caps` and `[[grants]]` are
  ignored when it is built as a dependency.
- A capability counts for the package whose code makes the call. A closure
  the root passes to a dependency is the root's; a dependency's methods are
  the dependency's.
- Warnings: a dependency uses a capability with no `caps` or grant at all, or
  one its limit doesn't cover (each with the line to add); a `[[grants]]`
  row names a direct dependency or a chain that doesn't exist; code from a
  library directory (`-L`, `CRUSH_PATH`) uses capabilities; `caps` is set in
  concatenation mode, where dependencies can't be told apart.
- Text output ends with a "capabilities by package" table when any
  dependency uses something; `--message-format=json` (and `strict`) prints
  the same rows as `info` `E-CAPS` records.

## `category` (optional)

Catalogue metadata, for listing and grouping capsules. It has no effect on
how a capsule is built or run. Unset means uncategorised. One of:

| Value | For |
|---|---|
| `cli` | command-line tool |
| `library` | reusable package, mainly consumed as a dependency |
| `app` | end-user application (TUI, GUI or web UI) |
| `service` | long-running or background capsule |
| `game` | game |
| `dev-tool` | tool for writing, building or debugging code |
| `language` | language support: a walker, front end or plugin |
| `example` | demo, tutorial or teaching material |

Any other value fails to load with
`unknown [capsule] category "…"; expected one of: cli, library, …`.

Manifests written against the older crush-capsules category sketch keep
loading. Its names are mapped on load: `core-utility` and `system-utility`
become `cli`, `development-tool` becomes `dev-tool`, `user-app` becomes
`app`, `system-service` becomes `service`, and `language-walker` becomes
`language`.

## `platforms` (optional)

The platforms the capsule claims to run on. An empty or missing list means
"no claim", not "runs nowhere". Each entry is one of:

| Value | Meaning |
|---|---|
| `linux`, `macos`, `windows` | a native host running `crush-pkg` / `crush-run` |
| `web` | the browser, via crush-web's wasm VM |

Rules, checked when the manifest loads:

- unknown values are an error (`unknown [capsule] platform "…"`);
- a value may appear only once;
- `web` is only allowed for Crush capsules. The browser runs Crush programs,
  not Python, JavaScript or native binaries, so `language = "python"` with
  `platforms = ["web"]` is rejected.

`platforms` is a claim made by the author. `crush-pkg check` warns when a
`web` capsule uses a capability the browser doesn't provide: crush-web runs
the VM with no host capabilities, so only the VM built-ins (`io.print`,
`str.*`, `conv.chr/ord`, the array built-ins) are there. A `web` capsule
that calls `fs.read` is refused at run time in the browser.

## `[capabilities]` and running a capsule

`required` lists the capabilities the program calls (`io.print`, `fs.cat`,
`env.get`, …). Declaring a capability does not grant it. Whoever runs the
capsule grants authority on the command line, with the same flags as
`crush run`:

| Flag | Grants |
|---|---|
| `--fs` | `fs.*` and the `text.*` file tools, confined to `--fs-root` |
| `--fs-root DIR` | the directory `--fs` is confined to (default `.`) |
| `--env` | `env.get`, `env.all`, `env.home_dir` |
| `--time` | `time.*`, `async.sleep` |

The VM built-ins (`io.print`, `str.*`, `conv.chr/ord`, …) and the pure
standard library are always available. Grants work on `crush-pkg run` and
on bare `crush-pkg` (build, then run). A call to a capability that wasn't
granted stops the program with `unknown capability: <name>`.

```sh
cd examples/crush/capsules/squad-bridge-peek
crush-pkg run --fs --fs-root fixtures --env
```

## Host-approved Rust plugins

`crush-pkg` can load a manually built Rust `cdylib` for a Crush package.
The host supplies both the library path and each export to grant; `capsule.toml`
cannot select a library or grant native code. Plugins are trusted native code
and execute in the host process, so only load libraries you trust. Cargo is not
run by `crush-pkg` to build them.

The workspace example at
[`crates/crush-plugin-example/src/lib.rs`](../crush-plugin-example/src/lib.rs)
implements `rust.greet` and `rust.version` using `crush-ffi`. The integration
test builds this crate and runs it through both `crush-pkg run` and the bare
build-then-run flow, so this recipe stays tied to a compiled wrapper:

Build the wrapper separately, then run the package with explicit host grants
(use `.so`, `.dylib`, or `.dll` as appropriate for the host):

```sh
cargo build -p crush-plugin-example --release
crush-pkg run --rust-plugin target/release/libcrush_plugin_example.so \
  --plugin-export rust.greet
```

Declare the export in the package and call it from its Crush entry file:

```toml
# capsule.toml
[capabilities]
required = ["rust.greet"]
```

```crush
# src/main.crush
fn main() {
    io.print(rust.greet("Crush"))
}
```

The package prints `Hello, Crush from Rust Extension!`. The MVP supports null,
booleans, integers, floats, and strings across the FFI boundary; arrays and
objects are rejected until their ownership rules are defined.

The manifest declaration describes the package's capability contract; it does
not grant access to native code. `crush-pkg check` reports a used plugin export
that is missing from both `required` and `optional`. At run time, the host's
`--plugin-export` allowlist is the authority: a declared but ungranted export
fails with `unknown capability`, and a host-granted export may run even if the
manifest omitted its declaration. This keeps manifest metadata separate from
host authorization and does not require `run` to perform a separate `check`.
