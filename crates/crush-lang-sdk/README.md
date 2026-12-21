# crush-lang-sdk

Rust SDK for hosting and extending the [crush-vm](https://crates.io/crates/crush-vm)
CVM1 runtime — the high-level entry point to the Crush toolchain.

## Purpose

crush-lang-sdk ties the pipeline together (parse → compile → run) behind an
ergonomic builder, and provides the host integration surface (capabilities, a
message bus) for embedding Crush in a Rust application. If you want to run Crush
programs from Rust, start here rather than wiring crush-frontend + crush-vm by hand.

```rust,no_run
use crush_lang_sdk::{Runtime, Value, compile::compile_crush_source};

let program = compile_crush_source("fn main() { print(\"hello\"); return 42; }")?;
let result = Runtime::new().run(&program)?;
assert_eq!(result.output, "hello\n");
assert_eq!(result.return_value, Some(Value::Int(42)));
# Ok::<(), Box<dyn std::error::Error>>(())
```

The runnable version is `cargo run -p crush-lang-sdk --example embed_crush`.
This is the supported Rust-host direction: Rust embeds the Crush VM and owns
the host capabilities granted to the program. `VmResult::output` captures
printed text and `VmResult::return_value` carries the entry function's explicit
`return` value.

The source-compilation APIs below are unreleased and are not in the published
0.6.0 SDK. Version 0.6.0 supports embedding Crush with `compile_crush_source`
as shown above.

The SDK can also compile source from enabled walker languages into the same VM
program type:

```rust,no_run
use crush_lang_sdk::{Runtime, compile::compile_source};

let program = compile_source("rust", r#"fn main() { println!("hello"); }"#)?;
let result = Runtime::new().run(&program)?;
assert_eq!(result.output, "hello\n");
# Ok::<(), Box<dyn std::error::Error>>(())
```

The selector may be a language name (`"rust"`) or extension (`"rs"` or
`".rs"`). Rust support is controlled by the `polyglot-rust` Cargo feature.
The default SDK feature set enables it; `default-features = false` omits the
`crush-lang-rust` walker dependency. Walker source goes through the shared
`AdapterRegistry`, Crush's compiler, and the same CVM1 assembly path. Crush
source continues to use `compile::compile_crush_source` so polyglot blocks and
declared-capability checks keep their existing preparation.

Mapped Rust methods such as `.to_lowercase()` and `.pow()` use named standard
library capabilities. Embedding hosts enable those with
`Runtime::new().with_host_caps(HostCapsBuilder::new().stdlib(true).build())`
(requires the `stdlib` feature). `Runtime::new()` alone does not register the
SDK standard library or grant filesystem, process, or network access.

Rust source support is a subset with known semantic gaps. The
[conformance inventory](../../docs/rust-conformance.md) records VM/AOT parity,
unsupported constructs, and ticket-linked blockers before `.rs` CLI dispatch.

## Calling a manually built Rust wrapper

`crush-ffi` provides a stable C ABI for small wrapper functions. Build the
wrapper on the host, then explicitly load it in the embedding Rust host:

```sh
cargo build -p crush-plugin-example
cargo run -p crush-lang-sdk --example plugin_host -- target/debug/libcrush_plugin_example.so
```

The example plugin exports `rust.greet(String) -> String` and
`rust.version() -> Int`; the host allowlists only `rust.greet`. Crush cannot
select a library path or invoke Cargo. The host chooses the `.so` path and
grants the wrapper's exported capabilities through `HostCaps`. A `cdylib` is native code
with the host process's authority, so only load wrappers the host trusts. This
MVP demonstrates scalar string arguments and results; it does not import Rust
ABI symbols, generics, or arbitrary crate APIs directly.

## What's here

- **builder** — configure and drive a compile-and-run flow.
- **compile** — Crush source and enabled walker languages → CASM/CVM1 via the shared walker registry and [crush-frontend](https://crates.io/crates/crush-frontend).
- **caps** — declare the host capabilities exposed to running programs.
- **bus** — message bus for host ↔ program communication.
- **akg** — application knowledge graph integration.

## Polyglot blocks (`@python { ... }`)

`compile::compile_crush_source` marshals variables across the Crush/guest
boundary for `@python { ... }` and `@javascript { ... }` blocks, via real
free-variable analysis over the guest AST (`crush_lang_python::analyzer::
free_variables`, `crush_lang_js::freevars::free_variables`) — not a regex or
a blind "inject everything in scope".

**Inputs are automatic.** Names the block *reads* but never binds are injected
as real guest locals (JSON-decoded, not raw env-var strings) from the
enclosing Crush scope.

**Outputs are explicit** (CRUSH-270). A block header lists the names marshaled
back into Crush:

```crush
let count = 10
@python -> total {
    tmp = 3
    total = tmp * 2
}
io.print(total)   // 6
io.print(count)   // 10 — untouched; only `total` crossed
@python -> (mean, stdev) { ... }   // several outputs
```

Each listed name becomes (or assigns) a Crush variable at that line, and
nothing else leaves the block. A listed name the block never binds at its top
level is a compile error; a name it only binds conditionally (inside
`try`/`if`) that misses at run time is a loud error naming the variable,
never `null`.

**Transition, one release.** A block *without* `->` keeps the old implicit
rule — its last top-level plain assignment is exported — but `crush-run` emits
a compile warning naming the exported variable and suggesting `-> <name>`
(the warning also fires when that implicit export overwrites an existing Crush
variable). In the release after, no header means no outputs.

Other `@<lang> { ... }` blocks still execute (via `EXEC_LANG`'s subprocess
shell-out), but with no input/output marshaling; `->` on such a language is a
loud compile error rather than a silent no-op. An unregistered language name
(no executor at all, e.g. `@rust`) fails loudly too: `"no executor registered
for language 'X'"`.

### Running polyglot blocks somewhere else

By default a granted block runs in the local interpreter (`python3 -c`,
`node -e`, `bash -c`). An embedder such as a browser or an OS can run it its
own way by supplying a `PolyglotExecutor` (CRUSH-271); both VM engines use it.
The VM still does the grant check first, so a block without its
`polyglot.<lang>` grant never reaches the executor.

```rust,ignore
use crush_lang_sdk::{HostCapsBuilder, PolyglotRequest, Runtime, polyglot_executor_fn};

let caps = HostCapsBuilder::new().polyglot(&["python"]).build();
let runtime = Runtime::new()
    .with_host_caps(caps)
    .with_polyglot_executor(polyglot_executor_fn(|req: &PolyglotRequest<'_>| {
        // Run `req.code` with `req.vars` in its environment, inside
        // `req.deadline_ms`; return its stdout (the result line included).
        my_sandbox::run(req.lang, req.code, req.vars).map_err(|e| e.to_string().into())
    }));
```

The request also carries the block's declared outputs and pinned deps
(`@python[pypi:six]`). Return `PolyglotError::Failed`, `Guest` (the guest code
failed; its stderr) or `Timeout`, and the VM raises the matching error. With
no executor set, the built-in `SubprocessExecutor` runs the block.

## Binaries

- `crush-run` — compile and execute a Crush program.
- `crush-compile` — compile source to CASM.
- `crush-repl` — interactive read-eval-print loop.

`crush-run` and `crush-repl` register the standard library (`str.*`,
`math.*`, `conv.*`, `collections.*`, `json.*`, `path.*`, `regex.*`, …) by
default; pass `--no-stdlib` to leave it out. It comes from the `stdlib` cargo
feature, which is on by default — with `default-features = false` the stdlib
is absent and `--stdlib` is an error. Capabilities with real authority
(`--fs`, `--env`, `--time`, `--net`, …) are always opt-in.

Raw TCP/TLS sockets (the `tcp` / `tcp-tls` cargo features, on by default, via
[`crush-net`](../crush-net)) are two further grants, neither implied by
`--net` (which stays HTTP-client-only):

| flag | capabilities | builder |
|---|---|---|
| `--tcp` | `tcp.connect`, `tcp.tls_wrap`, and `tcp.send`/`recv`/`close`/`ping` | `HostCapsBuilder::tcp(true)` |
| `--tcp-listen` | `tcp.listen`, `tcp.accept`, and `tcp.send`/`recv`/`close`/`ping` on the connections they return; **not** `tcp.connect` | `HostCapsBuilder::tcp_listen(true)` |

A program that needs one without its grant is refused before it runs, naming
the flag.

Two build-time features decide which of those flags exist (CRUSH-264):

- `net` (`net.http_get/post/put/delete/request`, via `ureq`) is **on by
  default**. A program using `net.*` is still refused up front unless run with
  `--net`. Cargo features are per-package, so the library carries it too; an
  embedder that wants no HTTP client says `default-features = false`.
- `db` (`db.query`, `db.execute`, bundled SQLite) is **opt-in**: build with
  `--features db` (`cargo install crush-lang-sdk --features db`), then run with
  `--db PATH`. `crush-run caps` says so when it is missing.

Terminal capabilities (the `term` cargo feature, on by default; crossterm
supplies the terminal size and TTY check) are one grant for games and TUIs
(#636):

| flag | capabilities | builder |
|---|---|---|
| `--term` | `term.read_key(timeout_ms)`, `term.raw(bool)`, `term.size()` | `HostCapsBuilder::term(true)` |

`term.read_key` returns browser-style key names — the same vocabulary
crush-gui's `ui.*` key events use: `Enter`, `Escape`, `Tab`, `Backspace`,
`ArrowUp`/`Down`/`Left`/`Right`, `Home`, `End`, `PageUp`, `PageDown`,
`Delete`, `F1`…`F12`, single characters as themselves, modifiers as lowercase
prefixes (`ctrl+c`, `alt+Enter`, `shift+ArrowUp`), and `"resize"` on a
terminal resize. `0` polls (null when nothing is buffered), a positive value
waits that many milliseconds, negative blocks. Terminal and pipe input go
through one decoder and one stdin queue, shared with `io.read` and
`io.read_line`: mix them freely — read a name with `io.read_line()`, then the
keys that follow, or read keys and then the rest of that line, and no input is
lost either way. Tests script keys with `printf 'a\x1b[A' |` or with
`HostCapsBuilder::term_input`. `term.size` returns the classic
80×24 default when there is no terminal to ask. The host restores the
terminal (raw mode off, cursor shown) on normal exit, error and panic — and on
SIGINT/SIGTERM/SIGHUP/SIGQUIT from outside (SIGKILL cannot be caught) —
wrap the run in `crush_lang_sdk::term::TermGuard` (`crush-run --term` and
`crush-pkg run --term` do); while raw mode is on, Ctrl-C is the key
`"ctrl+c"` and the program decides what it means.

`io.flush()` (ambient, like `io.write`) asks the host to push everything
written so far to the real output: streaming runners flush per part, so
`io.write` frames without a newline show during `time.sleep` under
`crush-run` and `crush-pkg run`.

Time units: `time.now` is Unix **seconds**; `time.now_ms` is **milliseconds**.
exosphere/nanovm's `time.now` was milliseconds, so a ported program that
subtracts or compares it needs `time.now_ms`.

exosphere's `http.get/post/put/delete/request` were renamed `net.http_get/…`
with no alias. A program that calls `http.get` is refused before it runs:
`http.get was renamed to net.http_get (grant it with --net)`.

## License

Licensed under either of MIT or Apache-2.0 at your option.
