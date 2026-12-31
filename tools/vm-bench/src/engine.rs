//! One measurement, in a process of its own.
//!
//! Every engine runs in a child process: generated AOT code calls `exit(1)` on a
//! fault and invalid JIT code can raise a signal. The child's stdout is the
//! program's stdout and nothing else; the timing goes to a result file.
//!
//! The engine entry points are the ones `crush_lang_sdk::differential` and the
//! AOT differential tests use.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};
use crush_vm::fastvm::{Capability, FastVM, FastYield, Hal};
use crush_vm::io_print::PrintCap;
use crush_vm::memory::Arena;
use crush_vm::{PortableVm, Quotas};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Engine {
    Interpreter,
    Portable,
    Fastvm,
    Jit,
    AotRust,
    AotC,
}

impl Engine {
    pub const ALL: [Engine; 6] = [
        Engine::Interpreter,
        Engine::Portable,
        Engine::Fastvm,
        Engine::Jit,
        Engine::AotRust,
        Engine::AotC,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Engine::Interpreter => "interpreter",
            Engine::Portable => "portable",
            Engine::Fastvm => "fastvm",
            Engine::Jit => "jit",
            Engine::AotRust => "aot-rust",
            Engine::AotC => "aot-c",
        }
    }
}

/// What the child writes to its result file.
#[derive(Debug, Serialize, Deserialize)]
pub struct Sample {
    /// Wall time of execution alone, front-end and AOT build excluded.
    /// `jit` includes the Cranelift compile, which its engine does inside `run`.
    pub exec_ns: u64,
    /// Instructions executed, for the engines that count them.
    pub steps: Option<u64>,
    /// The JIT could not compile the program and ran it on FastVM instead.
    pub jit_fallback: bool,
}

/// FastVM has no HAL calls in a pure program.
#[derive(Debug)]
struct NoHal;
impl Hal for NoHal {}

fn quotas() -> Quotas {
    Quotas {
        max_steps: usize::MAX,
        max_output: 16 << 20,
        max_wall_time_ms: 600_000,
        ..Quotas::default()
    }
}

fn print_cap() -> (Vec<Arc<dyn Capability>>, Arc<Mutex<String>>) {
    let output = Arc::new(Mutex::new(String::new()));
    let cap: Arc<dyn Capability> = Arc::new(PrintCap::with_output(output.clone()));
    (vec![cap], output)
}

fn finished(y: FastYield) -> Result<()> {
    match y {
        FastYield::Finished(_) | FastYield::Value(_) => Ok(()),
        other => bail!("did not finish: {other:?}"),
    }
}

fn emit(output: &str) -> Result<()> {
    let mut out = std::io::stdout().lock();
    out.write_all(output.as_bytes())?;
    out.flush()?;
    Ok(())
}

fn elapsed_ns(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

pub fn run(
    engine: Engine,
    capsule: &Path,
    aot_cache: &Path,
    cc: &str,
    count_steps: bool,
) -> Result<Sample> {
    let source =
        std::fs::read_to_string(capsule).with_context(|| format!("read {}", capsule.display()))?;
    let casm =
        crush_frontend::compile_crush_source(&source).map_err(|e| anyhow!("frontend: {e}"))?;
    let mut sample = Sample {
        exec_ns: 0,
        steps: None,
        jit_fallback: false,
    };
    match engine {
        Engine::Interpreter => {
            let program = crush_lang_sdk::compile::casm_to_vm(&casm)?;
            let quotas = quotas();
            let start = Instant::now();
            let result = crush_vm::run(&program, &quotas);
            sample.exec_ns = elapsed_ns(start);
            let result = result.map_err(|e| anyhow!("{e}"))?;
            sample.steps = Some(result.steps as u64);
            emit(&result.output)?;
        }
        Engine::Portable => {
            let program = crush_lang_sdk::compile::casm_to_vm(&casm)?;
            let mut vm = PortableVm::new(program);
            vm.set_quotas(quotas());
            let start = Instant::now();
            let result = vm.run();
            sample.exec_ns = elapsed_ns(start);
            let result = result.map_err(|e| anyhow!("{e}"))?;
            sample.steps = Some(result.steps as u64);
            emit(&result.output)?;
        }
        Engine::Fastvm => {
            let lowered = crush_vm::fastvm::lower_program(&casm).map_err(|e| anyhow!("{e}"))?;
            let (caps, output) = print_cap();
            let mut vm = FastVM::new(lowered.clone(), caps, Arc::new(NoHal));
            let start = Instant::now();
            let mut y = vm.run(u32::MAX);
            while matches!(y, FastYield::BudgetExhausted) {
                y = vm.run(u32::MAX);
            }
            sample.exec_ns = elapsed_ns(start);
            finished(y)?;
            emit(&output.lock().map_err(|_| anyhow!("print lock"))?)?;
            if count_steps {
                // FastVM keeps no step counter: a second, untimed run one
                // instruction at a time, its output thrown away.
                let (caps, _discard) = print_cap();
                let mut vm = FastVM::new(lowered, caps, Arc::new(NoHal));
                let mut steps = 0u64;
                while vm.pc < vm.instructions.len() {
                    steps += 1;
                    if !matches!(vm.run(1), FastYield::BudgetExhausted) {
                        break;
                    }
                }
                sample.steps = Some(steps);
            }
        }
        Engine::Jit => {
            let lowered = crush_vm::fastvm::lower_program(&casm).map_err(|e| anyhow!("{e}"))?;
            let (caps, output) = print_cap();
            let jit = crush_jit::JitEngine::new()?.with_capabilities(caps);
            let mut arena = Arena::new();
            let mut ctx = crush_jit::runtime::JitContext::new();
            ctx.budget = u64::MAX;
            let start = Instant::now();
            let y = jit.run_with_ctx(&lowered, &mut ctx, &mut arena);
            sample.exec_ns = elapsed_ns(start);
            finished(y?)?;
            sample.jit_fallback = jit.compilation_count() == 0;
            emit(&output.lock().map_err(|_| anyhow!("print lock"))?)?;
        }
        Engine::AotRust | Engine::AotC => {
            let compiler = crush_aot::AotCompiler::new().with_cache_dir(aot_cache.to_path_buf());
            let so = if engine == Engine::AotRust {
                compiler.compile_casm(&casm, "vm_bench")?
            } else {
                compiler.compile_c(&casm, "vm_bench", cc)?
            };
            let module = crush_aot::Module::load(&so)?;
            // The module prints to stdout itself, as it runs.
            let start = Instant::now();
            let result = module.call_main();
            sample.exec_ns = elapsed_ns(start);
            result?;
        }
    }
    Ok(sample)
}
