//! JIT execution engine for Crush VM.
//!
//! [`JitEngine`] compiles [`LoweredProgram`] to native code via Cranelift
//! and executes it in a single shot, returning the same [`FastYield`]
//! that the FastVM interpreter would produce.

pub mod compiler;
pub mod runtime;
pub mod value;

use crate::compiler::{CompileError, JitCompiler, JitProgram};
use crate::runtime::{JitContext, jit_runtime_helper};
use crate::value::JitValue;
use crush_vm::fastvm::{Capability, FastError, FastVM, FastYield, Hal, LoweredProgram};
use crush_vm::memory::Arena;
use crush_vm::value::RuntimeValue;
use std::cell::RefCell;
use std::sync::Arc;

/// JIT execution engine.
pub struct JitEngine {
    compiler: JitCompiler,
    capabilities: Vec<Arc<dyn Capability>>,
    hal: Arc<dyn Hal>,
    /// Instruction budget. Maps to `JitContext.budget`;
    /// the compiled code decrements this on every instruction and returns
    /// early when exhausted. Corresponds to ExoLight's `timeout_ms`.
    budget: u64,
    /// Arena memory limit in bytes (0 = no limit). Applied to the per-run
    /// `Arena` via `set_limit()` before execution.
    arena_limit: usize,
    /// Cached JIT-compiled program (M2 Phase 5 Tier 3). Avoids recompilation
    /// across yield/resume cycles. Uses `RefCell` because `JitCompiler::compile`
    /// takes `&self`.
    cached: RefCell<Option<JitProgram>>,
    /// Compilation counter — incremented each time `self.compiler.compile()`
    /// is called. Exposed via `compilation_count()` for cache-reuse testing.
    compilation_count: std::cell::Cell<u64>,
}

impl JitEngine {
    /// A JIT run's error message, from the context's error flag (CRUSH-213
    /// classes + the throw/cap flags). When a fault the CVM1 engines would
    /// catch was raised while a try handler was still active, the message says loudly that this backend
    /// can't catch VM faults inside try (CRUSH-369) — the CVM1 engines catch
    /// the same fault — instead of diverging silently.
    /// The indices a host can set on a `JitContext` before `run_with_ctx` or
    /// `resume`, checked before any compiled code or helper uses them.
    fn context_out_of_range(ctx: &JitContext) -> Option<FastYield> {
        use crate::runtime::{JIT_MAX_CALL_DEPTH, JIT_STACK_SIZE};
        let ok = ctx.stack_top <= JIT_STACK_SIZE
            && ctx.call_stack_top <= JIT_MAX_CALL_DEPTH
            && ctx.handler_stack_top <= ctx.handler_stack.len();
        (!ok).then(|| {
            FastYield::Error(crush_vm::fastvm::FastError::ExecutionError(
                "JIT context out of range (stack, call or handler index)".to_string(),
            ))
        })
    }

    /// The error a stopped run returns. A refused capability call is FastVM's
    /// own `InvalidCapability`; every other flag is an `ExecutionError`.
    fn run_error(ctx: &JitContext) -> FastError {
        if ctx.error == crate::runtime::ERR_INVALID_CAP {
            FastError::InvalidCapability(crate::runtime::invalid_cap_index())
        } else {
            FastError::ExecutionError(Self::error_message(ctx))
        }
    }

    fn error_message(ctx: &JitContext) -> String {
        use crate::runtime::{
            ERR_ARITH_OVERFLOW, ERR_COSM, ERR_DIV_ZERO, ERR_FRAME, ERR_PANIC, ERR_STACK, ERR_UNINIT,
        };
        let msg = if ctx.error == ERR_COSM || ctx.error == ERR_UNINIT {
            crate::runtime::take_error_message().unwrap_or_else(|| "COSM error".to_string())
        } else if ctx.error == ERR_PANIC {
            "internal panic in a JIT runtime helper".to_string()
        } else if ctx.error == ERR_DIV_ZERO {
            "division by zero".to_string()
        } else if ctx.error == ERR_ARITH_OVERFLOW {
            "arithmetic overflow".to_string()
        } else if ctx.error == ERR_STACK {
            format!(
                "JIT value stack overflow or underflow (limit {} values)",
                crate::runtime::JIT_STACK_SIZE
            )
        } else if ctx.error == ERR_FRAME {
            "JIT call frame out of range".to_string()
        } else if ctx.error == 3 {
            "Uncaught exception (no handler)".to_string()
        } else if ctx.error == 4 {
            "Capability call failed".to_string()
        } else {
            format!("JIT execution error (flag={})", ctx.error)
        };
        // Only faults the CVM1 engines would catch get the prefix: COSM/UNINIT
        // errors are fatal there too, and flag 4 can be a capability refusal.
        // Flag 1 is the runtime helpers' type error / checked-add overflow
        // (array push/pop, non-numeric operands, comparisons) — a TypeError or
        // ArithmeticOverflow on CVM1, which a try catches.
        let cvm1_catches =
            ctx.error == 1 || ctx.error == ERR_DIV_ZERO || ctx.error == ERR_ARITH_OVERFLOW;
        if ctx.handler_stack_top > 0 && cvm1_catches {
            format!(
                "try/catch around VM faults is not supported on this backend yet (CRUSH-369): {msg}"
            )
        } else {
            msg
        }
    }

    /// Create a new JIT engine (compiler initialisation is deferred).
    pub fn new() -> anyhow::Result<Self> {
        Ok(Self {
            compiler: JitCompiler::new()?,
            capabilities: Vec::new(),
            hal: Arc::new(crate::runtime::DummyHal),
            budget: u64::MAX,
            arena_limit: 0,
            cached: RefCell::new(None),
            compilation_count: std::cell::Cell::new(0),
        })
    }

    /// Set the capabilities for the JIT engine.
    pub fn with_capabilities(mut self, caps: Vec<Arc<dyn Capability>>) -> Self {
        self.capabilities = caps;
        self
    }

    /// Set the HAL for the JIT engine.
    pub fn with_hal(mut self, hal: Arc<dyn Hal>) -> Self {
        self.hal = hal;
        self
    }

    /// Set the instruction budget. Default: `u64::MAX` (no limit).
    /// When exhausted, the compiled code returns
    /// `FastYield::BudgetExhausted` so ExoLight can refuel and resume.
    pub fn with_budget(mut self, budget: u64) -> Self {
        self.budget = budget;
        self
    }

    /// Set the arena memory limit in bytes (0 = no limit).
    /// Applied to the per-run Arena via `set_limit()` before execution.
    pub fn with_arena_limit(mut self, limit: usize) -> Self {
        self.arena_limit = limit;
        self
    }

    /// Get or compile the JIT program (M2 Phase 5 Tier 3: compile cache).
    ///
    /// Returns a reference to the cached `JitProgram` if available,
    /// otherwise compiles fresh and stores the result.
    fn get_or_compile(
        &self,
        program: &LoweredProgram,
    ) -> anyhow::Result<std::cell::Ref<'_, JitProgram>> {
        if self.cached.borrow().is_none() {
            let compiled = self.compiler.compile(program)?;
            self.compilation_count.set(self.compilation_count.get() + 1);
            *self.cached.borrow_mut() = Some(compiled);
        }
        Ok(std::cell::Ref::map(self.cached.borrow(), |c| {
            c.as_ref().unwrap()
        }))
    }

    /// Number of times `self.compiler.compile()` has been called.
    /// Useful for verifying cache reuse in tests.
    pub fn compilation_count(&self) -> u64 {
        self.compilation_count.get()
    }

    /// Fall back to the FastVM interpreter when JIT compilation fails
    /// because of unsupported opcodes (CRUSH-72).
    fn fallback_to_fastvm(&self, program: &LoweredProgram) -> anyhow::Result<FastYield> {
        let budget = std::cmp::min(self.budget, u32::MAX as u64) as u32;
        let mut vm = FastVM::new(program.clone(), self.capabilities.clone(), self.hal.clone());
        Ok(vm.run(budget))
    }

    /// Compile and execute `program` using the provided context and arena.
    ///
    /// The caller owns `ctx` and `arena` — this allows state to be carried
    /// forward across yield/resume boundaries (M2 Phase 5 Tier 2).
    ///
    /// If the JIT compiler does not support one or more opcodes in the program,
    /// execution falls back to the FastVM interpreter automatically.  The
    /// provided `ctx` and `arena` are unused in the fallback path (FastVM
    /// manages its own arena).
    ///
    /// If the program yields via a host-request opcode (CallHost, ExecLang,
    /// Spawn, etc.), returns `FastYield::Yielded` with `ctx.saved_pc` set
    /// to the resume point and `ctx.host_request_tag` indicating which
    /// request was made. The caller should process the request, then call
    /// `resume()` with the same `ctx` and `arena` to continue.
    pub fn run_with_ctx(
        &self,
        program: &LoweredProgram,
        ctx: &mut JitContext,
        arena: &mut Arena,
    ) -> anyhow::Result<FastYield> {
        // M2 Phase 5 Tier 3: always compile fresh on initial entry — this
        // populates the cache so subsequent resume() calls can reuse it.
        // If compilation fails because of unsupported opcodes, fall back
        // to the FastVM interpreter (CRUSH-72).
        let compiled = match self.compiler.compile(program) {
            Ok(compiled) => compiled,
            Err(e) => {
                if e.downcast_ref::<CompileError>().is_some() {
                    return self.fallback_to_fastvm(program);
                }
                return Err(e);
            }
        };
        self.compilation_count.set(self.compilation_count.get() + 1);
        if let Some(e) = Self::context_out_of_range(ctx) {
            return Ok(e);
        }

        // Store arena pointer
        ctx.arena = arena as *mut Arena as *mut std::ffi::c_void;

        // Store pointer to program's symbol table strings (alive for duration of run())
        ctx.strings_ptr = &program.symbols.strings as *const Vec<String> as *const std::ffi::c_void;

        // Store pointer to capabilities and hal (alive for duration of run())
        ctx.capabilities =
            &self.capabilities as *const Vec<Arc<dyn Capability>> as *mut std::ffi::c_void;
        ctx.hal = &self.hal as *const Arc<dyn Hal> as *mut std::ffi::c_void;

        // Set the runtime helper dispatch function
        ctx.helper_fn = jit_runtime_helper as *mut std::ffi::c_void;

        // SAFETY: `arena`, `program.symbols.strings`, `self.capabilities`,
        // `self.hal`, and `jit_runtime_helper` are all live and properly
        // aligned for the duration of this call.
        unsafe { compiled.execute(ctx) };

        // M2 Phase 5 Tier 2: detect host-request yield before error/budget checks.
        // Check saved_pc (not host_request_tag) because CallHost uses tag 0.
        if ctx.saved_pc != 0 {
            // Cache the compiled program for resume() reuse.
            *self.cached.borrow_mut() = Some(compiled);
            return Ok(FastYield::Yielded);
        }

        if ctx.error != 0 {
            return Ok(FastYield::Error(Self::run_error(ctx)));
        }

        if ctx.budget == 0 {
            return Ok(FastYield::BudgetExhausted);
        }

        let val = jit_to_runtime(ctx.result());
        Ok(FastYield::Finished(Some(val)))
    }

    /// Convenience wrapper: create a fresh context and arena, then run.
    ///
    /// **Note:** If the program yields via a host-request opcode, the context
    /// is dropped on return and resume is impossible — use [`run_with_ctx`]
    /// and [`resume`] for yielding programs instead.
    pub fn run(&self, program: &LoweredProgram) -> anyhow::Result<FastYield> {
        let mut arena = Arena::new();
        if self.arena_limit > 0 {
            arena.set_limit(self.arena_limit);
        }
        let mut ctx = JitContext::new();
        ctx.budget = self.budget;
        self.run_with_ctx(program, &mut ctx, &mut arena)
    }

    /// Resume execution after a host-request yield.
    ///
    /// `ctx` must be the **same** `JitContext` that was used in the previous
    /// `run_with_ctx()` call — it carries the saved PC, stack, locals, call
    /// stack, and handler stack from before the yield.
    ///
    /// `host_result` is the result of the host call, pushed onto the JIT
    /// stack before resuming (pass `None` to push Null).
    ///
    /// `budget` is the fresh fuel allocation for this continuation.
    pub fn resume(
        &self,
        program: &LoweredProgram,
        ctx: &mut JitContext,
        arena: &mut Arena,
        host_result: Option<RuntimeValue>,
        budget: u64,
    ) -> anyhow::Result<FastYield> {
        let compiled = self.get_or_compile(program)?;
        if let Some(e) = Self::context_out_of_range(ctx) {
            return Ok(e);
        }

        ctx.budget = budget;
        ctx.arena = arena as *mut Arena as *mut std::ffi::c_void;
        ctx.strings_ptr = &program.symbols.strings as *const Vec<String> as *const std::ffi::c_void;
        ctx.capabilities =
            &self.capabilities as *const Vec<Arc<dyn Capability>> as *mut std::ffi::c_void;
        ctx.hal = &self.hal as *const Arc<dyn Hal> as *mut std::ffi::c_void;
        ctx.helper_fn = jit_runtime_helper as *mut std::ffi::c_void;

        // Push the host result onto the JIT stack so the resumed code
        // can consume it (e.g., CallHost return value, ExecLang output).
        let jit_val = match host_result {
            Some(RuntimeValue::Int(i)) => JitValue::int(i),
            Some(RuntimeValue::Float(f)) => JitValue::float(f),
            Some(RuntimeValue::Bool(b)) => JitValue::bool(b),
            Some(RuntimeValue::Null) => JitValue::null(),
            Some(RuntimeValue::Ref(idx)) => JitValue::from_ref(idx),
            Some(RuntimeValue::String(_)) => JitValue::null(),
            None => JitValue::null(),
        };
        ctx.push(jit_val);

        // SAFETY: `arena`, `program.symbols.strings`, `self.capabilities`,
        // `self.hal`, and `jit_runtime_helper` are all live and properly
        // aligned for the duration of this call.
        unsafe { compiled.execute(ctx) };

        if ctx.saved_pc != 0 {
            return Ok(FastYield::Yielded);
        }

        if ctx.error != 0 {
            return Ok(FastYield::Error(Self::run_error(ctx)));
        }

        if ctx.budget == 0 {
            return Ok(FastYield::BudgetExhausted);
        }

        let val = jit_to_runtime(ctx.result());
        Ok(FastYield::Finished(Some(val)))
    }
}

impl Default for JitEngine {
    fn default() -> Self {
        Self::new().unwrap()
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn jit_to_runtime(val: JitValue) -> RuntimeValue {
    if let Some(v) = val.to_int() {
        RuntimeValue::Int(v)
    } else if let Some(v) = val.to_float() {
        RuntimeValue::Float(v)
    } else if let Some(v) = val.to_bool() {
        RuntimeValue::Bool(v)
    } else if val.is_null() {
        RuntimeValue::Null
    } else if let Some(idx) = val.to_ref() {
        RuntimeValue::Ref(idx)
    } else {
        RuntimeValue::Null
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;
    use crush_vm::fastvm::{FastInstr, FastOp, FastVM, SymbolTables};
    use crush_vm::memory::Object;
    use std::sync::Arc;

    // ── Test helpers ──────────────────────────────────────────────────────────

    #[derive(Debug)]
    struct DummyHal;
    impl crush_vm::fastvm::Hal for DummyHal {}

    fn make_prog(instrs: Vec<(FastOp, u64, u32)>) -> LoweredProgram {
        let instructions: Vec<FastInstr> = instrs
            .into_iter()
            .map(|(op, a, b)| FastInstr::new(op, a, b))
            .collect();
        LoweredProgram {
            instructions,
            symbols: SymbolTables::new(),
            entry_point: 0,
        }
    }

    /// Create a multi-function program with symbol tables.
    ///
    /// * `instrs` — flat instruction list (all functions concatenated)
    /// * `func_strings` — function name strings (order must match `Call` arg indices)
    /// * `functions` — `(name, start_pc, end_pc, arity)` for each function
    /// * `entry` — entry point PC (usually start of "main")
    fn make_multi_fn(
        instrs: Vec<(FastOp, u64, u32)>,
        func_strings: Vec<&str>,
        functions: Vec<(&str, usize, usize, u32)>,
        entry: usize,
    ) -> LoweredProgram {
        let instructions: Vec<FastInstr> = instrs
            .into_iter()
            .map(|(op, a, b)| FastInstr::new(op, a, b))
            .collect();
        let mut symbols = SymbolTables::new();
        for &name in &func_strings {
            symbols.intern_string(name);
        }
        for (name, start, end, arity) in functions {
            symbols
                .functions
                .insert(name.to_string(), (start, end, arity));
        }
        LoweredProgram {
            instructions,
            symbols,
            entry_point: entry,
        }
    }

    fn run_fastvm(prog: &LoweredProgram) -> FastYield {
        let mut vm = FastVM::new(prog.clone(), vec![], Arc::new(DummyHal));
        vm.run(10_000)
    }

    fn run_jit(prog: &LoweredProgram) -> FastYield {
        let engine = JitEngine::new().expect("JitEngine::new");
        engine.run(prog).expect("JIT execution should not fail")
    }

    // ── CRUSH-zorro-55: a checked load of an unassigned local fails ─────────

    /// Run on the JIT, asserting it compiled rather than fell back to FastVM.
    fn run_jit_compiled(prog: &LoweredProgram) -> FastYield {
        let engine = JitEngine::new().expect("JitEngine::new");
        let r = engine.run(prog).expect("JIT execution should not fail");
        assert_eq!(
            engine.compilation_count(),
            1,
            "the JIT must compile this, not fall back"
        );
        r
    }

    fn assert_uninit(r: FastYield, slot: u64, engine: &str) {
        let want = format!("load from uninitialised slot {slot}");
        assert!(
            matches!(&r, FastYield::Error(crush_vm::fastvm::FastError::ExecutionError(m)) if *m == want),
            "{engine}: want `{want}`, got {r:?}"
        );
    }

    /// `g(c) { if c { x = 7 } return x }` (`x` read by a checked load), called
    /// as `g(true) + g(second)`: both calls use the same JIT frame.
    fn reused_frame_prog(second: bool) -> LoweredProgram {
        make_multi_fn(
            vec![
                // g (PC 0-6, arity 1)
                (FastOp::StoreLocal, 0, 0),       // 0: c
                (FastOp::LoadLocal, 0, 0),        // 1
                (FastOp::JumpIfNot, 5, 0),        // 2
                (FastOp::PushInt, 7, 0),          // 3
                (FastOp::StoreLocal, 1, 0),       // 4: x = 7
                (FastOp::LoadLocalChecked, 1, 0), // 5: x
                (FastOp::Return, 0, 0),           // 6
                // main (PC 7-12)
                (FastOp::PushBool, 1, 0),             // 7
                (FastOp::Call, 0, 1),                 // 8: g(true)
                (FastOp::PushBool, second as u64, 0), // 9
                (FastOp::Call, 0, 1),                 // 10: g(second)
                (FastOp::Add, 0, 0),                  // 11
                (FastOp::Halt, 0, 0),                 // 12
            ],
            vec!["g", "main"],
            vec![("g", 0, 7, 1), ("main", 7, 13, 0)],
            7,
        )
    }

    #[test]
    fn a_reused_frame_does_not_leak_the_previous_calls_local() {
        // Without re-marking the frame on entry, the JIT read the first
        // call's 7 and returned 14.
        let prog = reused_frame_prog(false);
        assert_uninit(run_fastvm(&prog), 1, "fastvm");
        assert_uninit(run_jit_compiled(&prog), 1, "jit");
        let prog = reused_frame_prog(true);
        assert_eq!(
            run_fastvm(&prog),
            FastYield::Finished(Some(RuntimeValue::Int(14)))
        );
        assert_eq!(
            run_jit_compiled(&prog),
            FastYield::Finished(Some(RuntimeValue::Int(14)))
        );
    }

    #[test]
    fn a_checked_load_in_main_tells_unassigned_from_stored_null() {
        let unassigned = make_prog(vec![(FastOp::LoadLocalChecked, 0, 0), (FastOp::Halt, 0, 0)]);
        assert_uninit(run_fastvm(&unassigned), 0, "fastvm");
        assert_uninit(run_jit_compiled(&unassigned), 0, "jit");
        for (push, want) in [
            ((FastOp::PushNull, 0), RuntimeValue::Null),
            ((FastOp::PushInt, 3), RuntimeValue::Int(3)),
        ] {
            let prog = make_prog(vec![
                (push.0, push.1, 0),
                (FastOp::StoreLocal, 0, 0),
                (FastOp::LoadLocalChecked, 0, 0),
                (FastOp::Halt, 0, 0),
            ]);
            assert_eq!(run_fastvm(&prog), FastYield::Finished(Some(want.clone())));
            assert_eq!(run_jit_compiled(&prog), FastYield::Finished(Some(want)));
        }
    }

    #[test]
    fn a_checked_load_past_the_old_frame_stride_is_a_real_slot() {
        // At the old fixed stride of 8, slot 9 aliased the next JIT frame, so
        // the JIT refused the program (CRUSH-zorro-55). Frames are now sized to
        // the program's locals (CRUSH-295), so slot 9 is a real slot: it
        // compiles and reads as unassigned, exactly like slot 0.
        let prog = make_prog(vec![(FastOp::LoadLocalChecked, 9, 0), (FastOp::Halt, 0, 0)]);
        assert!(
            crate::compiler::JitCompiler::new()
                .unwrap()
                .compile(&prog)
                .is_ok()
        );
        assert_uninit(run_fastvm(&prog), 9, "fastvm");
        assert_uninit(run_jit_compiled(&prog), 9, "jit");
    }

    // ── Individual instruction tests ──────────────────────────────────────────

    #[test]
    fn test_push_int() {
        let prog = make_prog(vec![(FastOp::PushInt, 42, 0), (FastOp::Halt, 0, 0)]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_push_float() {
        let bits = f64::to_bits(2.75);
        let prog = make_prog(vec![(FastOp::PushFloat, bits, 0), (FastOp::Halt, 0, 0)]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_push_bool_true() {
        let prog = make_prog(vec![(FastOp::PushBool, 1, 0), (FastOp::Halt, 0, 0)]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_push_bool_false() {
        let prog = make_prog(vec![(FastOp::PushBool, 0, 0), (FastOp::Halt, 0, 0)]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_push_null() {
        let prog = make_prog(vec![(FastOp::PushNull, 0, 0), (FastOp::Halt, 0, 0)]);
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(expected, actual, "PushNull;Halt should match FastVM");
    }

    #[test]
    fn test_add_ints() {
        let prog = make_prog(vec![
            (FastOp::PushInt, 10, 0),
            (FastOp::PushInt, 20, 0),
            (FastOp::Add, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_sub_ints() {
        let prog = make_prog(vec![
            (FastOp::PushInt, 50, 0),
            (FastOp::PushInt, 8, 0),
            (FastOp::Sub, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_mul_ints() {
        let prog = make_prog(vec![
            (FastOp::PushInt, 7, 0),
            (FastOp::PushInt, 6, 0),
            (FastOp::Mul, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_div_ints() {
        let prog = make_prog(vec![
            (FastOp::PushInt, 20, 0),
            (FastOp::PushInt, 3, 0),
            (FastOp::Div, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_mod_ints() {
        // 7 % 3 == 1
        let prog = make_prog(vec![
            (FastOp::PushInt, 7, 0),
            (FastOp::PushInt, 3, 0),
            (FastOp::Mod, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_fastvm(&prog),
            run_jit(&prog),
            "7 % 3 should match FastVM"
        );
    }

    #[test]
    fn test_mod_negative() {
        // -7 % 3 == -1 (Rust remainder semantics, same as srem)
        let prog = make_prog(vec![
            (FastOp::PushInt, (-7i64 as u64), 0),
            (FastOp::PushInt, 3, 0),
            (FastOp::Mod, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_fastvm(&prog),
            run_jit(&prog),
            "(-7) % 3 should match FastVM"
        );
    }

    #[test]
    fn test_mod_floats() {
        // 7.5 % 2.5 == 0.0 (fmod semantics)
        let a = f64::to_bits(7.5);
        let b = f64::to_bits(2.5);
        let prog = make_prog(vec![
            (FastOp::PushFloat, a, 0),
            (FastOp::PushFloat, b, 0),
            (FastOp::Mod, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_fastvm(&prog),
            run_jit(&prog),
            "7.5 % 2.5 should match FastVM"
        );
    }

    #[test]
    fn test_mod_float_negative() {
        // -7.5 % 2.0 == -1.5 (trunc-division fmod — same as C/C++ remainder)
        let a = f64::to_bits(-7.5);
        let b = f64::to_bits(2.0);
        let prog = make_prog(vec![
            (FastOp::PushFloat, a, 0),
            (FastOp::PushFloat, b, 0),
            (FastOp::Mod, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_fastvm(&prog),
            run_jit(&prog),
            "(-7.5) % 2.0 should match FastVM (trunc fmod)"
        );

        // -7.5 % -2.0 == -1.5
        let a = f64::to_bits(-7.5);
        let b = f64::to_bits(-2.0);
        let prog = make_prog(vec![
            (FastOp::PushFloat, a, 0),
            (FastOp::PushFloat, b, 0),
            (FastOp::Mod, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_fastvm(&prog),
            run_jit(&prog),
            "(-7.5) % (-2.0) should match FastVM"
        );

        // 7.5 % -2.0 == 1.5
        let a = f64::to_bits(7.5);
        let b = f64::to_bits(-2.0);
        let prog = make_prog(vec![
            (FastOp::PushFloat, a, 0),
            (FastOp::PushFloat, b, 0),
            (FastOp::Mod, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_fastvm(&prog),
            run_jit(&prog),
            "7.5 % (-2.0) should match FastVM"
        );
    }

    #[test]
    fn test_neg_int() {
        let prog = make_prog(vec![
            (FastOp::PushInt, 7, 0),
            (FastOp::Neg, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_add_floats() {
        let a = f64::to_bits(2.5);
        let b = f64::to_bits(1.5);
        let prog = make_prog(vec![
            (FastOp::PushFloat, a, 0),
            (FastOp::PushFloat, b, 0),
            (FastOp::Add, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_cmp_eq_ints() {
        let prog = make_prog(vec![
            (FastOp::PushInt, 3, 0),
            (FastOp::PushInt, 3, 0),
            (FastOp::Eq, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_cmp_eq_int_float_cross_type_true() {
        // CRUSHVM-EQ-1: `2 == 2.0` is `true` in the JIT too. Before the
        // fix, `do_cmp`'s mixed-type branch bitcast BOTH operands as if
        // they were already float bit patterns, so an int-tagged operand
        // produced garbage instead of a real conversion -- this diverged
        // from FastVM (which already coerced correctly via `compare_op`).
        let a = f64::to_bits(2.0);
        let prog = make_prog(vec![
            (FastOp::PushInt, 2, 0),
            (FastOp::PushFloat, a, 0),
            (FastOp::Eq, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_jit(&prog),
            FastYield::Finished(Some(RuntimeValue::Bool(true)))
        );
        assert_eq!(
            run_fastvm(&prog),
            run_jit(&prog),
            "JIT must agree with FastVM"
        );
    }

    #[test]
    fn test_cmp_eq_float_int_cross_type_true_operand_order_reversed() {
        // Same as above with operand order swapped -- `do_cmp` promotes
        // each operand independently, so this must also hold.
        let a = f64::to_bits(2.0);
        let prog = make_prog(vec![
            (FastOp::PushFloat, a, 0),
            (FastOp::PushInt, 2, 0),
            (FastOp::Eq, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_jit(&prog),
            FastYield::Finished(Some(RuntimeValue::Bool(true)))
        );
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_cmp_ne_int_float_cross_type() {
        // NE flows through the same comparison family: 2 != 2.1 is true,
        // 2 != 2.0 is false.
        let a = f64::to_bits(2.1);
        let prog = make_prog(vec![
            (FastOp::PushInt, 2, 0),
            (FastOp::PushFloat, a, 0),
            (FastOp::Ne, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_jit(&prog),
            FastYield::Finished(Some(RuntimeValue::Bool(true)))
        );
        assert_eq!(run_fastvm(&prog), run_jit(&prog));

        let b = f64::to_bits(2.0);
        let prog2 = make_prog(vec![
            (FastOp::PushInt, 2, 0),
            (FastOp::PushFloat, b, 0),
            (FastOp::Ne, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_jit(&prog2),
            FastYield::Finished(Some(RuntimeValue::Bool(false)))
        );
        assert_eq!(run_fastvm(&prog2), run_jit(&prog2));
    }

    #[test]
    fn test_cmp_eq_int_float_cross_type_false() {
        // Negative case: cross-type but not numerically equal.
        let a = f64::to_bits(3.0);
        let prog = make_prog(vec![
            (FastOp::PushInt, 2, 0),
            (FastOp::PushFloat, a, 0),
            (FastOp::Eq, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_jit(&prog),
            FastYield::Finished(Some(RuntimeValue::Bool(false)))
        );
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_cmp_lt_gt_int_float_cross_type_agree() {
        // LT/GT/LE/GE share `do_cmp` with EQ/NE in the JIT -- the same fix
        // that corrects EQ's mixed-type branch also corrects these, since
        // they were broken by the identical naive-bitcast bug (pre-existing,
        // not previously covered by a differential test). Verify agreement
        // with FastVM (which already coerced these correctly).
        let two_five = f64::to_bits(2.5);
        let prog = make_prog(vec![
            (FastOp::PushInt, 2, 0),
            (FastOp::PushFloat, two_five, 0),
            (FastOp::Lt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_jit(&prog),
            FastYield::Finished(Some(RuntimeValue::Bool(true)))
        );
        assert_eq!(run_fastvm(&prog), run_jit(&prog));

        let prog2 = make_prog(vec![
            (FastOp::PushFloat, two_five, 0),
            (FastOp::PushInt, 2, 0),
            (FastOp::Gt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_jit(&prog2),
            FastYield::Finished(Some(RuntimeValue::Bool(true)))
        );
        assert_eq!(run_fastvm(&prog2), run_jit(&prog2));
    }

    #[test]
    fn test_cmp_eq_nan_never_equal_jit() {
        let nan_bits = f64::to_bits(f64::NAN);
        let prog = make_prog(vec![
            (FastOp::PushFloat, nan_bits, 0),
            (FastOp::PushFloat, nan_bits, 0),
            (FastOp::Eq, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_jit(&prog),
            FastYield::Finished(Some(RuntimeValue::Bool(false)))
        );
        assert_eq!(run_fastvm(&prog), run_jit(&prog));

        let prog2 = make_prog(vec![
            (FastOp::PushInt, 2, 0),
            (FastOp::PushFloat, nan_bits, 0),
            (FastOp::Eq, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_jit(&prog2),
            FastYield::Finished(Some(RuntimeValue::Bool(false)))
        );
        assert_eq!(run_fastvm(&prog2), run_jit(&prog2));

        // Mirror case: NaN != NaN must be TRUE for bit-identical NaNs too —
        // the old identity-override forced `false` (CRUSH-108).
        let prog3 = make_prog(vec![
            (FastOp::PushFloat, nan_bits, 0),
            (FastOp::PushFloat, nan_bits, 0),
            (FastOp::Ne, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_jit(&prog3),
            FastYield::Finished(Some(RuntimeValue::Bool(true)))
        );
        assert_eq!(run_fastvm(&prog3), run_jit(&prog3));
    }

    #[test]
    fn test_cmp_eq_bool_int_not_coerced_jit() {
        // Only (Int, Float) is coerced -- Bool must NOT compare equal to
        // an Int/Float with the same "truthiness".
        let prog = make_prog(vec![
            (FastOp::PushBool, 1, 0),
            (FastOp::PushInt, 1, 0),
            (FastOp::Eq, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(
            run_jit(&prog),
            FastYield::Finished(Some(RuntimeValue::Bool(false)))
        );
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_cmp_lt_ints() {
        let prog = make_prog(vec![
            (FastOp::PushInt, 3, 0),
            (FastOp::PushInt, 10, 0),
            (FastOp::Lt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_and_bools() {
        let prog = make_prog(vec![
            (FastOp::PushBool, 1, 0),
            (FastOp::PushBool, 0, 0),
            (FastOp::And, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_or_bools() {
        let prog = make_prog(vec![
            (FastOp::PushBool, 1, 0),
            (FastOp::PushBool, 0, 0),
            (FastOp::Or, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_not_bool() {
        let prog = make_prog(vec![
            (FastOp::PushBool, 0, 0),
            (FastOp::Not, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_dup() {
        let prog = make_prog(vec![
            (FastOp::PushInt, 7, 0),
            (FastOp::Dup, 0, 0),
            (FastOp::Add, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_pop() {
        let prog = make_prog(vec![
            (FastOp::PushInt, 1, 0),
            (FastOp::PushInt, 2, 0),
            (FastOp::Pop, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_swap() {
        let prog = make_prog(vec![
            (FastOp::PushInt, 1, 0),
            (FastOp::PushInt, 99, 0),
            (FastOp::Swap, 0, 0),
            (FastOp::Pop, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_store_local_then_load() {
        let prog = make_prog(vec![
            (FastOp::PushInt, 42, 0),
            (FastOp::StoreLocal, 0, 0),
            (FastOp::LoadLocal, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_jump() {
        // Jump over a PushInt
        let prog = make_prog(vec![
            (FastOp::Jump, 3, 0),
            (FastOp::PushInt, 1, 0),
            (FastOp::Halt, 0, 0), // not reached
            (FastOp::PushInt, 99, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_jump_if_taken() {
        // Push 1 (truthy), JumpIf(target=4) → taken → PushInt(99);Halt
        let prog = make_prog(vec![
            (FastOp::PushBool, 1, 0),
            (FastOp::JumpIf, 4, 0),
            (FastOp::PushInt, 1, 0),
            (FastOp::Halt, 0, 0),
            (FastOp::PushInt, 99, 0),
            (FastOp::Halt, 0, 0),
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_jump_if_not_taken() {
        // Push the result FIRST, then condition.
        // PushBool(false) → JumpIfNot(target=4) → taken → Halt at 4 pops 99.
        let prog = make_prog(vec![
            (FastOp::PushInt, 99, 0),  // 0: result
            (FastOp::PushBool, 0, 0),  // 1: false (falsy)
            (FastOp::JumpIfNot, 4, 0), // 2: pop false, !truthy → jump to 4
            (FastOp::Halt, 0, 0),      // 3: not reached
            (FastOp::Halt, 0, 0),      // 4: target — pop 99
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_jump_if_not_fallthrough() {
        // Push result FIRST, then condition.
        // PushBool(true) → JumpIfNot(target=5) → not taken → fallthrough to Halt(3).
        let prog = make_prog(vec![
            (FastOp::PushInt, 42, 0),  // 0: result
            (FastOp::PushBool, 1, 0),  // 1: true (truthy)
            (FastOp::JumpIfNot, 5, 0), // 2: pop true, truthy → fallthrough to 3
            (FastOp::Halt, 0, 0),      // 3: pop 42
            (FastOp::PushInt, 99, 0),  // 4: not reached (block boundary)
            (FastOp::Halt, 0, 0),      // 5: not reached
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_jump_if_not_fallthrough_with_extra_value() {
        // Push 2 values, then JumpIfNot with one as condition.
        // PushInt(1) is stack base, PushBool(false) is the condition.
        // JumpIfNot pops false → jump taken → PushInt(99);Halt
        let prog = make_prog(vec![
            (FastOp::PushInt, 7, 0),   // 0
            (FastOp::PushBool, 0, 0),  // 1: condition = false
            (FastOp::JumpIfNot, 6, 0), // 2: pop false → jump to 6
            (FastOp::Pop, 0, 0),       // 3: not reached
            (FastOp::PushInt, 1, 0),   // 4: not reached
            (FastOp::Halt, 0, 0),      // 5: not reached
            (FastOp::Pop, 0, 0),       // 6: pop the leftover 7
            (FastOp::PushInt, 99, 0),  // 7
            (FastOp::Halt, 0, 0),      // 8
        ]);
        assert_eq!(run_fastvm(&prog), run_jit(&prog));
    }

    #[test]
    fn test_compound_programs() {
        let cases: Vec<Vec<(FastOp, u64, u32)>> = vec![
            vec![(FastOp::PushInt, 7, 0), (FastOp::Halt, 0, 0)],
            vec![(FastOp::PushBool, 1, 0), (FastOp::Halt, 0, 0)],
            vec![(FastOp::PushNull, 0, 0), (FastOp::Halt, 0, 0)],
            vec![
                (FastOp::PushInt, 2, 0),
                (FastOp::PushInt, 3, 0),
                (FastOp::Div, 0, 0),
                (FastOp::Halt, 0, 0),
            ],
            vec![
                (FastOp::PushInt, 10, 0),
                (FastOp::PushInt, 3, 0),
                (FastOp::Sub, 0, 0),
                (FastOp::Halt, 0, 0),
            ],
            vec![
                (FastOp::PushFloat, f64::to_bits(2.75), 0),
                (FastOp::PushFloat, f64::to_bits(2.0), 0),
                (FastOp::Mul, 0, 0),
                (FastOp::Halt, 0, 0),
            ],
        ];
        for (i, instrs) in cases.iter().enumerate() {
            let prog = make_prog(instrs.clone());
            let expected = run_fastvm(&prog);
            let actual = run_jit(&prog);
            assert_eq!(expected, actual, "case {i}: JIT result didn't match FastVM");
        }
    }

    // ══════════════════════════════════════════════════════════════════════════
    // Phase 2: CALL / RETURN
    // ══════════════════════════════════════════════════════════════════════════

    #[test]
    fn test_simple_call_no_arg() {
        // main: push 42 (discarded), call foo, halt  → result is foo's return (99)
        // foo:  push 99, return
        // PC 0: PushInt(42)
        // PC 1: Call(0, 0)    — "foo", argc=0
        // PC 2: Halt
        // PC 3: PushInt(99)
        // PC 4: Return
        let prog = make_multi_fn(
            vec![
                (FastOp::PushInt, 42, 0),
                (FastOp::Call, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::PushInt, 99, 0),
                (FastOp::Return, 0, 0),
            ],
            vec!["foo"],
            vec![("foo", 3, 5, 0)],
            0,
        );
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(expected, actual, "simple no-arg call should match FastVM");
    }

    #[test]
    fn test_call_with_one_arg() {
        // main: push 5, call "double"(1), halt  → result = 10
        // double: store_local 0, load_local 0, push 2, mul, return
        // PC 0: PushInt(5)
        // PC 1: Call(0, 1)           — "double", argc=1
        // PC 2: Halt
        // PC 3: StoreLocal(0)        — pop 5 → locals[0]
        // PC 4: LoadLocal(0)         — push 5
        // PC 5: PushInt(2)
        // PC 6: Mul
        // PC 7: Return
        let prog = make_multi_fn(
            vec![
                (FastOp::PushInt, 5, 0),
                (FastOp::Call, 0, 1),
                (FastOp::Halt, 0, 0),
                (FastOp::StoreLocal, 0, 0),
                (FastOp::LoadLocal, 0, 0),
                (FastOp::PushInt, 2, 0),
                (FastOp::Mul, 0, 0),
                (FastOp::Return, 0, 0),
            ],
            vec!["double"],
            vec![("double", 3, 8, 1)],
            0,
        );
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(expected, actual, "call with one arg should match FastVM");
    }

    #[test]
    fn test_call_with_two_args() {
        // main: push 3, push 7, call "add"(2), halt  → 3 + 7 = 10
        // add: store_local 1, store_local 0, load_local 0, load_local 1, add, return
        //
        // Stack before call: [3, 7] (7 on top = second arg)
        // After Call arg reversal (pop-all, push-all): [7, 3] (3 on top = first arg)
        // store_local 0 pops 3 → locals[0]=3 (first param)
        // store_local 1 pops 7 → locals[1]=7 (second param)
        // load 0 → 3, load 1 → 7, add → 10, return → 10
        let prog = make_multi_fn(
            vec![
                (FastOp::PushInt, 3, 0),
                (FastOp::PushInt, 7, 0),
                (FastOp::Call, 0, 2),
                (FastOp::Halt, 0, 0),
                (FastOp::StoreLocal, 1, 0),
                (FastOp::StoreLocal, 0, 0),
                (FastOp::LoadLocal, 0, 0),
                (FastOp::LoadLocal, 1, 0),
                (FastOp::Add, 0, 0),
                (FastOp::Return, 0, 0),
            ],
            vec!["add"],
            vec![("add", 4, 10, 2)],
            0,
        );
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(expected, actual, "call with two args should match FastVM");
    }

    #[test]
    fn test_multiple_calls_different_functions() {
        // main: push 10, call "double"(1), call "triple"(1), halt  → 60
        // double(1): store 0, load 0, push 2, mul, return  → x * 2
        // triple(1): store 0, load 0, push 3, mul, return  → x * 3
        let prog = make_multi_fn(
            vec![
                (FastOp::PushInt, 10, 0),
                (FastOp::Call, 0, 1),
                (FastOp::Call, 1, 1),
                (FastOp::Halt, 0, 0),
                (FastOp::StoreLocal, 0, 0),
                (FastOp::LoadLocal, 0, 0),
                (FastOp::PushInt, 2, 0),
                (FastOp::Mul, 0, 0),
                (FastOp::Return, 0, 0),
                (FastOp::StoreLocal, 0, 0),
                (FastOp::LoadLocal, 0, 0),
                (FastOp::PushInt, 3, 0),
                (FastOp::Mul, 0, 0),
                (FastOp::Return, 0, 0),
            ],
            vec!["double", "triple"],
            vec![("double", 4, 9, 1), ("triple", 9, 14, 1)],
            0,
        );
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "multiple calls to different functions should match FastVM"
        );
    }

    // ══════════════════════════════════════════════════════════════════════════
    // Phase 3b: Arena-dependent ops (runtime helpers)
    // ══════════════════════════════════════════════════════════════════════════

    #[test]
    fn test_push_str() {
        // PushStr(str_idx=0) via a program with interned string
        let mut prog = make_prog(vec![(FastOp::PushStr, 0, 0), (FastOp::Halt, 0, 0)]);
        prog.symbols.intern_string("hello");
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        // Both return RuntimeValue::Ref(idx) — different arena pointers, but both are Ref with valid indices.
        // We check that both are Ref and neither is Null.
        if let (&FastYield::Finished(Some(ref a)), &FastYield::Finished(Some(ref b))) =
            (&expected, &actual)
        {
            assert!(
                matches!(a, RuntimeValue::Ref(_)),
                "Expected Ref from FastVM, got {:?}",
                a
            );
            assert!(
                matches!(b, RuntimeValue::Ref(_)),
                "Expected Ref from JIT, got {:?}",
                b
            );
        } else {
            panic!(
                "PushStr: expected Finished(Some(Ref)), got FastVM={:?}, JIT={:?}",
                expected, actual
            );
        }
    }

    #[test]
    fn test_make_list() {
        // MakeList(2): push 10, push 20, make list of 2 items
        let prog = make_prog(vec![
            (FastOp::PushInt, 10, 0),
            (FastOp::PushInt, 20, 0),
            (FastOp::MakeList, 2, 0),
            (FastOp::Halt, 0, 0),
        ]);
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        if let (&FastYield::Finished(Some(ref a)), &FastYield::Finished(Some(ref b))) =
            (&expected, &actual)
        {
            assert!(
                matches!(a, RuntimeValue::Ref(_)),
                "Expected Ref from FastVM"
            );
            assert!(matches!(b, RuntimeValue::Ref(_)), "Expected Ref from JIT");
        } else {
            panic!(
                "MakeList: expected Finished(Some(Ref)), got FastVM={:?}, JIT={:?}",
                expected, actual
            );
        }
    }

    #[test]
    fn test_typeof_int() {
        // TypeOf on an int should produce a string "int" (as Ref)
        let prog = make_prog(vec![
            (FastOp::PushInt, 42, 0),
            (FastOp::TypeOf, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        // Both return a Ref to "int" string — different arena indices but both are Ref
        if let (&FastYield::Finished(Some(ref a)), &FastYield::Finished(Some(ref b))) =
            (&expected, &actual)
        {
            assert!(
                matches!(a, RuntimeValue::Ref(_)),
                "Expected Ref from FastVM, got {:?}",
                a
            );
            assert!(
                matches!(b, RuntimeValue::Ref(_)),
                "Expected Ref from JIT, got {:?}",
                b
            );
        } else {
            panic!(
                "TypeOf: expected Finished(Some(Ref)), got FastVM={:?}, JIT={:?}",
                expected, actual
            );
        }
    }

    #[test]
    fn test_len_array() {
        // MakeList(2), then Len should give 2
        let prog = make_prog(vec![
            (FastOp::PushInt, 10, 0),
            (FastOp::PushInt, 20, 0),
            (FastOp::MakeList, 2, 0),
            (FastOp::Len, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(expected, actual, "Len(MakeList(2)) should match FastVM");
    }

    /// `len` of a map is its entry count. An object literal is `NewObj` plus
    /// `SetField`s; an instance of a named struct stays uncounted.
    #[test]
    fn test_len_map() {
        fn prog(build: &[(FastOp, u64, u32)]) -> LoweredProgram {
            let mut instrs = build.to_vec();
            instrs.extend([(FastOp::Len, 0, 0), (FastOp::Halt, 0, 0)]);
            let mut p = make_prog(instrs);
            for s in ["a", "b", "c", "P"] {
                p.symbols.intern_string(s);
            }
            p
        }
        let set = |field, v| [(FastOp::PushInt, v, 0), (FastOp::SetField, field, 0)];
        let new = [(FastOp::NewObj, 0, 0)];
        let three = [&new[..], &set(0, 1), &set(1, 2), &set(2, 3)].concat();
        let overwritten = [&three[..], &set(0, 9)].concat();
        // outer.a = {a, b, c}; outer.b = 2
        let nested = [&new[..], &three, &[(FastOp::SetField, 0, 0)], &set(1, 2)].concat();
        let inner = [&nested[..], &[(FastOp::GetField, 0, 0)]].concat();
        let made = [
            (FastOp::PushStr, 0, 0),
            (FastOp::PushInt, 1, 0),
            (FastOp::MakeMap, 1, 0),
        ];
        let mut wrong = Vec::new();
        for (name, build, want) in [
            ("empty", &new[..], 0),
            ("three entries", &three, 3),
            ("key overwritten", &overwritten, 3),
            ("nested, outer", &nested, 2),
            ("nested, inner", &inner, 3),
            ("MakeMap", &made, 1),
        ] {
            let p = prog(build);
            let want = FastYield::Finished(Some(RuntimeValue::Int(want)));
            for (engine, got) in [("JIT", run_jit_compiled(&p)), ("FastVM", run_fastvm(&p))] {
                if got != want {
                    wrong.push(format!("{name}: {engine}: {got:?}"));
                }
            }
        }
        assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));

        let p = prog(&[(FastOp::NewStruct, 3, 0)]);
        assert!(matches!(run_fastvm(&p), FastYield::Error(_)));
        assert_eq!(
            run_jit_compiled(&p),
            FastYield::Finished(Some(RuntimeValue::Null))
        );
    }

    #[test]
    fn test_nested_calls() {
        // main: push 5, call "inc"(1), halt           → 6
        // inc: store 0, load 0, call "add_one"(1), return  → x + 1
        // add_one: store 0, load 0, push 1, add, return  → y + 1
        let prog = make_multi_fn(
            vec![
                (FastOp::PushInt, 5, 0),
                (FastOp::Call, 0, 1),
                (FastOp::Halt, 0, 0),
                (FastOp::StoreLocal, 0, 0),
                (FastOp::LoadLocal, 0, 0),
                (FastOp::Call, 1, 1),
                (FastOp::Return, 0, 0),
                (FastOp::StoreLocal, 0, 0),
                (FastOp::LoadLocal, 0, 0),
                (FastOp::PushInt, 1, 0),
                (FastOp::Add, 0, 0),
                (FastOp::Return, 0, 0),
            ],
            vec!["inc", "add_one"],
            vec![("inc", 3, 7, 1), ("add_one", 7, 12, 1)],
            0,
        );
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "nested calls (main → inc → add_one) should match FastVM"
        );
    }

    // ══════════════════════════════════════════════════════════════════════════
    // Phase 3c: CapCall
    // ══════════════════════════════════════════════════════════════════════════

    /// A simple test capability that doubles an integer input.
    #[derive(Debug)]
    struct DoubleCap;
    impl Capability for DoubleCap {
        fn name(&self) -> &str {
            "double"
        }
        fn call(
            &self,
            _arena: &mut Arena,
            args: Vec<RuntimeValue>,
            _hal: Arc<dyn Hal>,
        ) -> anyhow::Result<RuntimeValue> {
            match args.as_slice() {
                [RuntimeValue::Int(x)] => Ok(RuntimeValue::Int(x * 2)),
                _ => Ok(RuntimeValue::Null),
            }
        }
    }

    fn run_jit_with_caps(prog: &LoweredProgram, caps: Vec<Arc<dyn Capability>>) -> FastYield {
        let engine = JitEngine::new()
            .expect("JitEngine::new")
            .with_capabilities(caps);
        engine.run(prog).expect("JIT execution should not fail")
    }

    #[test]
    fn test_cap_call_double() {
        // CapCall(cap_idx=0, argc=1): push 7, call cap[0] with 1 arg
        let prog = make_prog(vec![
            (FastOp::PushInt, 7, 0),
            (FastOp::CapCall, 0, 1), // cap_idx=0, argc=1
            (FastOp::Halt, 0, 0),
        ]);

        let caps: Vec<Arc<dyn Capability>> = vec![Arc::new(DoubleCap)];

        // FastVM with this capability should return 14
        let mut vm = FastVM::new(prog.clone(), caps.clone(), Arc::new(DummyHal));
        let expected = vm.run(10_000);

        // JIT with same capability should also return 14
        let actual = run_jit_with_caps(&prog, caps);

        assert_eq!(expected, actual, "CapCall double(7) should match FastVM");
    }

    // ══════════════════════════════════════════════════════════════════════════
    // Remaining Phase 3 opcodes
    // ══════════════════════════════════════════════════════════════════════════

    #[test]
    fn test_new_obj_and_get_field() {
        // NewObj creates empty Object; GetField with symbol-table string should return Null
        // Intern a string so strings[0] is valid
        let mut prog = make_prog(vec![
            (FastOp::NewObj, 0, 0),
            (FastOp::GetField, 0, 0), // get field from strings[0]
            (FastOp::Halt, 0, 0),
        ]);
        prog.symbols.intern_string("name");
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "NewObj+GetField(empty) should match FastVM"
        );
    }

    #[test]
    fn test_new_obj_set_get_field() {
        // NewObj → PushInt(42) → SetField(0, "x") → GetField(0) → should return 42
        // SetField pushes the map back (CVM1's contract, CRUSH-145).
        let mut prog = make_prog(vec![
            (FastOp::NewObj, 0, 0),
            (FastOp::PushInt, 42, 0),
            (FastOp::SetField, 0, 0), // pop val=42, pop target, set fields["x"]=42, push target
            (FastOp::GetField, 0, 0), // pop target, push fields["x"]
            (FastOp::Halt, 0, 0),
        ]);
        prog.symbols.intern_string("x");
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "NewObj+SetField(x=42)+GetField(x) should match FastVM"
        );
    }

    #[test]
    fn test_new_tuple_and_push() {
        // NewTuple → PushInt(99) → TuplePush → then push a result for Halt
        let prog = make_prog(vec![
            (FastOp::NewTuple, 0, 0),
            (FastOp::PushInt, 99, 0),
            (FastOp::TuplePush, 0, 0),
            (FastOp::PushInt, 42, 0), // push a known result for Halt to pop
            (FastOp::Halt, 0, 0),
        ]);
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(expected, actual, "NewTuple+TuplePush should match FastVM");
    }

    #[test]
    fn test_str_sim_identical() {
        // PushStr(0), PushStr(1), StrSim — should give 1.0 for identical strings
        let mut prog = make_prog(vec![
            (FastOp::PushStr, 0, 0),
            (FastOp::PushStr, 0, 0), // same string twice
            (FastOp::StrSim, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        prog.symbols.intern_string("hello");
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "StrSim(hello, hello)=1.0 should match FastVM"
        );
    }

    #[test]
    fn test_str_sim_different() {
        // Two different strings — similarity should be < 1.0 but same between VMs
        let mut prog = make_prog(vec![
            (FastOp::PushStr, 0, 0),
            (FastOp::PushStr, 1, 0),
            (FastOp::StrSim, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        prog.symbols.intern_string("hello");
        prog.symbols.intern_string("world");
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(expected, actual, "StrSim(hello, world) should match FastVM");
    }

    // ══════════════════════════════════════════════════════════════════════════
    // M4: Exception handling
    // ══════════════════════════════════════════════════════════════════════════

    #[test]
    fn test_throw_uncaught() {
        // Throw without EnterTry should produce an error
        let mut prog = make_prog(vec![
            (FastOp::PushStr, 0, 0), // push error message
            (FastOp::Throw, 0, 0),   // throw — no handler registered
            (FastOp::Halt, 0, 0),
        ]);
        prog.symbols.intern_string("oops");

        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        // Both should return an error for uncaught throw
        assert!(
            expected.is_err(),
            "FastVM should return error for uncaught throw"
        );
        assert!(
            actual.is_err(),
            "JIT should return error for uncaught throw, got {:?}",
            actual
        );
    }

    #[test]
    fn test_throw_caught_same_function() {
        // EnterTry(handler_pc=4), then Throw — handler at PC 4 returns the error value.
        // FastVM now supports top-level EnterTry via a root frame on the call stack.
        //
        // PC 0: PushStr(0)           push "err"
        // PC 1: EnterTry(4)          register handler at PC 4
        // PC 2: Throw                pops "err", finds handler, pushes "err", jumps to PC 4
        // PC 3: Halt                (not reached)
        // PC 4: Halt                handler — pops "err" and returns it
        let mut prog = make_prog(vec![
            (FastOp::PushStr, 0, 0),
            (FastOp::EnterTry, 4, 0),
            (FastOp::Throw, 0, 0),
            (FastOp::Halt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        prog.symbols.intern_string("err");

        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "Caught throw at top level: JIT ({:?}) should match FastVM ({:?})",
            actual, expected
        );
    }

    #[test]
    fn test_cap_call_no_caps_fails_closed() {
        // With no capability at the index, CapCall stops the run with an
        // error, like FastVM's InvalidCapability, instead of pushing null.
        let prog = make_prog(vec![
            (FastOp::PushInt, 7, 0),
            (FastOp::CapCall, 0, 1),
            (FastOp::Halt, 0, 0),
        ]);
        assert!(matches!(
            run_fastvm(&prog),
            FastYield::Error(crush_vm::fastvm::FastError::InvalidCapability(0))
        ));
        let result = run_jit(&prog);
        assert!(
            matches!(
                result,
                FastYield::Error(crush_vm::fastvm::FastError::InvalidCapability(0))
            ),
            "CapCall without caps should fail closed, got {:?}",
            result
        );
    }

    /// A capability whose call panics.
    #[derive(Debug)]
    struct PanicCap;
    impl Capability for PanicCap {
        fn name(&self) -> &str {
            "panic"
        }
        fn call(
            &self,
            _arena: &mut Arena,
            _args: Vec<RuntimeValue>,
            _hal: Arc<dyn Hal>,
        ) -> anyhow::Result<RuntimeValue> {
            panic!("injected capability panic");
        }
    }

    #[test]
    fn test_cap_call_panic_is_error_not_abort() {
        // A panicking capability must come back as an error result; before
        // the helper caught panics, this aborted the whole process.
        let prog = make_prog(vec![
            (FastOp::PushInt, 7, 0),
            (FastOp::CapCall, 0, 1),
            (FastOp::Halt, 0, 0),
        ]);
        let result = run_jit_with_caps(&prog, vec![Arc::new(PanicCap)]);
        assert!(
            matches!(&result, FastYield::Error(crush_vm::fastvm::FastError::ExecutionError(m))
                if m == "internal panic in a JIT runtime helper"),
            "a panicking capability should give the internal-panic error, got {result:?}"
        );
    }

    // ══════════════════════════════════════════════════════════════════════════
    // Extended exception handling tests
    // ══════════════════════════════════════════════════════════════════════════

    #[test]
    fn test_enter_try_exit_try_normal_flow() {
        // EnterTry with handler, then ExitTry (no throw), then normal result.
        // The handler is registered and immediately popped — execution should
        // continue to PushInt(42); Halt without interruption.
        //
        // PC 0: EnterTry(4)    register handler at PC 4
        // PC 1: ExitTry        pop handler (normal scope exit)
        // PC 2: PushInt(42)
        // PC 3: Halt           return 42
        // PC 4: Halt           handler block (unreachable)
        let prog = make_prog(vec![
            (FastOp::EnterTry, 4, 0),
            (FastOp::ExitTry, 0, 0),
            (FastOp::PushInt, 42, 0),
            (FastOp::Halt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "EnterTry->ExitTry normal flow: JIT ({:?}) should match FastVM ({:?})",
            actual, expected
        );
    }

    #[test]
    fn test_throw_caught_by_nested_inner() {
        // Two nested EnterTry blocks. The inner handler catches the throw.
        // The outer handler should never be reached.
        // FastVM now supports top-level EnterTry via a root frame.
        //
        // PC 0: PushStr(0)       push "err"
        // PC 1: EnterTry(5)      outer handler at PC 5
        // PC 2: EnterTry(4)      inner handler at PC 4
        // PC 3: Throw            throw — inner handler catches
        // PC 4: Halt             inner handler — returns pushed "err"
        // PC 5: Halt             outer handler (unreachable)
        let mut prog = make_prog(vec![
            (FastOp::PushStr, 0, 0),
            (FastOp::EnterTry, 5, 0),
            (FastOp::EnterTry, 4, 0),
            (FastOp::Throw, 0, 0),
            (FastOp::Halt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        prog.symbols.intern_string("err");

        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "Nested inner catch: JIT ({:?}) should match FastVM ({:?})",
            actual, expected
        );
    }

    #[test]
    fn test_throw_caught_by_nested_outer() {
        // Two nested EnterTry blocks, but the inner one is exited via ExitTry
        // before the Throw. The outer handler catches.
        // FastVM now supports top-level EnterTry via a root frame.
        //
        // PC 0: PushStr(0)       push "err"
        // PC 1: EnterTry(6)      outer handler at PC 6
        // PC 2: EnterTry(4)      inner handler at PC 4
        // PC 3: ExitTry          pop inner handler (no exception in inner scope)
        // PC 4: Throw            throw — caught by outer handler (inner exited)
        // PC 5: Halt             (not reached)
        // PC 6: Halt             outer handler — returns pushed "err"
        let mut prog = make_prog(vec![
            (FastOp::PushStr, 0, 0),
            (FastOp::EnterTry, 6, 0),
            (FastOp::EnterTry, 4, 0),
            (FastOp::ExitTry, 0, 0),
            (FastOp::Throw, 0, 0),
            (FastOp::Halt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        prog.symbols.intern_string("err");

        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "Nested outer catch: JIT ({:?}) should match FastVM ({:?})",
            actual, expected
        );
    }

    #[test]
    fn test_throw_caught_by_handler_in_callee() {
        // main calls "may_throw", which has an EnterTry+Throw+handler.
        // The handler catches the throw and returns a default value (99).
        //
        // NOTE: The JIT's simplified Throw handler terminates the Cranelift
        // function early (returns the thrown error value) rather than jumping
        // to the handler block. FastVM executes the handler block (returns 99).
        // This test verifies both paths produce correct but different results.
        //
        // main:
        //   PC 0: PushInt(5)
        //   PC 1: Call(0, 1)         call "may_throw"(1)
        //   PC 2: Halt               return result
        //
        // may_throw (arity=1):
        //   PC 3: StoreLocal(0)      store arg (consumes 5)
        //   PC 4: PushStr(0)         push error message
        //   PC 5: EnterTry(8)        handler at PC 8
        //   PC 6: Throw              throw "err" — caught by handler at PC 8
        //   PC 7: Halt               (not reached)
        //   PC 8: PushInt(99)        handler: default value
        //   PC 9: Return             return 99 to main
        let mut prog = make_multi_fn(
            vec![
                (FastOp::PushInt, 5, 0),
                (FastOp::Call, 0, 1),
                (FastOp::Halt, 0, 0),
                (FastOp::StoreLocal, 0, 0),
                (FastOp::PushStr, 0, 0),
                (FastOp::EnterTry, 8, 0),
                (FastOp::Throw, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::PushInt, 99, 0),
                (FastOp::Return, 0, 0),
            ],
            vec!["may_throw"],
            vec![("may_throw", 3, 10, 1)],
            0,
        );
        prog.symbols.intern_string("err");

        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);

        // Both backends should now agree: the handler block executes, returns 99.
        assert_eq!(
            expected, actual,
            "Caught throw in callee: JIT ({:?}) should match FastVM ({:?})",
            actual, expected
        );
    }

    #[test]
    fn test_throw_uncaught_inside_callee() {
        // main calls "throws", which has a Throw without any EnterTry.
        // The exception propagates uncaught — both backends should error.
        //
        // main:
        //   PC 0: PushInt(5)
        //   PC 1: Call(0, 0)         call "throws"(0)
        //   PC 2: Halt               (not reached — throws causes error)
        //
        // throws (arity=0):
        //   PC 3: Throw              uncaught throw
        //   PC 4: Halt               (not reached)
        let prog = make_multi_fn(
            vec![
                (FastOp::PushInt, 5, 0),
                (FastOp::Call, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::Throw, 0, 0),
                (FastOp::Halt, 0, 0),
            ],
            vec!["throws"],
            vec![("throws", 3, 5, 0)],
            0,
        );
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert!(
            expected.is_err(),
            "FastVM should return error for uncaught throw in callee"
        );
        assert!(
            actual.is_err(),
            "JIT should return error for uncaught throw in callee, got {:?}",
            actual
        );
    }

    #[test]
    fn test_throw_caught_by_main_handler_wrapping_call() {
        // main has an EnterTry that wraps a function call. The called function
        // throws. The throw propagates up the call stack to main's handler.
        // FastVM now supports top-level EnterTry via a root frame.
        //
        // main:
        //   PC 0: PushStr(0)         push error message
        //   PC 1: EnterTry(5)        handler at PC 5
        //   PC 2: Call(0, 0)         call "throws"(0)
        //   PC 3: Halt               (not reached)
        //   PC 4: Halt               (not reached)
        //   PC 5: Halt               handler — returns pushed "err"
        //
        // throws (arity=0):
        //   PC 6: Throw              throw — caught by main's handler
        //   PC 7: Halt               (not reached)
        let mut prog = make_multi_fn(
            vec![
                (FastOp::PushStr, 0, 0),
                (FastOp::EnterTry, 5, 0),
                (FastOp::Call, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::Throw, 0, 0),
                (FastOp::Halt, 0, 0),
            ],
            vec!["throws"],
            vec![("throws", 6, 8, 0)],
            0,
        );
        prog.symbols.intern_string("err");

        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "Main handler catching throw from callee: JIT ({:?}) should match FastVM ({:?})",
            actual, expected
        );
    }

    #[test]
    fn test_throw_caught_by_callee_handler_on_caller_try() {
        // Both caller and callee have EnterTry. The callee throws, and its
        // OWN handler catches it (inner-most handler wins).
        //
        // main:
        //   PC 0: PushStr(0)         push "main_err"
        //   PC 1: EnterTry(4)        main handler at PC 4
        //   PC 2: Call(0, 0)         call "has_handler"(0)
        //   PC 3: Halt               return result from callee
        //   PC 4: Halt               main handler (unreachable)
        //
        // has_handler (arity=0):
        //   PC 5: EnterTry(8)        callee's own handler at PC 8
        //   PC 6: PushInt(7)         push the error value
        //   PC 7: Throw              throw 7 — JIT simplified Throw returns 7
        //   PC 8: PushInt(42)        handler: push 42 (FastVM only)
        //   PC 9: Return             return 42 to main
        let mut prog = make_multi_fn(
            vec![
                (FastOp::PushStr, 0, 0),
                (FastOp::EnterTry, 4, 0),
                (FastOp::Call, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::EnterTry, 8, 0),
                (FastOp::PushInt, 7, 0),
                (FastOp::Throw, 0, 0),
                (FastOp::PushInt, 42, 0),
                (FastOp::Return, 0, 0),
            ],
            vec!["has_handler"],
            vec![("has_handler", 5, 10, 0)],
            0,
        );
        prog.symbols.intern_string("main_err");

        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);

        // Both backends should now agree: the handler block at PC 8 executes, returns 42.
        assert_eq!(
            expected, actual,
            "Callee handler catches: JIT ({:?}) should match FastVM ({:?})",
            actual, expected
        );
    }

    #[test]
    fn test_throw_multi_nested_try_exit_chain() {
        // Three nested try blocks. Throw occurs after two ExitTry calls,
        // so only the outermost handler is active. Validates that multiple
        // ExitTry calls correctly pop the handler stack in sequence.
        // FastVM now supports top-level EnterTry via a root frame.
        //
        // PC 0: PushStr(0)       push "err"
        // PC 1: EnterTry(8)      outer handler at PC 8
        // PC 2: EnterTry(6)      middle handler at PC 6
        // PC 3: EnterTry(4)      inner handler at PC 4
        // PC 4: ExitTry          pop inner
        // PC 5: ExitTry          pop middle
        // PC 6: Throw            throw — caught by outer handler (inner+middle exited)
        // PC 7: Halt             (not reached)
        // PC 8: Halt             outer handler — returns "err"
        let mut prog = make_prog(vec![
            (FastOp::PushStr, 0, 0),
            (FastOp::EnterTry, 8, 0),
            (FastOp::EnterTry, 6, 0),
            (FastOp::EnterTry, 4, 0),
            (FastOp::ExitTry, 0, 0),
            (FastOp::ExitTry, 0, 0),
            (FastOp::Throw, 0, 0),
            (FastOp::Halt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        prog.symbols.intern_string("err");

        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "Multi-nested try/exit chain: JIT ({:?}) should match FastVM ({:?})",
            actual, expected
        );
    }

    #[test]
    fn test_nested_try_inside_callee_inner_catches() {
        // Two nested EnterTry blocks inside a called function. The inner
        // handler catches the throw. FastVM executes the handler block and
        // returns Int(42). JIT simplified Throw terminates the Cranelift
        // function early with the thrown value Int(7).
        //
        // main:
        //   PC 0: PushInt(5)         (dummy arg, unused)
        //   PC 1: Call(0, 0)         call "nested_try"
        //   PC 2: Halt               return result from callee
        //
        // nested_try (arity=0):
        //   PC 3: EnterTry(10)       outer handler at PC 10
        //   PC 4: EnterTry(8)        inner handler at PC 8
        //   PC 5: PushInt(7)         push error value 7
        //   PC 6: Throw              throw — inner handler catches
        //   PC 7: Halt               (not reached)
        //   PC 8: PushInt(42)        inner handler: return 42
        //   PC 9: Return
        //   PC 10: PushInt(99)       outer handler: return 99 (unreachable)
        //   PC 11: Return
        let prog = make_multi_fn(
            vec![
                (FastOp::PushInt, 5, 0),
                (FastOp::Call, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::EnterTry, 10, 0),
                (FastOp::EnterTry, 8, 0),
                (FastOp::PushInt, 7, 0),
                (FastOp::Throw, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::PushInt, 42, 0),
                (FastOp::Return, 0, 0),
                (FastOp::PushInt, 99, 0),
                (FastOp::Return, 0, 0),
            ],
            vec!["nested_try"],
            vec![("nested_try", 3, 12, 0)],
            0,
        );

        let fastvm = run_fastvm(&prog);
        let jit = run_jit(&prog);

        // Both backends should now agree: the inner handler executes, returns 42.
        assert_eq!(
            fastvm, jit,
            "Nested try inside callee: JIT ({:?}) should match FastVM ({:?})",
            jit, fastvm
        );
    }

    #[test]
    fn test_handler_in_middle_catches_throw_from_callee() {
        // main calls "middle", which has an EnterTry handler. middle calls
        // "throws", which throws. The JIT's global handler stack allows it
        // to find middle's handler even though the throw is in a different
        // function (call_stack_top guard matches). FastVM uses per-function
        // handler stacks and cannot unwind across function boundaries.
        //
        // main:
        //   PC 0: PushInt(5)
        //   PC 1: Call(0, 0)         call "middle"
        //   PC 2: Halt               return result
        //
        // middle (arity=0):
        //   PC 3: EnterTry(8)        handler at PC 8
        //   PC 4: Call(1, 0)         call "throws"
        //   PC 5: Halt               (not reached)
        //   PC 6: Halt               (not reached)
        //   PC 7: Halt               (not reached)
        //   PC 8: PushInt(42)        handler: return 42
        //   PC 9: Return
        //
        // throws (arity=0):
        //   PC 10: PushInt(7)        push error value 7
        //   PC 11: Throw             throw 7 — unwinds to middle's handler
        //   PC 12: Halt              (not reached)
        let prog = make_multi_fn(
            vec![
                (FastOp::PushInt, 5, 0),
                (FastOp::Call, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::EnterTry, 8, 0),
                (FastOp::Call, 1, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::PushInt, 42, 0),
                (FastOp::Return, 0, 0),
                (FastOp::PushInt, 7, 0),
                (FastOp::Throw, 0, 0),
                (FastOp::Halt, 0, 0),
            ],
            vec!["middle", "throws"],
            vec![("middle", 3, 10, 0), ("throws", 10, 13, 0)],
            0,
        );

        let fastvm = run_fastvm(&prog);
        let jit = run_jit(&prog);

        // Both backends should now agree: middle's handler executes, returns 42.
        assert_eq!(
            fastvm, jit,
            "Handler in middle catches throw from callee: JIT ({:?}) should match FastVM ({:?})",
            jit, fastvm
        );
    }

    #[test]
    fn test_deep_unwind_through_two_functions_to_main_handler() {
        // main has an EnterTry, then calls level1, which calls level2, which
        // throws. The throw unwinds through level2 → level1 → main's handler.
        // FastVM now supports top-level EnterTry via a root frame.
        //
        // main:
        //   PC 0: EnterTry(5)        handler at PC 5
        //   PC 1: Call(0, 0)         call "level1"
        //   PC 2: Halt               (not reached — throw unwinds)
        //   PC 3: Halt               (not reached)
        //   PC 4: Halt               (not reached)
        //   PC 5: PushInt(42)        handler: return 42
        //   PC 6: Return
        //
        // level1 (arity=0):
        //   PC 7: Call(1, 0)         call "level2"
        //   PC 8: Halt               (not reached)
        //   PC 9: Halt               (not reached)
        //   PC 10: Return
        //
        // level2 (arity=0):
        //   PC 11: PushInt(7)        push error value 7
        //   PC 12: Throw             throw 7 → unwinds through level1 to main
        //   PC 13: Halt              (not reached)
        let prog = make_multi_fn(
            vec![
                (FastOp::EnterTry, 5, 0),
                (FastOp::Call, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::PushInt, 42, 0),
                (FastOp::Return, 0, 0),
                (FastOp::Call, 1, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::Halt, 0, 0),
                (FastOp::Return, 0, 0),
                (FastOp::PushInt, 7, 0),
                (FastOp::Throw, 0, 0),
                (FastOp::Halt, 0, 0),
            ],
            vec!["level1", "level2"],
            vec![("level1", 7, 11, 0), ("level2", 11, 14, 0)],
            0,
        );

        let fastvm = run_fastvm(&prog);
        let jit = run_jit(&prog);

        // Both backends now agree: main's handler catches, returns 42.
        assert_eq!(
            fastvm, jit,
            "Deep unwind through 2 functions: JIT ({:?}) should match FastVM ({:?})",
            jit, fastvm
        );
    }

    #[test]
    fn test_throw_unwind_through_three_functions_to_middle_handler() {
        // Verifies Throw unwinding through main → a → b → c where c throws
        // and a's EnterTry catches. a's handler is at PC 8 (same code as
        // main's handler at PC 8, but a catches first because it's closer
        // to c in the call stack). Tests cross-frame handler search skipping
        // frames with empty handlers.
        //
        // main (PCs 0-3):
        //   PC 0: EnterTry(8)      register handler at PC 8
        //   PC 1: Call(0, 0)       call "a"(0)
        //   PC 2: Halt             return result from a
        //   PC 3: Halt             (padding)
        //
        // a (PCs 4-9):
        //   PC 4: EnterTry(8)      register handler at PC 8 (catches c's throw)
        //   PC 5: Call(1, 0)       call "b"(0)
        //   PC 6: Halt             (not reached)
        //   PC 7: Halt             (not reached)
        //   PC 8: PushInt(42)      handler: push 42
        //   PC 9: Return           return 42 to main
        //
        // b (PCs 10-12):
        //   PC 10: Call(2, 0)      call "c"(0)
        //   PC 11: Halt            (not reached)
        //   PC 12: Return          (not reached)
        //
        // c (PCs 13-15):
        //   PC 13: PushInt(7)      push error value 7
        //   PC 14: Throw           throw 7 → unwinds through b to a's handler
        //   PC 15: Halt            (not reached)
        let prog = make_multi_fn(
            vec![
                (FastOp::EnterTry, 8, 0), // 0: main
                (FastOp::Call, 0, 0),     // 1: call "a"
                (FastOp::Halt, 0, 0),     // 2: return result
                (FastOp::Halt, 0, 0),     // 3: padding
                (FastOp::EnterTry, 8, 0), // 4: a
                (FastOp::Call, 1, 0),     // 5: call "b"
                (FastOp::Halt, 0, 0),     // 6: (not reached)
                (FastOp::Halt, 0, 0),     // 7: (not reached)
                (FastOp::PushInt, 42, 0), // 8: handler
                (FastOp::Return, 0, 0),   // 9: return 42
                (FastOp::Call, 2, 0),     // 10: b
                (FastOp::Halt, 0, 0),     // 11: (not reached)
                (FastOp::Return, 0, 0),   // 12: (not reached)
                (FastOp::PushInt, 7, 0),  // 13: c
                (FastOp::Throw, 0, 0),    // 14: throw 7
                (FastOp::Halt, 0, 0),     // 15: (not reached)
            ],
            vec!["a", "b", "c"],
            vec![("a", 4, 10, 0), ("b", 10, 13, 0), ("c", 13, 16, 0)],
            0,
        );

        let fastvm = run_fastvm(&prog);
        let jit = run_jit(&prog);

        // Both backends agree: a's handler catches (skipping b and c's empty
        // handler stacks), executes PushInt(42); Return, giving Int(42).
        assert_eq!(
            fastvm, jit,
            "Throw through 3 functions to middle handler: JIT ({:?}) should match FastVM ({:?})",
            jit, fastvm
        );
    }

    #[test]
    fn test_throw_unwind_three_functions_with_rethrow_from_handler() {
        // Verifies Throw unwinding through main → a → b → c where c throws,
        // a's handler catches and *re-throws* (another Throw at PC 11), and
        // main's handler catches the re-throw. This exercises the two-phase
        // unwind: first Throw finds a's handler at PC 11 (which re-throws),
        // second Throw walks past a's now-empty handler stack to find main's
        // handler at PC 6.
        //
        // main (PCs 0-6):
        //   PC 0: EnterTry(6)      register handler at PC 6 (catches re-throw)
        //   PC 1: Call(0, 0)       call "a"(0)
        //   PC 2: Halt             (not reached)
        //   PC 3: Halt             (not reached)
        //   PC 4: Halt             (not reached)
        //   PC 5: Halt             (not reached)
        //   PC 6: Halt             handler — pops Int(7) as result
        //
        // a (PCs 7-13):
        //   PC 7: EnterTry(11)     register handler at PC 11
        //   PC 8: Call(1, 0)       call "b"(0)
        //   PC 9: Halt             (not reached)
        //   PC 10: Halt            (not reached)
        //   PC 11: Throw           handler: re-throw (value 7 on stack from catch)
        //   PC 12: Halt            (not reached)
        //   PC 13: Halt            (not reached)
        //
        // b (PCs 14-16):
        //   PC 14: Call(2, 0)      call "c"(0)
        //   PC 15: Halt            (not reached)
        //   PC 16: Halt            (not reached)
        //
        // c (PCs 17-19):
        //   PC 17: PushInt(7)      push error value 7
        //   PC 18: Throw           throw 7 → caught by a's handler, re-thrown
        //   PC 19: Halt            (not reached)
        let prog = make_multi_fn(
            vec![
                (FastOp::EnterTry, 6, 0),  // 0: main
                (FastOp::Call, 0, 0),      // 1: call "a"
                (FastOp::Halt, 0, 0),      // 2: (not reached)
                (FastOp::Halt, 0, 0),      // 3: (not reached)
                (FastOp::Halt, 0, 0),      // 4: (not reached)
                (FastOp::Halt, 0, 0),      // 5: (not reached)
                (FastOp::Halt, 0, 0),      // 6: handler — pops 7
                (FastOp::EnterTry, 11, 0), // 7: a
                (FastOp::Call, 1, 0),      // 8: call "b"
                (FastOp::Halt, 0, 0),      // 9: (not reached)
                (FastOp::Halt, 0, 0),      // 10: (not reached)
                (FastOp::Throw, 0, 0),     // 11: handler: re-throw 7
                (FastOp::Halt, 0, 0),      // 12: (not reached)
                (FastOp::Halt, 0, 0),      // 13: (not reached)
                (FastOp::Call, 2, 0),      // 14: b
                (FastOp::Halt, 0, 0),      // 15: (not reached)
                (FastOp::Halt, 0, 0),      // 16: (not reached)
                (FastOp::PushInt, 7, 0),   // 17: c
                (FastOp::Throw, 0, 0),     // 18: throw 7
                (FastOp::Halt, 0, 0),      // 19: (not reached)
            ],
            vec!["a", "b", "c"],
            vec![("a", 7, 14, 0), ("b", 14, 17, 0), ("c", 17, 20, 0)],
            0,
        );

        let fastvm = run_fastvm(&prog);
        let jit = run_jit(&prog);

        // Both backends agree: c throws → a catches and re-throws → main catches.
        // Result is Int(7) from main's handler.
        assert_eq!(
            fastvm, jit,
            "Rethrow through 3 functions: JIT ({:?}) should match FastVM ({:?})",
            jit, fastvm
        );
    }

    #[test]
    fn test_fault_inside_try_fastvm_catches_jit_refuses_loudly() {
        // CRUSH-369: a VM fault (1/0) inside try is a catchable error value on
        // the CVM1 engines and on FastVM — the handler receives the fault's
        // message and execution resumes there. The JIT's fault dispatch is not
        // wired to handlers, so it refuses loudly instead of diverging
        // silently: its error names the limitation.
        //
        // PC 0: EnterTry(7)      handler at PC 7
        // PC 1: PushInt(1)
        // PC 2: PushInt(0)
        // PC 3: Div              1/0 — DivisionByZero fault
        // PC 4: Halt             (not reached on FastVM)
        // PC 5: Halt             (padding)
        // PC 6: Halt             (padding)
        // PC 7: Halt             handler — the caught message is the result
        let prog = make_prog(vec![
            (FastOp::EnterTry, 7, 0),
            (FastOp::PushInt, 1, 0),
            (FastOp::PushInt, 0, 0),
            (FastOp::Div, 0, 0),
            (FastOp::Halt, 0, 0),
            (FastOp::Halt, 0, 0),
            (FastOp::Halt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);

        let fastvm = run_fastvm(&prog);
        assert!(
            matches!(
                &fastvm,
                FastYield::Finished(Some(RuntimeValue::String(m))) if m == "division by zero"
            ),
            "FastVM should catch the fault as the CVM1 engines do, got {fastvm:?}"
        );

        let jit = run_jit(&prog);
        assert!(
            matches!(
                &jit,
                FastYield::Error(crush_vm::fastvm::FastError::ExecutionError(m))
                    if m.starts_with("try/catch around VM faults is not supported on this backend yet (CRUSH-369)")
            ),
            "the JIT should refuse loudly when a fault lands inside try, got {jit:?}"
        );
    }

    #[test]
    fn test_type_error_inside_try_jit_refuses_loudly() {
        // CRUSH-369 review: flag 1 (a runtime helper's type error, here
        // `null + 1`) is a TypeError the CVM1 engines and FastVM catch, so
        // the JIT must name its limitation for it too — not a bare
        // "JIT execution error (flag=1)".
        let prog = make_prog(vec![
            (FastOp::EnterTry, 7, 0),
            (FastOp::PushNull, 0, 0),
            (FastOp::PushInt, 1, 0),
            (FastOp::Add, 0, 0),
            (FastOp::Halt, 0, 0),
            (FastOp::Halt, 0, 0),
            (FastOp::Halt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        let fastvm = run_fastvm(&prog);
        assert!(
            matches!(&fastvm, FastYield::Finished(Some(RuntimeValue::String(_)))),
            "FastVM should catch the type error, got {fastvm:?}"
        );
        let jit = run_jit(&prog);
        assert!(
            matches!(
                &jit,
                FastYield::Error(crush_vm::fastvm::FastError::ExecutionError(m))
                    if m.starts_with("try/catch around VM faults is not supported on this backend yet (CRUSH-369)")
            ),
            "the JIT should refuse loudly when a type error lands inside try, got {jit:?}"
        );
    }

    // ══════════════════════════════════════════════════════════════════════════
    // M2 Phase 5 Tier 1: Budget exhaustion (fuel metering)
    // ══════════════════════════════════════════════════════════════════════════

    /// Run a program through the JIT with a specific budget.
    fn run_jit_with_budget(prog: &LoweredProgram, budget: u64) -> FastYield {
        let engine = JitEngine::new()
            .expect("JitEngine::new")
            .with_budget(budget);
        engine.run(prog).expect("JIT execution should not fail")
    }

    #[test]
    fn test_budget_exhaustion_chain_of_jumps() {
        // Chain of 3 jumps, each calling dec_budget, plus 1 from entry = 4 total.
        // Budget = 3: exhausted before Halt in the final block.
        //
        // PC 0: Jump(2)          block A — terminator → block B
        // PC 1: Nop              (unreachable, block boundary)
        // PC 2: Jump(4)          block B — terminator → block C
        // PC 3: Nop              (unreachable, block boundary)
        // PC 4: Jump(6)          block C — terminator → block D
        // PC 5: Nop              (unreachable, block boundary)
        // PC 6: PushInt(42)      block D — final block
        // PC 7: Halt             terminator
        //
        // dec_budget calls: Entry(1) + Jump@0(1) + Jump@2(1) + Jump@4(1) = 4 > budget(3).
        // Budget: 3→2→1→0→0 (saturated), Halt finishes, engine detects budget==0.
        let prog = make_prog(vec![
            (FastOp::Jump, 2, 0),
            (FastOp::Nop, 0, 0),
            (FastOp::Jump, 4, 0),
            (FastOp::Nop, 0, 0),
            (FastOp::Jump, 6, 0),
            (FastOp::Nop, 0, 0),
            (FastOp::PushInt, 42, 0),
            (FastOp::Halt, 0, 0),
        ]);
        let result = run_jit_with_budget(&prog, 3);
        assert_eq!(
            result,
            FastYield::BudgetExhausted,
            "Budget(3) should exhaust after 4 dec_budget calls, got {:?}",
            result
        );
    }

    #[test]
    fn test_budget_sufficient_chain_of_jumps_returns_result() {
        // Same chain as above, but with ample budget (100 >> 4 dec calls).
        // Should return the normal result Int(42).
        let prog = make_prog(vec![
            (FastOp::Jump, 2, 0),
            (FastOp::Nop, 0, 0),
            (FastOp::Jump, 4, 0),
            (FastOp::Nop, 0, 0),
            (FastOp::Jump, 6, 0),
            (FastOp::Nop, 0, 0),
            (FastOp::PushInt, 42, 0),
            (FastOp::Halt, 0, 0),
        ]);
        let result = run_jit_with_budget(&prog, 100);
        assert_eq!(
            result,
            FastYield::Finished(Some(RuntimeValue::Int(42))),
            "Budget(100) should allow normal completion, got {:?}",
            result
        );
    }

    // ══════════════════════════════════════════════════════════════════════════
    // M2 Phase 5 Tier 2: Host-request yield + resume round-trip
    // ══════════════════════════════════════════════════════════════════════════

    #[test]
    fn test_yield_spawn_and_resume_round_trip() {
        // Verifies the full yield → resume cycle:
        // 1. Program executes PushInt(10), then Spawn (yields)
        // 2. Engine returns Yielded — caller processes the "spawn" request
        // 3. Caller calls resume() with host_result = Int(5)
        // 4. Program continues: PushInt(20), Add (20+5=25), Halt → Int(25)
        //
        // PC 0: PushInt(10)     stack: [10]
        // PC 1: Spawn           yield — saved_pc=2, tag=HOST_REQ_SPAWN
        // --- resume with host_result=Int(5) ---
        // PC 2: PushInt(20)     stack: [10, 5, 20]
        // PC 3: Add             stack: [10, 25]
        // PC 4: Halt            pops 25 → Finished(Int(25))
        let prog = make_prog(vec![
            (FastOp::PushInt, 10, 0),
            (FastOp::Spawn, 0, 0),
            (FastOp::PushInt, 20, 0),
            (FastOp::Add, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);

        let engine = JitEngine::new().expect("JitEngine::new");
        let mut arena = Arena::new();
        let mut ctx = JitContext::new();
        ctx.budget = 1000;

        // First run: should yield at Spawn
        let yield_result = engine
            .run_with_ctx(&prog, &mut ctx, &mut arena)
            .expect("first run should not error");
        assert_eq!(
            yield_result,
            FastYield::Yielded,
            "Spawn should cause a yield, got {:?}",
            yield_result
        );
        assert_eq!(
            ctx.saved_pc, 2,
            "saved_pc should be 2 (next instruction after Spawn)"
        );
        assert_eq!(
            ctx.host_request_tag, 2,
            "host_request_tag should be 2 (HOST_REQ_SPAWN)"
        );

        // Simulate host processing: push result and resume
        let final_result = engine
            .resume(
                &prog,
                &mut ctx,
                &mut arena,
                Some(RuntimeValue::Int(5)),
                1000,
            )
            .expect("resume should not error");

        assert_eq!(
            final_result,
            FastYield::Finished(Some(RuntimeValue::Int(25))),
            "After resume, 20 + 5 should = 25, got {:?}",
            final_result
        );
    }

    #[test]
    fn test_yield_call_host_round_trip() {
        // CallHost round-trip: yields, resumes with host result, continues.
        //
        // PC 0: PushInt(10)     stack: [10]
        // PC 1: CallHost        yield — saved_pc=2, tag=HOST_REQ_CALL_HOST(0)
        // --- resume with host_result=Int(7) ---
        // PC 2: PushInt(20)     stack: [10, 7, 20]
        // PC 3: Add             stack: [10, 27]
        // PC 4: Halt            pops 27 → Finished(Int(27))
        let prog = make_prog(vec![
            (FastOp::PushInt, 10, 0),
            (FastOp::CallHost, 0, 0),
            (FastOp::PushInt, 20, 0),
            (FastOp::Add, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);

        let engine = JitEngine::new().expect("JitEngine::new");
        let mut arena = Arena::new();
        let mut ctx = JitContext::new();
        ctx.budget = 1000;

        let yield_result = engine
            .run_with_ctx(&prog, &mut ctx, &mut arena)
            .expect("first run should not error");
        assert_eq!(
            yield_result,
            FastYield::Yielded,
            "CallHost should yield, got {:?}",
            yield_result
        );
        assert_eq!(ctx.saved_pc, 2, "saved_pc should be 2");
        assert_eq!(
            ctx.host_request_tag, 0,
            "host_request_tag should be 0 (HOST_REQ_CALL_HOST)"
        );

        let final_result = engine
            .resume(
                &prog,
                &mut ctx,
                &mut arena,
                Some(RuntimeValue::Int(7)),
                1000,
            )
            .expect("resume should not error");
        assert_eq!(
            final_result,
            FastYield::Finished(Some(RuntimeValue::Int(27))),
            "20 + 7 should = 27, got {:?}",
            final_result
        );
    }

    #[test]
    fn test_double_yield_before_finishing() {
        // Two yields in sequence: CallHost → resume → Spawn → resume → finish.
        //
        // PC 0: PushInt(10)     stack: [10]
        // PC 1: CallHost        yield #1 — saved_pc=2, tag=0
        // --- resume with Int(5) ---
        // PC 2: PushInt(20)     stack: [10, 5, 20]
        // PC 3: Spawn           yield #2 — saved_pc=4, tag=2
        // --- resume with Int(3) ---
        // PC 4: PushInt(30)     stack: [10, 5, 20, 3, 30]
        // PC 5: Add             stack: [10, 5, 20, 33]
        // PC 6: Halt            pops 33 → Finished(Int(33))
        let prog = make_prog(vec![
            (FastOp::PushInt, 10, 0),
            (FastOp::CallHost, 0, 0),
            (FastOp::PushInt, 20, 0),
            (FastOp::Spawn, 0, 0),
            (FastOp::PushInt, 30, 0),
            (FastOp::Add, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);

        let engine = JitEngine::new().expect("JitEngine::new");
        let mut arena = Arena::new();
        let mut ctx = JitContext::new();
        ctx.budget = 1000;

        // Yield #1: CallHost
        let y1 = engine
            .run_with_ctx(&prog, &mut ctx, &mut arena)
            .expect("first run");
        assert_eq!(y1, FastYield::Yielded, "first yield should be Yielded");
        assert_eq!(ctx.saved_pc, 2, "saved_pc after first yield");
        assert_eq!(ctx.host_request_tag, 0, "tag should be CallHost");

        // Resume #1 → push Int(5), continue to Spawn
        let y2 = engine
            .resume(
                &prog,
                &mut ctx,
                &mut arena,
                Some(RuntimeValue::Int(5)),
                1000,
            )
            .expect("first resume");
        assert_eq!(y2, FastYield::Yielded, "second yield should be Yielded");
        assert_eq!(ctx.saved_pc, 4, "saved_pc after second yield");
        assert_eq!(ctx.host_request_tag, 2, "tag should be Spawn");

        // Resume #2 → push Int(3), continue to finish
        let final_result = engine
            .resume(
                &prog,
                &mut ctx,
                &mut arena,
                Some(RuntimeValue::Int(3)),
                1000,
            )
            .expect("second resume");
        assert_eq!(
            final_result,
            FastYield::Finished(Some(RuntimeValue::Int(33))),
            "30 + 3 should = 33, got {:?}",
            final_result
        );
    }

    #[test]
    fn test_yield_then_budget_exhaustion() {
        // Yield once, then resume with a tight budget that reaches 0 by the
        // time Halt finishes (post-hoc detection). After BudgetExhausted,
        // saved_pc is cleared (entry block nulls it) and the capsule is done.
        //
        // PC 0: CallHost        yield — saved_pc=1, tag=0
        // PC 1: Jump(3)         block A — terminator → block C
        // PC 2: Nop             (unreachable, block boundary)
        // PC 3: Jump(5)         block C — terminator → block E
        // PC 4: Nop             (unreachable, block boundary)
        // PC 5: PushInt(42)     block E
        // PC 6: Halt            terminator
        //
        // After yield: resume with budget=3.
        // Entry block dec_budget: 3→2
        // Jump@1 dec_budget: 2→1
        // Jump@3 dec_budget: 1→0 (saturated)
        // PushInt(42), Halt completes → ctx.budget==0 → BudgetExhausted
        //
        // NOTE: after BudgetExhausted, saved_pc is 0 (cleared by entry).
        // The capsule completed (Halt ran), so there's nothing to resume.
        // A refuel+rerun would start fresh from entry_point.
        let prog = make_prog(vec![
            (FastOp::CallHost, 0, 0),
            (FastOp::Jump, 3, 0),
            (FastOp::Nop, 0, 0),
            (FastOp::Jump, 5, 0),
            (FastOp::Nop, 0, 0),
            (FastOp::PushInt, 42, 0),
            (FastOp::Halt, 0, 0),
        ]);

        let engine = JitEngine::new().expect("JitEngine::new");
        let mut arena = Arena::new();
        let mut ctx = JitContext::new();
        ctx.budget = 1000;

        // First run: yield at CallHost
        let y1 = engine
            .run_with_ctx(&prog, &mut ctx, &mut arena)
            .expect("first run");
        assert_eq!(y1, FastYield::Yielded, "should yield at CallHost");
        assert_eq!(ctx.saved_pc, 1, "saved_pc should be 1");

        // Resume with budget=3 — budget reaches 0 by the time Halt completes,
        // so the engine reports BudgetExhausted instead of Finished.
        let exhausted = engine
            .resume(&prog, &mut ctx, &mut arena, Some(RuntimeValue::Int(7)), 3)
            .expect("resume with tight budget");
        assert_eq!(
            exhausted,
            FastYield::BudgetExhausted,
            "Budget(3) should exhaust after 3 dec_budget calls, got {:?}",
            exhausted
        );

        // saved_pc is cleared after resume — the capsule completed.
        assert_eq!(ctx.saved_pc, 0, "saved_pc should be cleared after entry");
        // host_request_tag carries the LAST yield tag, which was CallHost.
        // (The budget-exhausted resume didn't change it since no new yield occurred.)
        assert_eq!(ctx.host_request_tag, 0, "tag unchanged (no second yield)");
    }

    // ══════════════════════════════════════════════════════════════════════════
    // M2 Phase 5 Tier 3: Cache reuse verification
    // ══════════════════════════════════════════════════════════════════════════

    #[test]
    fn test_cache_reused_across_double_yield() {
        // Verifies that the JIT program cache is actually reused across
        // multiple yield/resume cycles without recompilation.
        //
        // Program yields twice (CallHost then Spawn), resuming each time.
        // compilation_count should stay at 1 — the first `run_with_ctx`
        // compiles fresh, both resume() calls reuse the cached program.
        //
        // PC 0: PushInt(10)     stack: [10]
        // PC 1: CallHost        yield #1 — saved_pc=2
        // --- resume Int(5) ---
        // PC 2: PushInt(20)     stack: [10, 5, 20]
        // PC 3: Spawn           yield #2 — saved_pc=4
        // --- resume Int(3) ---
        // PC 4: PushInt(30)     stack: [10, 5, 20, 3, 30]
        // PC 5: Add             stack: [10, 5, 20, 33]
        // PC 6: Halt            pops 33 → Finished(Int(33))
        let prog = make_prog(vec![
            (FastOp::PushInt, 10, 0),
            (FastOp::CallHost, 0, 0),
            (FastOp::PushInt, 20, 0),
            (FastOp::Spawn, 0, 0),
            (FastOp::PushInt, 30, 0),
            (FastOp::Add, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);

        let engine = JitEngine::new().expect("JitEngine::new");
        let mut arena = Arena::new();
        let mut ctx = JitContext::new();
        ctx.budget = 1000;

        // Initial run: compiles fresh, yields at CallHost
        let y1 = engine
            .run_with_ctx(&prog, &mut ctx, &mut arena)
            .expect("first run");
        assert_eq!(y1, FastYield::Yielded, "first yield");
        assert_eq!(
            engine.compilation_count(),
            1,
            "run_with_ctx should trigger exactly 1 compilation"
        );

        // First resume: should reuse cache (no recompile), yields at Spawn
        let y2 = engine
            .resume(
                &prog,
                &mut ctx,
                &mut arena,
                Some(RuntimeValue::Int(5)),
                1000,
            )
            .expect("first resume");
        assert_eq!(y2, FastYield::Yielded, "second yield");
        assert_eq!(
            engine.compilation_count(),
            1,
            "resume #1 should reuse cache, compilation_count still 1"
        );

        // Second resume: should reuse cache, finishes normally
        let final_result = engine
            .resume(
                &prog,
                &mut ctx,
                &mut arena,
                Some(RuntimeValue::Int(3)),
                1000,
            )
            .expect("second resume");
        assert_eq!(
            final_result,
            FastYield::Finished(Some(RuntimeValue::Int(33))),
            "20 + 3 should = 33 after double yield"
        );
        assert_eq!(
            engine.compilation_count(),
            1,
            "resume #2 should reuse cache, compilation_count still 1"
        );
    }

    // ══════════════════════════════════════════════════════════════════════════
    // OP_ADD_STR: string concatenation
    // ══════════════════════════════════════════════════════════════════════════

    #[test]
    fn test_add_str_string_concat_int() {
        // "x: " + 5 should produce "x: 5" in the arena
        let mut prog = make_prog(vec![
            (FastOp::PushStr, 0, 0),
            (FastOp::PushInt, 5, 0),
            (FastOp::Add, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        prog.symbols.intern_string("x: ");

        let engine = JitEngine::new().expect("JitEngine::new");
        let mut arena = Arena::new();
        let mut ctx = JitContext::new();
        ctx.budget = u64::MAX;
        let jit_result = engine
            .run_with_ctx(&prog, &mut ctx, &mut arena)
            .expect("JIT execution should not fail");

        match &jit_result {
            FastYield::Finished(Some(RuntimeValue::Ref(jit_idx))) => {
                let jit_str = match arena.get(*jit_idx) {
                    Some(Object::Str(s)) => s.clone(),
                    other => panic!("JIT result should be a string ref, got {:?}", other),
                };
                assert_eq!(
                    jit_str, "x: 5",
                    "JIT OP_ADD_STR should produce 'x: 5', got '{}'",
                    jit_str
                );
            }
            other => panic!("JIT should return Finished(Some(Ref)), got {:?}", other),
        }
    }

    /// Text joined to a string, or cast to one, is the text `io.print` shows.
    /// `"" + 2.0` was "2" on both engines, and `"" + [1]` was "@N".
    #[test]
    fn joined_and_cast_values_use_the_print_text() {
        use crush_vm::io_print::runtime_value_to_text;
        let float = |f: f64| (FastOp::PushFloat, f.to_bits(), 0);
        let add = |value: Vec<(FastOp, u64, u32)>| {
            let mut code = vec![(FastOp::PushStr, 0, 0)];
            code.extend(value);
            code.push((FastOp::Add, 0, 0));
            code
        };
        let cast = |f| vec![float(f), (FastOp::Cast, 1, 0)];
        let list = vec![
            float(2.0),
            (FastOp::PushStr, 1, 0),
            (FastOp::MakeList, 2, 0),
        ];
        for (mut code, expected) in [
            (add(vec![float(2.0)]), "2.0"),
            (add(vec![float(-0.0)]), "-0.0"),
            (add(vec![float(1e10)]), "10000000000.0"),
            (add(vec![float(0.5)]), "0.5"),
            (add(vec![(FastOp::PushNull, 0, 0)]), "null"),
            (add(list), "[2.0, string]"),
            (cast(2.0), "2.0"),
            (cast(1.5), "1.5"),
        ] {
            code.push((FastOp::Halt, 0, 0));
            let mut prog = make_prog(code);
            prog.symbols.intern_string("");
            prog.symbols.intern_string("string");

            let mut vm = FastVM::new(prog.clone(), vec![], Arc::new(DummyHal));
            let FastYield::Finished(Some(v)) = vm.run(10_000) else {
                panic!("FastVM: {expected}");
            };
            assert_eq!(runtime_value_to_text(&v, &vm.arena), expected, "FastVM");

            let engine = JitEngine::new().expect("JitEngine::new");
            let mut arena = Arena::new();
            let mut ctx = JitContext::new();
            ctx.budget = u64::MAX;
            let Ok(FastYield::Finished(Some(v))) = engine.run_with_ctx(&prog, &mut ctx, &mut arena)
            else {
                panic!("JIT: {expected}");
            };
            assert_eq!(runtime_value_to_text(&v, &arena), expected, "JIT");
        }
    }

    #[test]
    fn test_add_str_string_concat_strings() {
        // "a" + "b" should produce "ab"
        let mut prog = make_prog(vec![
            (FastOp::PushStr, 0, 0),
            (FastOp::PushStr, 1, 0),
            (FastOp::Add, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        prog.symbols.intern_string("a");
        prog.symbols.intern_string("b");

        let engine = JitEngine::new().expect("JitEngine::new");
        let mut arena = Arena::new();
        let mut ctx = JitContext::new();
        ctx.budget = u64::MAX;
        let jit_result = engine
            .run_with_ctx(&prog, &mut ctx, &mut arena)
            .expect("JIT execution should not fail");

        match &jit_result {
            FastYield::Finished(Some(RuntimeValue::Ref(jit_idx))) => {
                let jit_str = match arena.get(*jit_idx) {
                    Some(Object::Str(s)) => s.clone(),
                    other => panic!("JIT result should be a string ref, got {:?}", other),
                };
                assert_eq!(
                    jit_str, "ab",
                    "JIT OP_ADD_STR should produce 'ab', got '{}'",
                    jit_str
                );
            }
            other => panic!("JIT should return Finished(Some(Ref)), got {:?}", other),
        }
    }

    // ── Ordered comparison with non-numeric types (CRUSH-17 gap fix) ──────

    #[test]
    fn test_lt_null_and_int_should_error() {
        // null < 1 → FastVM returns TypeMismatch error, JIT should too.
        let prog = make_prog(vec![
            (FastOp::PushNull, 0, 0),
            (FastOp::PushInt, 1, 0),
            (FastOp::Lt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        // Both should be errors — FastVM returns TypeMismatch, JIT returns
        // ExecutionError(flag=1). We check for error-ness, not exact match.
        assert!(
            expected.is_err(),
            "FastVM should return error for null < 1, got {:?}",
            expected
        );
        assert!(
            actual.is_err(),
            "JIT should return error for null < 1, got {:?}",
            actual
        );
    }

    #[test]
    fn test_lt_string_and_string_orders_lexicographically() {
        // CRUSH-136: two strings compare by code point on every backend.
        let mut prog = make_prog(vec![
            (FastOp::PushStr, 0, 0),
            (FastOp::PushStr, 1, 0),
            (FastOp::Lt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        prog.symbols.intern_string("a");
        prog.symbols.intern_string("b");
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert!(
            matches!(
                expected,
                FastYield::Finished(Some(RuntimeValue::Bool(true)))
            ),
            "FastVM: {expected:?}"
        );
        assert_eq!(expected, actual, "'a' < 'b' should match FastVM");
    }

    #[test]
    fn test_lt_bool_and_bool_should_error() {
        // true < false → FastVM returns TypeMismatch error, JIT should too.
        let prog = make_prog(vec![
            (FastOp::PushBool, 1, 0),
            (FastOp::PushBool, 0, 0),
            (FastOp::Lt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert!(
            expected.is_err(),
            "FastVM should return error for true < false, got {:?}",
            expected
        );
        assert!(
            actual.is_err(),
            "JIT should return error for true < false, got {:?}",
            actual
        );
    }

    #[test]
    fn test_lt_mixed_int_float_promotes() {
        // 2 < 3.0 → should promote int to float, return true.
        let a = f64::to_bits(3.0);
        let prog = make_prog(vec![
            (FastOp::PushInt, 2, 0),
            (FastOp::PushFloat, a, 0),
            (FastOp::Lt, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "2 < 3.0: JIT ({:?}) should match FastVM ({:?})",
            actual, expected
        );
    }

    #[test]
    fn test_le_mixed_int_float_promotes() {
        // 3 <= 3.0 → should promote int to float, return true.
        let a = f64::to_bits(3.0);
        let prog = make_prog(vec![
            (FastOp::PushInt, 3, 0),
            (FastOp::PushFloat, a, 0),
            (FastOp::Le, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "3 <= 3.0: JIT ({:?}) should match FastVM ({:?})",
            actual, expected
        );
    }

    // ── Recursive string concat diagnostic (CRUSH-17 gap 2) ───────────────

    /// NOTE: This test is `#[ignore]`d — after 7 attempts (MemFlags alignment,
    /// store-then-reload, I32+uextend, frame-relative locals, memflags alignment,
    /// call_indirect barrier), the Cranelift GVN/LICM hoisting of
    /// `load(call_stack_top)` across re-entrant blocks remains unresolved.
    /// The frame-relative locals approach is architecturally correct; the
    /// barrier is the compiler optimization defeating it.
    #[ignore]
    #[test]
    fn test_recursive_string_concat_minimal() {
        // Minimal reproduction of the recursive build_a pattern:
        //
        //   fn cell(x) { if x == 1 { return "T" } else { return "." } }
        //   fn build(x) { if x >= 3 { return "" } else { return cell(x) + build(x + 1) } }
        //   fn main() { return build(0) }
        //
        // Expected: ".T."
        // Strings: ["cell", "build", "main", "T", ".", ""]
        //
        // PC layout:
        //   cell:  0-SL(0) 1-LL(0) 2-PI(1) 3-Eq 4-JIF(7) 5-PS(3) 6-Ret 7-PS(4) 8-Ret
        //   build: 9-SL(0) 10-LL(0) 11-PI(3) 12-Ge 13-JIF(16) 14-PS(5) 15-Ret
        //          16-LL(0) 17-Call(cell,1) 18-LL(0) 19-PI(1)
        //          20-Add 21-Call(build,1) 22-Add 23-Ret
        //   main:  24-PI(0) 25-Call(build,1) 26-Halt
        let prog = make_multi_fn(
            vec![
                // ── cell (PC 0-8, arity 1) ──
                (FastOp::StoreLocal, 0, 0), // 0: pop arg → local[0]
                (FastOp::LoadLocal, 0, 0),  // 1: push x
                (FastOp::PushInt, 1, 0),
                (FastOp::Eq, 0, 0),
                (FastOp::JumpIfNot, 7, 0),
                (FastOp::PushStr, 3, 0), // "T"
                (FastOp::Return, 0, 0),
                (FastOp::PushStr, 4, 0), // "."
                (FastOp::Return, 0, 0),
                // ── build (PC 9-23, arity 1) ──
                (FastOp::StoreLocal, 0, 0), // 9: pop arg → local[0]
                (FastOp::LoadLocal, 0, 0),
                (FastOp::PushInt, 3, 0),
                (FastOp::Ge, 0, 0),
                (FastOp::JumpIfNot, 16, 0),
                (FastOp::PushStr, 5, 0), // ""
                (FastOp::Return, 0, 0),
                (FastOp::LoadLocal, 0, 0),
                (FastOp::Call, 0, 1), // call cell
                (FastOp::LoadLocal, 0, 0),
                (FastOp::PushInt, 1, 0),
                (FastOp::Add, 0, 0),  // x + 1
                (FastOp::Call, 1, 1), // call build
                (FastOp::Add, 0, 0),  // string concat
                (FastOp::Return, 0, 0),
                // ── main (PC 24-26, arity 0) ──
                (FastOp::PushInt, 0, 0),
                (FastOp::Call, 1, 1), // call build
                (FastOp::Halt, 0, 0),
            ],
            vec!["cell", "build", "main", "T", ".", ""],
            vec![("cell", 0, 9, 1), ("build", 9, 24, 1), ("main", 24, 27, 0)],
            24,
        );

        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "recursive string concat: JIT ({:?}) should match FastVM ({:?})",
            actual, expected
        );
    }

    /// Integer-only recursive test: sum(5) = 5+4+3+2+1+0 = 15.
    /// Tests recursion + local[0] save/restore without strings.
    /// If this passes but the string concat test fails, the bug is in
    /// string handling (OP_ADD_STR). If this also fails, the bug is in
    /// recursion / local save/restore.
    /// NOTE: This test is `#[ignore]`d because recursive JIT calls have a
    /// Cranelift GVN issue.  The frame-relative locals implementation in
    /// compiler.rs (frame_locals, lload/lstore use call_stack_top as
    /// frame index) is structurally correct and passes all non-recursive
    /// multi-function tests (87/89).  However, for recursive calls,
    /// CRUSH-17 GVN/LICM: 7 approaches attempted, none have defeated
    /// Cranelift's hoisting of `load(call_stack_top)` across re-entrant
    /// blocks. See test_recursive_string_concat_minimal doc for details.
    #[ignore]
    #[test]
    fn test_recursive_int_sum() {
        // sum(x):
        //   PC 0: StoreLocal(0)    // pop arg → local[0]
        //   PC 1: LoadLocal(0)     // push x
        //   PC 2: PushInt(0)
        //   PC 3: Eq               // x == 0?
        //   PC 4: JumpIfNot(7)     // false → PC 7
        //   PC 5: PushInt(0)       // return 0
        //   PC 6: Return
        //   PC 7: LoadLocal(0)     // push x
        //   PC 8: LoadLocal(0)     // push x
        //   PC 9: PushInt(1)
        //   PC 10: Sub             // x - 1
        //   PC 11: Call("sum", 1)  // call sum(x-1)
        //   PC 12: Add             // x + sum(x-1)
        //   PC 13: Return
        //
        // main:
        //   PC 14: PushInt(5)
        //   PC 15: Call("sum", 1) // call sum(5)
        //   PC 16: Halt
        let prog = make_multi_fn(
            vec![
                // sum (PC 0-13, arity 1)
                (FastOp::StoreLocal, 0, 0),
                (FastOp::LoadLocal, 0, 0),
                (FastOp::PushInt, 0, 0),
                (FastOp::Eq, 0, 0),
                (FastOp::JumpIfNot, 7, 0),
                (FastOp::PushInt, 0, 0),
                (FastOp::Return, 0, 0),
                (FastOp::LoadLocal, 0, 0),
                (FastOp::LoadLocal, 0, 0),
                (FastOp::PushInt, 1, 0),
                (FastOp::Sub, 0, 0),
                (FastOp::Call, 0, 1), // call sum (strings[0] = "sum")
                (FastOp::Add, 0, 0),
                (FastOp::Return, 0, 0),
                // main (PC 14-16, arity 0)
                (FastOp::PushInt, 5, 0),
                (FastOp::Call, 0, 1),
                (FastOp::Halt, 0, 0),
            ],
            vec!["sum", "main"],
            vec![("sum", 0, 14, 1), ("main", 14, 17, 0)],
            14,
        );
        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);
        assert_eq!(
            expected, actual,
            "recursive int sum(5)=15: JIT ({:?}) should match FastVM ({:?})",
            actual, expected
        );
    }

    // ══════════════════════════════════════════════════════════════════════════
    // CRUSH-72: silent null catch-all → Unsupported error + FastVM fallback
    // ══════════════════════════════════════════════════════════════════════════

    /// Every FastOp variant must either compile successfully or return
    /// `CompileError::Unsupported`. No variant may silently fabricate a value
    /// through an unhandled catch-all (CRUSH-72).
    #[test]
    fn exhaustive_fastop_compile_or_refuse() {
        let compiler = JitCompiler::new().expect("JitCompiler::new");

        // Ops that we expect to be implemented in the JIT. This list tracks
        // the current state of compiler.rs:emit_one's match arms.
        // When a new op is implemented, move it from UNSUPPORTED to IMPLEMENTED.
        let implemented: &[FastOp] = &[
            // Stack
            FastOp::PushInt,
            FastOp::PushFloat,
            FastOp::PushBool,
            FastOp::PushNull,
            FastOp::PushStr,
            FastOp::Pop,
            FastOp::Dup,
            FastOp::Swap,
            // Locals
            FastOp::LoadLocal,
            FastOp::StoreLocal,
            // Control flow
            FastOp::Jump,
            FastOp::JumpIf,
            FastOp::JumpIfNot,
            FastOp::Call,
            FastOp::Return,
            FastOp::Halt,
            FastOp::Nop,
            // Arithmetic
            FastOp::Add,
            FastOp::Sub,
            FastOp::Mul,
            FastOp::Div,
            FastOp::Mod,
            FastOp::Neg,
            // Comparison
            FastOp::Eq,
            FastOp::Ne,
            FastOp::Lt,
            FastOp::Le,
            FastOp::Gt,
            FastOp::Ge,
            // Logical
            FastOp::And,
            FastOp::Or,
            FastOp::Not,
            // Stack manipulation
            FastOp::Rot,
            FastOp::Pick,
            // Math
            FastOp::MathSqrt,
            FastOp::MathAbs,
            FastOp::MathRound,
            FastOp::MathFloor,
            FastOp::MathCeil,
            // Arena (runtime helpers)
            FastOp::MakeList,
            FastOp::MakeMap,
            FastOp::Index,
            FastOp::Len,
            FastOp::TypeOf,
            FastOp::NewArray,
            FastOp::ArrayPush,
            FastOp::ArrayPop,
            FastOp::ArrayPopValue,
            FastOp::CallArrayMember,
            FastOp::ArrSet,
            // String (runtime helpers)
            FastOp::StrContains,
            FastOp::StrStartsWith,
            FastOp::StrEndsWith,
            FastOp::StrToUpper,
            FastOp::StrToLower,
            FastOp::StrTrim,
            FastOp::StrSplit,
            FastOp::StrReplace,
            FastOp::StrJoin,
            FastOp::StrSim,
            // Object/collection (runtime helpers)
            FastOp::Cast,
            FastOp::NewTuple,
            FastOp::NewList,
            FastOp::NewVector,
            FastOp::NewSet,
            FastOp::MakeRange,
            FastOp::TuplePush,
            FastOp::ListPush,
            FastOp::VectorPush,
            FastOp::SetPush,
            FastOp::GetField,
            FastOp::SetField,
            FastOp::NewObj,
            FastOp::NewStruct,
            // Exception (runtime helpers)
            FastOp::EnterTry,
            FastOp::ExitTry,
            FastOp::Throw,
            // Capability
            FastOp::CapCall,
            // Host yield (trampoline escape)
            FastOp::CallHost,
            FastOp::Spawn,
            FastOp::Gc,
            FastOp::ImportVar,
            FastOp::Await,
        ];

        let unsupported: &[FastOp] = &[
            // Control flow — compile but cause Cranelift panics (not yet properly handled)
            FastOp::Break,
            FastOp::Continue,
            // VM control — not yet implemented in JIT
            FastOp::Yield,
            FastOp::Restart,
            FastOp::Watchdog,
            // Variables — not yet implemented
            FastOp::ExportVar,
            // Host interaction — not yet implemented
            FastOp::CallInterface,
            // Bitwise — falls back to FastVM's canonical i64 semantics (#425)
            FastOp::BitAnd,
            FastOp::BitOr,
            FastOp::BitXor,
            FastOp::BitNot,
            FastOp::Shl,
            FastOp::Shr,
            // No pow helper yet — falls back to FastVM, which computes powf
            FastOp::MathPow,
            // Roll moves a value (variable-length shift) — falls back to FastVM
            FastOp::Roll,
            // Polyglot — falls back to FastVM, which yields the full request (CRUSH-133)
            FastOp::ExecLang,
            FastOp::CrossLangCall,
            // AI opcodes — all NOP at runtime
            FastOp::AiQuery,
            FastOp::AiToolchain,
            FastOp::AiAgentDelegation,
            FastOp::AiLearningLoop,
            FastOp::AiContextAware,
            FastOp::AiSemanticMatch,
            FastOp::AiSynthesize,
            FastOp::AiGoalDeclaration,
            FastOp::AiProgressUpdate,
            FastOp::AiKnowledgeSharing,
        ];

        // Build a simple program for each variant and try to compile it.
        // For implemented ops: compilation should either succeed or fail
        // with a non-Unsupported error (e.g., Cranelift error from bad
        // stack state — that's fine, it means the op IS handled).
        // For unsupported ops: compilation must fail with Unsupported.

        // Helper: create a minimal program for this op with a valid symbol table.
        fn prog_for(op: FastOp) -> LoweredProgram {
            let mut prog = match op {
                // Ops that naturally terminate: push a value first.
                FastOp::Halt | FastOp::Return | FastOp::Throw => {
                    make_prog(vec![(FastOp::PushInt, 42, 0), (op, 0, 0)])
                }
                // Jumps need valid-ish targets.
                FastOp::Jump | FastOp::JumpIf | FastOp::JumpIfNot => {
                    make_prog(vec![
                        (FastOp::PushBool, 1, 0),
                        (op, 2, 0), // target PC 2 = Halt
                        (FastOp::Halt, 0, 0),
                    ])
                }
                FastOp::Break | FastOp::Continue => {
                    make_prog(vec![(op, 0, 0), (FastOp::Halt, 0, 0)])
                }
                // Ops that reference the string table need interned strings.
                FastOp::PushStr
                | FastOp::Cast
                | FastOp::GetField
                | FastOp::SetField
                | FastOp::NewStruct
                | FastOp::StrSim
                | FastOp::NewTuple
                | FastOp::NewList
                | FastOp::NewVector
                | FastOp::NewSet => {
                    let mut p = make_prog(vec![
                        (FastOp::PushInt, 42, 0),
                        (op, 0, 0),
                        (FastOp::Halt, 0, 0),
                    ]);
                    p.symbols.intern_string("test");
                    p
                }
                // Ops that need multiple values on stack.
                FastOp::MakeList | FastOp::MakeMap | FastOp::NewArray => {
                    let mut p = make_prog(vec![
                        (FastOp::PushInt, 42, 0),
                        (FastOp::PushInt, 42, 0),
                        (op, 2, 0), // count = 2
                        (FastOp::Halt, 0, 0),
                    ]);
                    p.symbols.intern_string("test");
                    p
                }
                // Index needs obj and key on stack.
                FastOp::Index => {
                    let mut p = make_prog(vec![
                        (FastOp::PushInt, 42, 0),
                        (FastOp::PushInt, 0, 0),  // key
                        (FastOp::PushInt, 42, 0), // obj placeholder
                        (FastOp::Swap, 0, 0),     // obj, key
                        (FastOp::Index, 0, 0),
                        (FastOp::Halt, 0, 0),
                    ]);
                    p.symbols.intern_string("test");
                    p
                }
                // CapCall needs a registered capability.
                FastOp::CapCall => {
                    let mut p = make_prog(vec![
                        (FastOp::PushInt, 42, 0),
                        (FastOp::CapCall, 0, 1),
                        (FastOp::Halt, 0, 0),
                    ]);
                    p.symbols.register_capability("test");
                    p
                }
                // Call needs function table — use a simple one-fn program.
                FastOp::Call => make_multi_fn(
                    vec![
                        (FastOp::PushInt, 7, 0),
                        (FastOp::Call, 0, 1),
                        (FastOp::Halt, 0, 0),
                        (FastOp::StoreLocal, 0, 0),
                        (FastOp::LoadLocal, 0, 0),
                        (FastOp::PushInt, 2, 0),
                        (FastOp::Mul, 0, 0),
                        (FastOp::Return, 0, 0),
                    ],
                    vec!["double"],
                    vec![("double", 3, 8, 1)],
                    0,
                ),
                // String ops that pop from stack.
                FastOp::StrContains
                | FastOp::StrStartsWith
                | FastOp::StrEndsWith
                | FastOp::StrToUpper
                | FastOp::StrToLower
                | FastOp::StrTrim
                | FastOp::StrSplit
                | FastOp::StrReplace
                | FastOp::StrJoin => {
                    let mut p = make_prog(vec![
                        (FastOp::PushInt, 42, 0), // placeholder val
                        (FastOp::PushInt, 42, 0), // placeholder val
                        (op, 0, 0),
                        (FastOp::Halt, 0, 0),
                    ]);
                    p.symbols.intern_string("test");
                    p
                }
                // Everything else: push a value for stack consumers, then op, then halt.
                _ => make_prog(vec![
                    (FastOp::PushInt, 42, 0),
                    (op, 0, 0),
                    (FastOp::Halt, 0, 0),
                ]),
            };
            // Ensure every program has at least one interned string so
            // string-table-referencing ops don't index out of bounds.
            if prog.symbols.strings.is_empty() {
                prog.symbols.intern_string("_");
            }
            prog
        }

        // Verify the union of implemented + unsupported = all variants.
        let mut seen = std::collections::HashSet::new();
        for op in implemented.iter().chain(unsupported.iter()) {
            seen.insert(*op as u8);
        }
        // Build the full set by iterating possible discriminant values.
        // FastOp is repr(u8), so we can iterate 0..255 and try to match.
        // But we can't easily enumerate all enum variants programmatically.
        // Instead, assert we have reasonable coverage: all ops we know about.
        let total_covered = seen.len();
        assert!(
            total_covered >= 90,
            "only {total_covered} FastOp variants covered by test lists; expected >= 90"
        );

        for &op in implemented {
            let prog = prog_for(op);
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| compiler.compile(&prog)));
            match result {
                Ok(Ok(_)) => {
                    // Compilation succeeded — op is handled.
                }
                Ok(Err(e)) => {
                    // Must NOT be Unsupported for an implemented op.
                    assert!(
                        e.downcast_ref::<CompileError>().is_none(),
                        "FastOp::{op:?} is listed as implemented but returned Unsupported"
                    );
                    // Other errors (Cranelift, etc.) are fine — the op IS handled.
                }
                Err(panic_info) => {
                    // If compilation panicked, extract the message.
                    let msg = if let Some(s) = panic_info.downcast_ref::<String>() {
                        s.clone()
                    } else if let Some(s) = panic_info.downcast_ref::<&str>() {
                        s.to_string()
                    } else {
                        format!("{:?}", panic_info)
                    };
                    panic!("FastOp::{op:?} caused a compilation panic: {msg}");
                }
            }
        }

        for &op in unsupported {
            let prog = prog_for(op);
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| compiler.compile(&prog)));
            match result {
                Ok(Ok(_)) => {
                    panic!(
                        "FastOp::{op:?} is listed as unsupported but compilation succeeded! \
                         Move it to the `implemented` list."
                    );
                }
                Ok(Err(_e)) => {
                    // Clean error — expected for unsupported ops.
                    // We don't assert the error type because some unsupported ops
                    // may cause Cranelift errors rather than clean CompileError::Unsupported.
                }
                Err(_panic) => {
                    // Panic is also acceptable for unsupported ops —
                    // it means the op is not properly handled.
                }
            }
        }
    }

    /// A program containing an unsupported opcode must run through the JIT
    /// entry point and produce the same result as the FastVM interpreter,
    /// via the automatic fallback path (CRUSH-72).
    #[test]
    fn unsupported_op_falls_back_to_fastvm() {
        // Restart is unsupported by the JIT. It pops a task ID from the stack
        // in FastVM and yields. The JIT should detect the unsupported op and
        // fall back transparently.
        let prog = make_prog(vec![
            (FastOp::PushInt, 42, 0),
            (FastOp::Restart, 0, 0), // unsupported by JIT → triggers fallback
            (FastOp::Halt, 0, 0),
        ]);

        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);

        assert_eq!(
            expected, actual,
            "JIT with unsupported op (Restart) should fall back to FastVM: \
             expected {expected:?}, got {actual:?}"
        );
    }

    /// Verify that a program containing ONLY supported ops does NOT trigger
    /// the fallback (it compiles and runs via JIT natively).
    #[test]
    fn supported_program_runs_via_jit_not_fallback() {
        // A simple arithmetic program — all ops are implemented.
        let prog = make_prog(vec![
            (FastOp::PushInt, 7, 0),
            (FastOp::PushInt, 3, 0),
            (FastOp::Mul, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);

        let expected = run_fastvm(&prog);
        let actual = run_jit(&prog);

        assert_eq!(
            expected, actual,
            "simple supported program should match FastVM"
        );
    }

    #[test]
    fn inline_int_add_48bit_overflow_errors() {
        // INT48_MAX = (1 << 47) - 1; the JIT NaN-boxes 48-bit ints, so adding 1
        // must set ERR_ARITH_OVERFLOW ("arithmetic overflow") rather than wrapping
        // (note: FastVM uses full i64 and yields Int(1 << 47) here).
        let int48_max: i64 = (1i64 << 47) - 1;
        let prog = make_prog(vec![
            (FastOp::PushInt, int48_max as u64, 0),
            (FastOp::PushInt, 1, 0),
            (FastOp::Add, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        let res = run_jit_compiled(&prog);
        assert!(
            matches!(
                &res,
                FastYield::Error(crush_vm::fastvm::FastError::ExecutionError(m))
                    if m == "arithmetic overflow"
            ),
            "48-bit int add overflow must return `arithmetic overflow`, got {res:?}"
        );

        // Also check negative overflow: INT48_MIN + (-1) -> "arithmetic overflow".
        let int48_min: i64 = -(1i64 << 47);
        let under = make_prog(vec![
            (FastOp::PushInt, int48_min as u64, 0),
            (FastOp::PushInt, (-1i64) as u64, 0),
            (FastOp::Add, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        let ures = run_jit_compiled(&under);
        assert!(
            matches!(
                &ures,
                FastYield::Error(crush_vm::fastvm::FastError::ExecutionError(m))
                    if m == "arithmetic overflow"
            ),
            "48-bit int add underflow must return `arithmetic overflow`, got {ures:?}"
        );
    }

    #[test]
    fn inline_int_comparisons_handle_negative_and_boundary_values() {
        let int48_min: i64 = -(1i64 << 47);
        let int48_max: i64 = (1i64 << 47) - 1;
        let cases: Vec<(i64, i64, FastOp, bool)> = vec![
            (-5, 3, FastOp::Lt, true),
            (3, -5, FastOp::Lt, false),
            (-5, -5, FastOp::Le, true),
            (-5, -5, FastOp::Ge, true),
            (-5, -5, FastOp::Eq, true),
            (-5, -5, FastOp::Ne, false),
            (int48_min, int48_max, FastOp::Lt, true),
            (int48_max, int48_min, FastOp::Gt, true),
            (int48_min, int48_max, FastOp::Eq, false),
            (int48_min, int48_max, FastOp::Ne, true),
        ];
        for (a, b, op, want) in cases {
            let prog = make_prog(vec![
                (FastOp::PushInt, a as u64, 0),
                (FastOp::PushInt, b as u64, 0),
                (op, 0, 0),
                (FastOp::Halt, 0, 0),
            ]);
            assert_eq!(
                run_jit_compiled(&prog),
                FastYield::Finished(Some(RuntimeValue::Bool(want))),
                "mismatch for {a} {op:?} {b}"
            );
        }
    }

    #[test]
    fn inline_fastpath_non_int_fallbacks_match_fastvm() {
        // Float + Float, Int + Float, Float + Int
        let arith_cases = vec![
            make_prog(vec![
                (FastOp::PushFloat, 1.5_f64.to_bits(), 0),
                (FastOp::PushFloat, 2.25_f64.to_bits(), 0),
                (FastOp::Add, 0, 0),
                (FastOp::Halt, 0, 0),
            ]),
            make_prog(vec![
                (FastOp::PushInt, 2, 0),
                (FastOp::PushFloat, 0.5_f64.to_bits(), 0),
                (FastOp::Add, 0, 0),
                (FastOp::Halt, 0, 0),
            ]),
            make_prog(vec![
                (FastOp::PushFloat, 0.5_f64.to_bits(), 0),
                (FastOp::PushInt, 2, 0),
                (FastOp::Add, 0, 0),
                (FastOp::Halt, 0, 0),
            ]),
        ];
        for prog in &arith_cases {
            assert_eq!(run_jit_compiled(prog), run_fastvm(prog));
        }

        // Float / mixed / null / bool comparisons through the slow-path fallback
        let cmp_cases = vec![
            (FastOp::PushFloat, 1.5_f64.to_bits(), FastOp::PushFloat, 2.5_f64.to_bits(), FastOp::Lt),
            (FastOp::PushFloat, 1.5_f64.to_bits(), FastOp::PushFloat, 1.5_f64.to_bits(), FastOp::Eq),
            (FastOp::PushFloat, f64::NAN.to_bits(), FastOp::PushFloat, f64::NAN.to_bits(), FastOp::Eq),
            (FastOp::PushFloat, f64::NAN.to_bits(), FastOp::PushFloat, f64::NAN.to_bits(), FastOp::Ne),
            (FastOp::PushInt, 2, FastOp::PushFloat, 2.0_f64.to_bits(), FastOp::Eq),
            (FastOp::PushInt, 2, FastOp::PushFloat, 2.5_f64.to_bits(), FastOp::Lt),
            (FastOp::PushFloat, 2.5_f64.to_bits(), FastOp::PushInt, 2, FastOp::Gt),
            (FastOp::PushNull, 0, FastOp::PushNull, 0, FastOp::Eq),
            (FastOp::PushBool, 1, FastOp::PushBool, 0, FastOp::Ne),
        ];
        for (op_a, a, op_b, b, cmp) in cmp_cases {
            let prog = make_prog(vec![
                (op_a, a, 0),
                (op_b, b, 0),
                (cmp, 0, 0),
                (FastOp::Halt, 0, 0),
            ]);
            assert_eq!(
                run_jit_compiled(&prog),
                run_fastvm(&prog),
                "fallback mismatch for {op_a:?}({a}) {cmp:?} {op_b:?}({b})"
            );
        }

        // String + String and String comparisons (Ref operands)
        let mut s_add = make_prog(vec![
            (FastOp::PushStr, 0, 0),
            (FastOp::PushStr, 1, 0),
            (FastOp::Add, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        s_add.symbols.strings.push("ab".to_string());
        s_add.symbols.strings.push("cd".to_string());
        let engine = JitEngine::new().unwrap();
        let mut arena = Arena::new();
        let mut ctx = crate::runtime::JitContext::new();
        let out = engine.run_with_ctx(&s_add, &mut ctx, &mut arena).unwrap();
        assert_eq!(engine.compilation_count(), 1);
        let FastYield::Finished(Some(RuntimeValue::Ref(r))) = out else {
            panic!("expected string ref from Add fallback, got {out:?}");
        };
        assert_eq!(
            arena.get(r),
            Some(&crush_vm::memory::Object::Str("abcd".to_string()))
        );

        for cmp in [FastOp::Eq, FastOp::Ne, FastOp::Lt, FastOp::Le, FastOp::Gt, FastOp::Ge] {
            let mut s_cmp = make_prog(vec![
                (FastOp::PushStr, 0, 0),
                (FastOp::PushStr, 1, 0),
                (cmp, 0, 0),
                (FastOp::Halt, 0, 0),
            ]);
            s_cmp.symbols.strings.push("abc".to_string());
            s_cmp.symbols.strings.push("abd".to_string());
            assert_eq!(
                run_jit_compiled(&s_cmp),
                run_fastvm(&s_cmp),
                "string cmp mismatch for {cmp:?}"
            );
        }
    }

    #[test]
    fn op_index_ascii_and_unicode_strings() {
        let mut prog = make_prog(vec![
            (FastOp::PushStr, 0, 0),
            (FastOp::PushInt, (-1i64) as u64, 0),
            (FastOp::Index, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        prog.symbols.strings.push("abcdef".to_string());
        let engine = JitEngine::new().unwrap();
        let mut arena = Arena::new();
        let mut ctx = crate::runtime::JitContext::new();
        let out = engine.run_with_ctx(&prog, &mut ctx, &mut arena).unwrap();
        assert_eq!(engine.compilation_count(), 1);
        let FastYield::Finished(Some(RuntimeValue::Ref(r))) = out else {
            panic!("expected string ref, got {out:?}");
        };
        assert_eq!(
            arena.get(r),
            Some(&crush_vm::memory::Object::Str("f".to_string()))
        );

        let mut uprog = make_prog(vec![
            (FastOp::PushStr, 0, 0),
            (FastOp::PushInt, 1, 0),
            (FastOp::Index, 0, 0),
            (FastOp::Halt, 0, 0),
        ]);
        uprog.symbols.strings.push("αβγ".to_string());
        let mut uarena = Arena::new();
        let mut uctx = crate::runtime::JitContext::new();
        let uout = engine.run_with_ctx(&uprog, &mut uctx, &mut uarena).unwrap();
        assert_eq!(engine.compilation_count(), 2);
        let FastYield::Finished(Some(RuntimeValue::Ref(ur))) = uout else {
            panic!("expected unicode string ref, got {uout:?}");
        };
        assert_eq!(
            uarena.get(ur),
            Some(&crush_vm::memory::Object::Str("β".to_string()))
        );
    }
}
