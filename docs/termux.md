# crush-run on Android (Termux)

`crush-run` builds as a static `aarch64-unknown-linux-musl` binary that runs in
[Termux](https://termux.dev) on an aarch64 Android phone. You don't need the Android NDK: a cross-build
on an x86_64 Linux host takes rustup's musl target, clang and lld.

Status: tested on one aarch64 phone in Termux, with the 0.15.5 build (the recipe still builds at
0.15.16). Hello-world, CVM1 bytecode, the math, map and loop
examples, an `fs.*` program with and without `--fs` (refused without it), and an instruction-quota stop
(`--max-steps`) all match an x86_64 build of the same source, by exit code and output.

## Build (on an x86_64 Linux host)

```sh
rustup target add aarch64-unknown-linux-musl

export CC_aarch64_unknown_linux_musl=clang
export CFLAGS_aarch64_unknown_linux_musl=--target=aarch64-unknown-linux-musl
export AR_aarch64_unknown_linux_musl=llvm-ar
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=clang
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C link-arg=--target=aarch64-unknown-linux-musl -C link-arg=-fuse-ld=lld -C target-feature=+crt-static"

cargo build --release --locked -p crush-lang-sdk --bin crush-run \
  --target aarch64-unknown-linux-musl --no-default-features \
  --features "stdlib,term,tcp,tcp-tls,net"
```

The binary is `target/aarch64-unknown-linux-musl/release/crush-run`: static, about 10.5 MB, or about
8.6 MB without `tcp-tls,net`. Copy it into Termux (for example to `$PREFIX/bin`) and run
`crush-run run hello.crush`.

- `ring`, pulled in by `tcp-tls`, compiles its C code with plain `clang --target=...`. No musl cross gcc
  is needed.
- TLS roots come from `webpki-roots`, which is compiled in, so the device needs no CA bundle.
- Not covered here: `polyglot-*` (Python, JavaScript, Rust), `native-plugins`, `jit`, `db` (bundled
  SQLite) and `debug`. Each of these needs its own cross-build check first.

Grants work as on any other platform: host capabilities are off unless you grant them (`--cap`,
`--fs`, `--time`, ...). `crush-run caps <program> --json` lists what a program would need, without
running it.

## Known issues

### Hostname lookup

A static musl binary resolves names with musl's own resolver, which reads `/etc/resolv.conf` and
`/etc/hosts`. Android has no `/etc/resolv.conf`. Name lookup there goes through bionic, and Termux
keeps its own copy of the file at `$PREFIX/etc/resolv.conf`.

The result is expected to be:
- `net.http_*` with a URL that names a host, and `tcp.connect` to a host name, fail to resolve.
- Connecting to an IP literal (plain TCP or TLS) is unaffected, and so is listening (`--tcp-listen`).

This follows from how musl resolves names; it has not yet been reproduced on a device.

Ways out:
1. Build against bionic (`aarch64-linux-android`, with the NDK or termux-packages). This is the proper
   fix, and the route a packaged build should take.
2. Run under proot with the resolver file bound in:
   `proot -b $PREFIX/etc/resolv.conf:/etc/resolv.conf crush-run run ...`
3. Use IP literals.

### No `--version`

`crush-run` has no `--version` flag yet, so a build can't report which release it is.
