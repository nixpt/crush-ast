use clap::Parser;
use crush_lang_sdk::MessageFormat;
use crush_lang_sdk::repl::{ReplConfig, ReplGrants, run};
use crush_lang_sdk::repl_capsule;
use crush_vm::Quotas;

#[derive(Parser)]
#[command(name = "crush-repl")]
#[command(about = "Interactive REPL for the Crush language")]
struct Args {
    /// Standard library capabilities (str.*, math.*, conv.*, ...) are on by
    /// default; this flag is kept for compatibility. It is an error in a build
    /// without the `stdlib` feature.
    #[arg(long, conflicts_with = "no_stdlib")]
    stdlib: bool,

    /// Do not register the standard library capabilities.
    #[arg(long)]
    no_stdlib: bool,

    /// Maximum instruction steps.
    #[arg(long, default_value = "100000")]
    max_steps: usize,

    /// Maximum stack depth.
    #[arg(long, default_value = "1024")]
    max_stack: usize,

    /// Maximum output bytes.
    #[arg(long, default_value = "65536")]
    max_output: usize,

    /// Maximum call depth.
    #[arg(long, default_value = "64")]
    max_call_depth: usize,

    /// Format for diagnostic output on errors: `text` (default, themed
    /// per-line errors via `[crush-codepoint-N]` badges) or `json`
    /// (NDJSON records for editor / IDE / LSP bridge integration).
    /// Mirrors `crushc` / `crush-run` / `crush-compile`.
    #[arg(long = "message-format", value_name = "FORMAT", default_value = "text")]
    message_format: MessageFormat,

    /// Add a directory to the import search path (repeatable). An `import
    /// a.b` line looks for `a/b.crush` in the working directory, then each
    /// `-L` directory, then each `CRUSH_PATH` directory (CRUSH-110).
    #[arg(short = 'L', long = "lib-path", value_name = "DIR")]
    lib_paths: Vec<std::path::PathBuf>,

    /// Load a capsule directory (`capsule.toml` + resolved `path` / cached `git`
    /// dependencies from `capsule.lock`) into the REPL import scope (repeatable).
    /// By default, the current working directory is also auto-checked unless
    /// `--no-capsule` is passed.
    #[arg(long = "capsule", value_name = "DIR")]
    capsules: Vec<std::path::PathBuf>,

    /// Disable automatic `capsule.toml` discovery in the current working directory.
    #[arg(long = "no-capsule")]
    no_capsule: bool,

    /// Enable filesystem host capabilities (`fs.*`, `text.*`), confined to `--fs-root`.
    #[arg(long)]
    fs: bool,

    /// Sandbox filesystem access under this directory.
    #[arg(long, value_name = "DIR", default_value = ".")]
    fs_root: std::path::PathBuf,

    /// Enable environment-variable host capabilities (`env.get`, `env.all`, `env.home_dir`).
    #[arg(long)]
    env: bool,

    /// Enable time host capabilities (`time.*`, `async.sleep`).
    #[arg(long)]
    time: bool,

    /// Enable HTTP network host capabilities (`net.http_*`).
    #[arg(long)]
    net: bool,

    /// Maximum HTTP response size in bytes.
    #[arg(long, value_name = "N", default_value = "1048576")]
    net_max_response_bytes: usize,

    /// Enable raw TCP client sockets (`tcp.connect`/`send`/`recv`/`recv_bytes`/`close`/`tls_wrap`, `net.resolve`).
    #[arg(long)]
    tcp: bool,

    /// Enable raw TCP server sockets (`tcp.listen`, `tcp.accept`, `tcp.tls_accept`).
    #[arg(long)]
    tcp_listen: bool,

    /// Enable cryptography host capabilities (`crypto.*`).
    #[arg(long)]
    crypto: bool,

    /// Enable process host capability (`process.exec`).
    #[arg(long)]
    process: bool,

    #[command(flatten)]
    sandbox: crush_lang_sdk::SandboxArgs,

    /// Enable terminal capabilities (`term.read_key`, `term.raw`, `term.size`).
    #[arg(long)]
    term: bool,

    /// Enable polyglot execution (`@python`, `@javascript`, `@bash`).
    #[arg(long)]
    polyglot: bool,

    /// Index these `.crush` files (a directory expands to every `*.crush`
    /// below it; repeatable) and enable the read-only `codebase.*`
    /// capabilities over them. Passing the flag is the grant.
    #[arg(long = "codebase", value_name = "FILE_OR_DIR")]
    codebase: Vec<std::path::PathBuf>,
}

fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    crush_lang_sdk::theme::init_styling();

    let codebase = if args.codebase.is_empty() {
        None
    } else {
        Some(std::sync::Arc::new(
            crush_lang_sdk::runtime::index_files(&args.codebase)
                .map_err(|e| anyhow::anyhow!("--codebase: {e}"))?,
        ))
    };

    let mut import_paths =
        crush_frontend::import_system::ImportOptions::with_crush_path(args.lib_paths).search_paths;
    let mut packages = Vec::new();
    let mut home_package = None;

    let mut capsule_dirs: Vec<(std::path::PathBuf, bool)> = Vec::new();
    if !args.no_capsule
        && let Ok(cwd) = std::env::current_dir()
    {
        capsule_dirs.push((cwd, false));
    }
    for dir in args.capsules {
        capsule_dirs.push((dir, true));
    }
    for (dir, required) in capsule_dirs {
        match repl_capsule::discover_capsule(&dir) {
            Some(ctx) => {
                if home_package.is_none() {
                    home_package = ctx.home_package;
                }
                for p in ctx.search_paths {
                    if !import_paths.contains(&p) {
                        import_paths.push(p);
                    }
                }
                for pkg in ctx.packages {
                    if !packages.iter().any(
                        |existing: &crush_frontend::import_system::ImportPackage| {
                            existing.name == pkg.name
                        },
                    ) {
                        packages.push(pkg);
                    }
                }
                for w in ctx.warnings {
                    eprintln!("warning: {w}");
                }
            }
            None if required => {
                anyhow::bail!("--capsule {}: no capsule.toml found", dir.display());
            }
            None => {}
        }
    }

    let config = ReplConfig {
        quotas: Quotas {
            max_steps: args.max_steps,
            max_stack: args.max_stack,
            max_output: args.max_output,
            max_call_depth: args.max_call_depth,
            ..Default::default()
        },
        stdlib: !args.no_stdlib && (args.stdlib || cfg!(feature = "stdlib")),
        message_format: args.message_format,
        import_paths,
        packages,
        home_package,
        grants: ReplGrants {
            fs: args.fs,
            fs_root: args.fs_root,
            env: args.env,
            time: args.time,
            net: args.net,
            net_max_response_bytes: args.net_max_response_bytes,
            tcp: args.tcp,
            tcp_listen: args.tcp_listen,
            crypto: args.crypto,
            process: args.process,
            sandbox: args.sandbox,
            term: args.term,
            polyglot: args.polyglot,
        },
        codebase,
    };

    // Errors during REPL eval are dispatched *inside* `run()` against
    // `config.message_format` (per-line, both stdin-line parse failures
    // and runtime eval failures) so the binary's `main` only returns
    // I/O errors from the underlying read loop / pipe. Those would only
    // surface under unusual conditions (broken stdin pipe, signal
    // handler) and aren't part of the JSON-mode observable surface.
    run(config)
}
