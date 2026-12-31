//! Capsule-level speed benchmark across the crush execution engines.
//! See README.md for what each number means.

mod compare;
mod engine;
mod group;
mod report;

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};

use engine::{Engine, Sample};
use report::{Report, Row};

#[derive(Parser)]
#[command(about = "Speed of each crush engine over a directory of capsules")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Measure the engines of this build.
    Run(Options),
    /// Measure two crush-ast checkouts, rounds interleaved.
    Compare {
        /// Checkout to measure against.
        #[arg(long)]
        baseline: PathBuf,
        /// Checkout under test.
        #[arg(long)]
        branch: PathBuf,
        #[command(flatten)]
        options: Options,
    },
    /// One measurement in this process (used by `run` and `compare`).
    #[command(name = "worker", hide = true)]
    Worker {
        #[arg(long, value_enum)]
        engine: Engine,
        #[arg(long)]
        capsule: PathBuf,
        #[arg(long)]
        result: PathBuf,
        #[arg(long)]
        aot_cache: PathBuf,
        #[arg(long)]
        cc: String,
        #[arg(long)]
        count_steps: bool,
    },
}

#[derive(Args)]
struct Options {
    /// Directory of capsules: `*.crush` files, or folders with a `main.crush`.
    capsules: PathBuf,
    /// Engines to run, comma separated.
    #[arg(long, value_enum, value_delimiter = ',')]
    engines: Vec<Engine>,
    /// Rounds; the best wall time of each is reported.
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..))]
    rounds: u32,
    /// C compiler for aot-c.
    #[arg(long, default_value = "gcc")]
    cc: String,
    /// Seconds one measurement may take, AOT build included.
    #[arg(long, default_value_t = 600)]
    timeout: u64,
    /// Also write the report as JSON to this file.
    #[arg(long)]
    json: Option<PathBuf>,
    /// Keep builds and run files here instead of a temporary directory.
    #[arg(long)]
    work_dir: Option<PathBuf>,
}

/// A build of the harness to measure.
struct Side {
    name: &'static str,
    binary: PathBuf,
    cwd: PathBuf,
}

fn capsules(dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))? {
        let path = entry?.path();
        let file = if path.is_dir() {
            path.join("main.crush")
        } else if path.extension().is_some_and(|e| e == "crush") {
            path.clone()
        } else {
            continue;
        };
        if !file.is_file() {
            continue;
        }
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        found.push((name.into_owned(), std::path::absolute(file)?));
    }
    found.sort();
    if found.is_empty() {
        bail!("no capsules in {}", dir.display());
    }
    Ok(found)
}

struct Measured {
    sample: Sample,
    stdout: Vec<u8>,
}

/// Run one worker. `Err` is the engine's failure, as text.
fn measure(
    side: &Side,
    engine: Engine,
    capsule: &Path,
    options: &Options,
    work: &Path,
    count_steps: bool,
) -> Result<Result<Measured, String>> {
    let out = work.join("stdout");
    let err = work.join("stderr");
    let result = work.join("result.json");
    let _ = std::fs::remove_file(&result);
    let mut command = Command::new(&side.binary);
    command
        .current_dir(&side.cwd)
        .arg("worker")
        .args(["--engine", engine.name()])
        .arg("--capsule")
        .arg(capsule)
        .arg("--result")
        .arg(&result)
        .arg("--aot-cache")
        .arg(work.join(format!("aot-{}", side.name)))
        .args(["--cc", &options.cc])
        .stdin(Stdio::null())
        .stdout(File::create(&out)?)
        .stderr(File::create(&err)?);
    if count_steps {
        command.arg("--count-steps");
    }
    let mut child = group::Group::spawn(&mut command).context("spawn worker")?;
    let deadline = Instant::now() + Duration::from_secs(options.timeout);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            child.kill()?;
            return Ok(Err(format!("timed out after {} s", options.timeout)));
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    if !status.success() {
        let stderr = String::from_utf8_lossy(&std::fs::read(&err)?).into_owned();
        let tail: Vec<&str> = stderr.lines().rev().take(5).collect();
        let tail: Vec<&str> = tail.into_iter().rev().collect();
        return Ok(Err(format!("{status}: {}", tail.join(" | "))));
    }
    let sample = serde_json::from_slice(&std::fs::read(&result).context("worker result")?)?;
    Ok(Ok(Measured {
        sample,
        stdout: std::fs::read(&out)?,
    }))
}

fn bench(sides: &[Side], options: &Options, work: &Path) -> Result<Vec<Row>> {
    let capsules = capsules(&options.capsules)?;
    let mut engines = Vec::new();
    for e in Engine::ALL {
        if options.engines.is_empty() || options.engines.contains(&e) {
            engines.push(e);
        }
    }
    let mut rows = Vec::new();
    for (capsule, _) in &capsules {
        for engine in &engines {
            for side in sides {
                rows.push(Row {
                    side: side.name.into(),
                    capsule: capsule.clone(),
                    engine: engine.name().into(),
                    status: "ok".into(),
                    best_wall_ns: None,
                    steps: None,
                    steps_per_s: None,
                    interp_steps_per_s: None,
                    detail: None,
                });
            }
        }
    }
    // Per capsule, the first successful output: every other must equal it.
    let mut expected: Vec<Option<Vec<u8>>> = vec![None; capsules.len()];
    for round in 0..options.rounds {
        eprintln!("round {}/{}", round + 1, options.rounds);
        for (c, (_, path)) in capsules.iter().enumerate() {
            for (e, engine) in engines.iter().enumerate() {
                for turn in 0..sides.len() {
                    // Alternate which side goes first, so neither always
                    // runs on the warmer machine.
                    let s = if round % 2 == 0 {
                        turn
                    } else {
                        sides.len() - 1 - turn
                    };
                    let row = &mut rows[(c * engines.len() + e) * sides.len() + s];
                    if row.status == "error" {
                        continue;
                    }
                    match measure(&sides[s], *engine, path, options, work, round == 0)? {
                        Err(detail) => {
                            row.status = "error".into();
                            row.detail = Some(detail);
                        }
                        Ok(m) => {
                            let want = expected[c].get_or_insert_with(|| m.stdout.clone());
                            if let Some(d) = report::first_difference(want, &m.stdout) {
                                row.status = "mismatch".into();
                                row.detail = Some(d);
                            } else if m.sample.jit_fallback && row.status == "ok" {
                                row.status = "jit-fallback".into();
                            }
                            row.steps = row.steps.or(m.sample.steps);
                            let best = row.best_wall_ns.unwrap_or(u64::MAX);
                            row.best_wall_ns = Some(best.min(m.sample.exec_ns));
                        }
                    }
                }
            }
        }
    }
    for row in &mut rows {
        if row.status != "ok" {
            row.best_wall_ns = None;
        }
        row.steps_per_s = report::per_second(row.steps, row.best_wall_ns);
    }
    let interp: Vec<(String, String, Option<u64>)> = rows
        .iter()
        .filter(|r| r.engine == Engine::Interpreter.name())
        .map(|r| (r.side.clone(), r.capsule.clone(), r.steps))
        .collect();
    for row in &mut rows {
        let steps = interp
            .iter()
            .find(|(side, capsule, _)| *side == row.side && *capsule == row.capsule)
            .and_then(|(_, _, steps)| *steps);
        row.interp_steps_per_s = report::per_second(steps, row.best_wall_ns);
    }
    Ok(rows)
}

/// A directory of our own under the system temp dir, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("vm-bench-{}", std::process::id()));
        std::fs::create_dir(&dir).with_context(|| format!("create {}", dir.display()))?;
        Ok(Self(dir))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn measure_all(options: &Options, checkouts: Option<(&Path, &Path)>) -> Result<bool> {
    let scratch;
    let work = match &options.work_dir {
        Some(dir) => {
            std::fs::create_dir_all(dir)?;
            std::path::absolute(dir)?
        }
        None => {
            scratch = Scratch::new()?;
            scratch.0.clone()
        }
    };
    group::install_signal_forwarding();
    let mut commits = Vec::new();
    let sides = match checkouts {
        None => {
            if cfg!(debug_assertions) {
                eprintln!("warning: debug build, the times mean nothing; use --release");
            }
            vec![Side {
                name: "run",
                binary: std::env::current_exe()?,
                cwd: std::env::current_dir()?,
            }]
        }
        Some((baseline, branch)) => {
            let mut sides = Vec::new();
            for (name, root) in [("baseline", baseline), ("branch", branch)] {
                let root = std::path::absolute(root)?;
                commits.push((name.to_string(), compare::commit(&root)));
                sides.push(Side {
                    name,
                    binary: compare::build(&root, name, &work)?,
                    cwd: root,
                });
            }
            sides
        }
    };
    let rows = bench(&sides, options, &work)?;
    let report = Report {
        rounds: options.rounds,
        checkouts: commits,
        ratios: report::ratios(&rows),
        rows,
    };
    for (side, commit) in &report.checkouts {
        println!("{side}: {commit}");
    }
    print!("{}", report::table(&report));
    if let Some(path) = &options.json {
        std::fs::write(path, serde_json::to_string_pretty(&report)? + "\n")?;
    }
    Ok(!report.failed())
}

fn dispatch(cli: Cli) -> Result<bool> {
    match cli.command {
        Cmd::Run(options) => measure_all(&options, None),
        Cmd::Compare {
            baseline,
            branch,
            options,
        } => measure_all(&options, Some((&baseline, &branch))),
        Cmd::Worker {
            engine,
            capsule,
            result,
            aot_cache,
            cc,
            count_steps,
        } => {
            let sample = engine::run(engine, &capsule, &aot_cache, &cc, count_steps)?;
            std::fs::write(result, serde_json::to_string(&sample)?)?;
            Ok(true)
        }
    }
}

/// 0: every output agreed. 1: a mismatch or an engine failed. 2: the harness
/// itself could not run.
fn main() -> ExitCode {
    match dispatch(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("vm-bench: {e:#}");
            ExitCode::from(2)
        }
    }
}
