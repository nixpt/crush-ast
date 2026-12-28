//! FastVM: High-performance executor for lowered CASM.
//!
//! This is the "hot path" VM—no strings, no HashMap lookups, no debugger.
//! All name resolution happens at load time via the lowering pass.

pub mod arithmetic;
pub mod execution;
pub mod instructions;
pub mod operations;
pub mod similarity;
pub mod types;

pub use instructions::{
    ExecLangSite, FastInstr, FastOp, HostCallSite, InterfaceCallSite, LowerError, LoweredProgram,
    MAP_CLASS, SymbolTables, check_sealed_write, lower_bytecode_program, lower_program,
    sealed_class,
};
pub use types::{FastError, FastFrame, FastYield, HostRequest, ROOT_FRAME_PC, UNASSIGNED_LOCAL};

use crate::{Arena, RuntimeValue};
use std::sync::Arc;

pub trait Hal: Send + Sync + std::fmt::Debug {}

pub trait Capability: Send + Sync + std::fmt::Debug {
    fn name(&self) -> &str;
    fn call(
        &self,
        arena: &mut Arena,
        args: Vec<RuntimeValue>,
        hal: Arc<dyn Hal>,
    ) -> anyhow::Result<RuntimeValue>;
}

/// High-performance VM with index-based execution
pub struct FastVM {
    /// Instruction stream
    pub instructions: Vec<FastInstr>,
    /// Program counter
    pub pc: usize,
    /// Value stack
    pub stack: Vec<RuntimeValue>,
    /// Local variables (flat, indexed by frame base + offset)
    pub locals: Vec<RuntimeValue>,
    /// Call stack
    pub call_stack: Vec<FastFrame>,
    /// Symbol tables for resolution
    pub symbols: SymbolTables,
    /// Pre-resolved capability table
    pub capabilities: Vec<Arc<dyn Capability>>,
    /// HAL for capability calls
    pub hal: Arc<dyn Hal>,
    /// Arena for heap allocations
    pub arena: Arena,
    /// AI-powered optimizer for GC prediction
    pub optimizer: crate::ai_optimizer::VmOptimizer,
    /// Instructions executed since last GC
    pub instructions_since_gc: usize,
    /// Monotonic step counter for wall-clock deadline checks (never reset by GC).
    wall_check_steps: u64,
}

impl FastVM {
    /// Create a new FastVM from a lowered program
    pub fn new(
        program: LoweredProgram,
        capabilities: Vec<Arc<dyn Capability>>,
        hal: Arc<dyn Hal>,
    ) -> Self {
        Self {
            instructions: program.instructions,
            pc: program.entry_point,
            stack: Vec::with_capacity(256),
            locals: Vec::with_capacity(64),
            // Push a root frame so EnterTry at the top level has a frame
            // on which to register handlers, matching JIT behavior.
            call_stack: vec![FastFrame {
                return_pc: ROOT_FRAME_PC,
                locals_base: 0,
                locals_count: 0,
                handlers: Vec::new(),
            }],
            symbols: program.symbols,
            capabilities,
            hal,
            arena: Arena::new(),
            optimizer: crate::ai_optimizer::VmOptimizer::new(),
            instructions_since_gc: 0,
            wall_check_steps: 0,
        }
    }

    /// Get the arena for external access
    pub fn arena(&self) -> &Arena {
        &self.arena
    }

    /// Get mutable arena
    pub fn arena_mut(&mut self) -> &mut Arena {
        &mut self.arena
    }

    /// Push a value onto the stack (used for resuming after HostRequest)
    pub fn push_value(&mut self, val: RuntimeValue) {
        self.stack.push(val);
    }

    /// Pop a value from the stack
    pub fn pop_value(&mut self) -> Option<RuntimeValue> {
        self.stack.pop()
    }

    /// Reset VM state and point to a new entry function
    pub fn reset_to_entry(&mut self, entry_name: &str) -> Result<(), String> {
        if let Some(&(start_pc, _end_pc, arity)) = self.symbols.functions.get(entry_name) {
            self.pc = start_pc;
            self.stack.clear();
            self.locals.clear();
            self.call_stack.clear();

            // Push root frame with sentinel return_pc so top-level EnterTry works.
            self.call_stack.push(FastFrame {
                return_pc: ROOT_FRAME_PC,
                locals_base: 0,
                locals_count: arity as usize,
                handlers: Vec::new(),
            });

            // Initialize locals with nulls for arity if needed
            self.locals.resize(arity as usize, RuntimeValue::Null);

            Ok(())
        } else {
            Err(format!("Function {} not found in symbol table", entry_name))
        }
    }

    /// Run for up to `budget` instructions
    #[inline]
    pub fn run(&mut self, budget: u32) -> FastYield {
        for _ in 0..budget {
            if self.pc >= self.instructions.len() {
                let result = self.stack.pop();
                return FastYield::Finished(result);
            }

            // SAFETY: bounds checked above
            let instr = self.instructions[self.pc];
            self.pc += 1;

            match execution::execute_one(
                instr,
                &mut self.pc,
                &mut self.stack,
                &mut self.locals,
                &mut self.call_stack,
                &self.symbols,
                &self.capabilities,
                &self.hal,
                &mut self.arena,
            ) {
                Ok(None) => {}
                Ok(Some(yield_reason)) => return yield_reason,
                Err(e) => {
                    // CRUSH-369: a catchable fault raised with an active try
                    // handler unwinds to that handler as a caught error
                    // message — the same unwind a Throw does, so FastVM agrees
                    // with the CVM1 engines on fault-catching. Other faults
                    // stay fatal.
                    if execution::is_catchable_fault(&e)
                        && let Some((frame_index, (target_pc, stack_len))) =
                            execution::handler_frame(&self.call_stack)
                    {
                        execution::unwind_to_frame(
                            frame_index,
                            &mut self.call_stack,
                            &mut self.locals,
                        );
                        let frame = self.call_stack.last_mut().expect("frame just matched");
                        frame.handlers.pop();
                        self.pc = target_pc;
                        // Operands of the faulting expression are dropped, as
                        // on CVM1 (a fault, unlike a throw, can happen mid-expression).
                        self.stack.truncate(stack_len);
                        self.stack
                            .push(RuntimeValue::String(execution::fault_message(&e)));
                        continue;
                    }
                    return FastYield::Error(e);
                }
            }

            self.instructions_since_gc += 1;
            self.wall_check_steps = self.wall_check_steps.wrapping_add(1);
            if self
                .wall_check_steps
                .is_multiple_of(crate::wall::CHECK_EVERY as u64)
                && let Some((deadline, limit_ms)) = crate::wall::current()
                && crate::wall::check(deadline, limit_ms).is_err()
            {
                return FastYield::Error(FastError::ResourceLimitExceeded);
            }
            // Periodically check AI model if we should GC
            if self.instructions_since_gc.is_multiple_of(64) {
                let current_mem = self.arena.get_memory_usage() as f32;
                let peak_mem = self.arena.stats().peak_usage as f32;
                let alloc_rate = 0.0; // Heuristic

                let inputs = [
                    current_mem,
                    peak_mem,
                    self.instructions_since_gc as f32,
                    alloc_rate,
                ];
                if self.optimizer.should_gc(inputs) {
                    self.collect_garbage();
                }
            }
        }

        FastYield::BudgetExhausted
    }

    /// Perform a full GC cycle, tracing from VM stack and locals
    pub fn collect_garbage(&mut self) {
        let mut roots = Vec::new();
        // Trace stack
        for val in &self.stack {
            if let RuntimeValue::Ref(idx) = val {
                roots.push(*idx);
            }
        }
        // Trace locals
        for val in &self.locals {
            if let RuntimeValue::Ref(idx) = val {
                roots.push(*idx);
            }
        }

        self.arena.trace(roots);
        let _freed = self.arena.sweep();
        self.instructions_since_gc = 0;
    }

    /// Calculate string similarity using bit-parallel Levenshtein distance (normalized to 0.0 - 1.0)
    pub fn calculate_similarity(&self, s1: &str, s2: &str) -> f64 {
        similarity::calculate_similarity(s1, s2)
    }
}

/// Resolve a yielded `HostRequest` into a runtime `RuntimeValue` using the
/// registered `HostCaps` table. Returns `None` if the request cannot be
/// serviced (caller should treat as "keep yielding" or fall through to error).
///
/// CRUSH-32 follow-up: the seam fastvm callers use to OPTIONALLY resolve
/// the 10 AI host requests (`AiQuery`/`AiSynthesize`/...) without forcing
/// every fastvm program to thread `HostCaps` through `run_fastvm`. The
/// default runner continues to yield; callers that want to honor a
/// cap-call register their caps via `crush_vm::HostCapsBuilder::ai_native(true)`
/// (or `crush_lang_sdk::ai_native::register(&mut caps)`) and call this
/// helper after each `FastYield::Request(_)` yield.
///
/// CRUSH-156: the AI requests' payload (`HostRequest::{args}`) is passed to
/// the cap through `crate::ai_args` — the same `[payload, operands…]` contract
/// the scheduler and PortableVm use. FastVM's AI ops don't pop stack operands
/// (`execution.rs`), so a payload declaring `stack_args > 0` cannot be
/// serviced here and returns `None`. The cap's result comes back as a
/// `RuntimeValue`: scalars map directly; arrays/maps (which `RuntimeValue`
/// cannot model) as their JSON text, keys sorted. A cap error is also `None`.
/// DOM requests still drop their args (CRUSH-33 follow-up); their ungranted
/// side is named by [`dom_request_denied`] (GitHub issue #378).
/// CRUSH-234: the fail-closed counterpart of [`resolve_host_request`]. If `req`
/// is one of the ten AI requests and `host_caps` has no `ai_native.<kind>`
/// handler, returns the same named `CapDenied` error the scheduler and
/// PortableVm raise; otherwise `None`. FastVM embedders that get `None` from
/// `resolve_host_request` for an AI request should surface this error rather
/// than resuming the VM with a made-up value.
pub fn ai_request_denied(
    req: &HostRequest,
    host_caps: Option<&crate::HostCaps>,
) -> Option<crate::vm::VmError> {
    let kind = match req {
        HostRequest::AiQuery { .. } => "query",
        HostRequest::AiSynthesize { .. } => "synthesize",
        HostRequest::AiAgentDelegation { .. } => "agent_delegation",
        HostRequest::AiSemanticMatch { .. } => "semantic_match",
        HostRequest::AiLearningLoop { .. } => "learning_loop",
        HostRequest::AiContextAware { .. } => "context_aware",
        HostRequest::AiToolchain { .. } => "toolchain",
        HostRequest::AiGoalDeclaration { .. } => "goal_declaration",
        HostRequest::AiProgressUpdate { .. } => "progress_update",
        HostRequest::AiKnowledgeSharing { .. } => "knowledge_sharing",
        _ => return None,
    };
    let granted = host_caps.is_some_and(|h| h.get(&format!("ai_native.{kind}")).is_some());
    (!granted).then(|| crate::ai_args::not_granted(kind))
}

/// GitHub issue #378: the DOM twin of [`ai_request_denied`]. If `req` is one
/// of the ten DOM requests and `host_caps` has no `dom_native.<kind>`
/// handler, returns the same named `CapDenied` error the scheduler and
/// PortableVm raise (`crate::dom_args::not_granted`); otherwise `None`.
pub fn dom_request_denied(
    req: &HostRequest,
    host_caps: Option<&crate::HostCaps>,
) -> Option<crate::vm::VmError> {
    let kind = match req {
        HostRequest::DomQuery { .. } => "query",
        HostRequest::DomGet { .. } => "get",
        HostRequest::DomSet { .. } => "set",
        HostRequest::DomCreate { .. } => "create",
        HostRequest::DomRemove { .. } => "remove",
        HostRequest::DomChild { .. } => "child",
        HostRequest::DomParent { .. } => "parent",
        HostRequest::DomAttr { .. } => "attr",
        HostRequest::DomText { .. } => "text",
        HostRequest::DomEvent { .. } => "event",
        _ => return None,
    };
    let granted = host_caps.is_some_and(|h| h.get(&format!("dom_native.{kind}")).is_some());
    (!granted).then(|| crate::dom_args::not_granted(kind))
}

/// A VM value in fastvm's flat value layer, which has no Map or Array: those
/// come back as their JSON text.
fn flat_value(value: crate::vm::Value) -> Option<RuntimeValue> {
    Some(match value {
        crate::vm::Value::Null => RuntimeValue::Null,
        crate::vm::Value::Bool(b) => RuntimeValue::Bool(b),
        crate::vm::Value::Int(i) => RuntimeValue::Int(i),
        crate::vm::Value::Float(f) => RuntimeValue::Float(f),
        crate::vm::Value::Str(s) => RuntimeValue::String(s),
        other => RuntimeValue::String(serde_json::to_value(&other).ok()?.to_string()),
    })
}

pub fn resolve_host_request(
    req: &HostRequest,
    host_caps: Option<&crate::HostCaps>,
) -> Option<RuntimeValue> {
    resolve_host_request_with_quotas(req, host_caps, &crate::vm::Quotas::default())
}

/// [`resolve_host_request`] under the embedder's `quotas`: its capability
/// allowlist (`Quotas::allowed_caps`) applies to the `ai_native.*` /
/// `dom_native.*` gate exactly as it does on the scheduler and PortableVm,
/// and handlers get `quotas.max_wall_time_ms` as their deadline (#423). An
/// allowlist refusal resolves to `None`, like a handler error: this seam has
/// no error channel.
pub fn resolve_host_request_with_quotas(
    req: &HostRequest,
    host_caps: Option<&crate::HostCaps>,
    quotas: &crate::vm::Quotas,
) -> Option<RuntimeValue> {
    let (cap_name, kind) = match req {
        HostRequest::AiQuery { .. } => ("ai_native.query", "query"),
        HostRequest::AiSynthesize { .. } => ("ai_native.synthesize", "synthesize"),
        HostRequest::AiAgentDelegation { .. } => ("ai_native.agent_delegation", "agent_delegation"),
        HostRequest::AiSemanticMatch { .. } => ("ai_native.semantic_match", "semantic_match"),
        HostRequest::AiLearningLoop { .. } => ("ai_native.learning_loop", "learning_loop"),
        HostRequest::AiContextAware { .. } => ("ai_native.context_aware", "context_aware"),
        HostRequest::AiToolchain { .. } => ("ai_native.toolchain", "toolchain"),
        HostRequest::AiGoalDeclaration { .. } => ("ai_native.goal_declaration", "goal_declaration"),
        HostRequest::AiProgressUpdate { .. } => ("ai_native.progress_update", "progress_update"),
        HostRequest::AiKnowledgeSharing { .. } => {
            ("ai_native.knowledge_sharing", "knowledge_sharing")
        }
        HostRequest::DomQuery { .. } => ("dom_native.query", "query"),
        HostRequest::DomGet { .. } => ("dom_native.get", "get"),
        HostRequest::DomSet { .. } => ("dom_native.set", "set"),
        HostRequest::DomCreate { .. } => ("dom_native.create", "create"),
        HostRequest::DomRemove { .. } => ("dom_native.remove", "remove"),
        HostRequest::DomChild { .. } => ("dom_native.child", "child"),
        HostRequest::DomParent { .. } => ("dom_native.parent", "parent"),
        HostRequest::DomAttr { .. } => ("dom_native.attr", "attr"),
        HostRequest::DomText { .. } => ("dom_native.text", "text"),
        HostRequest::DomEvent { .. } => ("dom_native.event", "event"),
        _ => return None,
    };
    let caps = host_caps?;
    caps.get(cap_name)?;
    let ai_payload = match req {
        HostRequest::AiQuery { args }
        | HostRequest::AiSynthesize { args }
        | HostRequest::AiAgentDelegation { args }
        | HostRequest::AiSemanticMatch { args }
        | HostRequest::AiLearningLoop { args }
        | HostRequest::AiContextAware { args }
        | HostRequest::AiToolchain { args }
        | HostRequest::AiGoalDeclaration { args }
        | HostRequest::AiProgressUpdate { args }
        | HostRequest::AiKnowledgeSharing { args } => Some(args),
        _ => None,
    };
    if let Some(payload) = ai_payload {
        if crate::ai_args::stack_argc(payload) > 0 {
            return None;
        }
        let budget_ms = crate::wall::remaining_ms_checked(quotas.max_wall_time_ms).ok()?;
        let value = crate::ai_args::dispatch(
            kind,
            payload,
            Vec::new(),
            Some(caps),
            quotas,
            budget_ms,
        )
        .ok()?;
        return flat_value(value);
    }
    // DOM: call the granted handler, as the scheduler and PortableVm do (it used
    // to return a fixed `{ok:true,...}` string without calling it, so a failing
    // handler looked like success). A handler error is `None`: this seam has no
    // error channel, and `dom_request_denied` names the ungranted case.
    let budget_ms = crate::wall::remaining_ms_checked(quotas.max_wall_time_ms).ok()?;
    let value = crate::dom_args::dispatch(kind, Some(caps), quotas, budget_ms).ok()?;
    flat_value(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fastvm::{FastInstr, FastOp, LoweredProgram, SymbolTables};

    #[derive(Debug)]
    struct DummyHal;
    impl super::Hal for DummyHal {}
    use std::sync::Arc;

    fn make_simple_program(instrs: Vec<FastInstr>) -> LoweredProgram {
        LoweredProgram {
            instructions: instrs,
            symbols: SymbolTables::new(),
            entry_point: 0,
        }
    }

    fn make_vm(program: LoweredProgram) -> FastVM {
        FastVM::new(program, vec![], Arc::new(DummyHal))
    }

    /// Create a multi-function lowered program for testing.
    ///
    /// * `instrs` — flat instruction list (all functions concatenated)
    /// * `func_names` — function names in the order their string indices will be interned
    /// * `functions` — `(name, start_pc, end_pc, arity)` for each callable function
    /// * `entry` — entry point PC (usually 0 for main)
    fn make_multi_fn(
        instrs: Vec<FastInstr>,
        func_names: Vec<&str>,
        functions: Vec<(&str, usize, usize, u32)>,
        entry: usize,
    ) -> LoweredProgram {
        let mut symbols = SymbolTables::new();
        for &name in &func_names {
            symbols.intern_string(name);
        }
        for (name, start, end, arity) in functions {
            symbols
                .functions
                .insert(name.to_string(), (start, end, arity));
        }
        LoweredProgram {
            instructions: instrs,
            symbols,
            entry_point: entry,
        }
    }

    #[test]
    fn fault_inside_try_is_caught_as_the_error_message() {
        // CRUSH-369: 1/0 inside try unwinds to the handler, pushing the
        // fault's message as the caught value — the same catch the CVM1
        // engines (scheduler, PortableVm) do. Quota and broken-state faults
        // stay fatal; DivisionByZero/ArithmeticOverflow/TypeMismatch (and,
        // since #445, TypeError/ArrayBounds/BadIndex) are the catchable
        // program-level faults FastVM raises.
        let program = make_simple_program(vec![
            FastInstr::new(FastOp::EnterTry, 7, 0),
            FastInstr::new(FastOp::PushInt, 1, 0),
            FastInstr::new(FastOp::PushInt, 0, 0),
            FastInstr::simple(FastOp::Div),
            FastInstr::simple(FastOp::Halt),
            FastInstr::simple(FastOp::Halt),
            FastInstr::simple(FastOp::Halt),
            FastInstr::simple(FastOp::Halt),
        ]);
        let mut vm = make_vm(program);
        let r = vm.run(10_000);
        assert_eq!(
            r,
            FastYield::Finished(Some(RuntimeValue::String("division by zero".to_string()))),
            "the fault unwinds to the handler as the caught message"
        );
    }

    #[test]
    fn string_ops_take_inline_strings_like_arena_strings() {
        // `a + b` leaves an inline `RuntimeValue::String`, a literal an arena
        // object. `len("a" + "b")` was a TypeMismatch because the op only
        // matched the second form.
        let strings = ["12", "", "string", "int", "float", "bool"];
        let push = |s: &str| {
            let idx = strings.iter().position(|t| *t == s).unwrap();
            FastInstr::new(FastOp::PushStr, idx as u64, 0)
        };
        let cast = |to: &str| {
            let idx = strings.iter().position(|t| *t == to).unwrap();
            FastInstr::new(FastOp::Cast, idx as u64, 0)
        };
        // Every operand is the string "12", as a literal or as `"12" + ""`.
        let run = |inline: bool, operands: usize, op: &[FastInstr]| {
            let mut code = Vec::new();
            for _ in 0..operands {
                code.push(push("12"));
                if inline {
                    code.extend([push(""), FastInstr::simple(FastOp::Add)]);
                }
            }
            code.extend(op.iter().cloned());
            code.push(FastInstr::simple(FastOp::Halt));
            let mut program = make_simple_program(code);
            program.symbols.strings = strings.map(String::from).to_vec();
            let mut vm = make_vm(program);
            match vm.run(10_000) {
                FastYield::Finished(Some(v)) => {
                    crate::io_print::runtime_value_to_text(&v, &vm.arena)
                }
                other => format!("{other:?}"),
            }
        };
        let op = FastInstr::simple;
        for (operands, ops, expected) in [
            (1, vec![op(FastOp::Len)], "2"),
            (1, vec![op(FastOp::TypeOf)], "string"),
            (1, vec![cast("int")], "12"),
            (1, vec![cast("float")], "12.0"),
            (1, vec![cast("string")], "12"),
            (1, vec![cast("bool")], "true"),
            (1, vec![op(FastOp::StrToUpper)], "12"),
            (1, vec![op(FastOp::StrToLower)], "12"),
            (1, vec![op(FastOp::StrTrim)], "12"),
            (2, vec![op(FastOp::StrContains)], "true"),
            (2, vec![op(FastOp::StrStartsWith)], "true"),
            (2, vec![op(FastOp::StrEndsWith)], "true"),
            (2, vec![op(FastOp::StrSplit)], "[, ]"),
            (3, vec![op(FastOp::StrReplace)], "12"),
            // delimiter "12", elements "12" and "12"
            (
                3,
                vec![
                    op(FastOp::Rot),
                    op(FastOp::Rot),
                    FastInstr::new(FastOp::MakeList, 2, 0),
                    op(FastOp::Swap),
                    op(FastOp::StrJoin),
                ],
                "121212",
            ),
            (2, vec![FastInstr::new(FastOp::MakeMap, 1, 0)], "{12: 12}"),
            (
                1,
                vec![op(FastOp::Spawn)],
                r#"Request(Spawn { func: "12" })"#,
            ),
            // task 7, deadline 5, action "12"
            (
                1,
                vec![
                    FastInstr::new(FastOp::PushInt, 7, 0),
                    op(FastOp::Swap),
                    FastInstr::new(FastOp::PushInt, 5, 0),
                    op(FastOp::Swap),
                    op(FastOp::Watchdog),
                ],
                r#"Request(Watchdog { task_id: 7, deadline: 5, action: "12" })"#,
            ),
        ] {
            assert_eq!(run(false, operands, &ops), expected, "literal: {ops:?}");
            assert_eq!(run(true, operands, &ops), expected, "inline: {ops:?}");
        }
        let sim = [op(FastOp::StrSim)];
        assert_eq!(run(true, 2, &sim), run(false, 2, &sim), "StrSim");
    }

    #[test]
    fn index_reads_raise_the_cvm1_errors() {
        // #445: an out-of-range, non-Int or non-container read used to push
        // Null. It now raises the CVM1 engines' error, with their wording.
        let read = |container: FastInstr, key: FastInstr| {
            make_vm(make_simple_program(vec![
                container,
                key,
                FastInstr::simple(FastOp::Index),
                FastInstr::simple(FastOp::Halt),
            ]))
            .run(10_000)
        };
        let empty = || FastInstr::new(FastOp::NewArray, 0, 0);
        let bounds = read(empty(), FastInstr::new(FastOp::PushInt, 5, 0));
        assert_eq!(
            bounds,
            FastYield::Error(FastError::ArrayBounds { index: 5, len: 0 })
        );
        let FastYield::Error(e) = bounds else {
            unreachable!()
        };
        assert_eq!(e.to_string(), "array index out of range: 5 (len 0)");
        assert_eq!(
            read(empty(), FastInstr::simple(FastOp::PushNull)),
            FastYield::Error(FastError::BadIndex("null"))
        );
        assert_eq!(
            read(
                FastInstr::new(FastOp::PushInt, 5, 0),
                FastInstr::new(FastOp::PushInt, 0, 0)
            ),
            FastYield::Error(FastError::TypeError {
                expected: "array, map, or string",
                got: "int"
            })
        );
    }

    #[test]
    fn an_index_fault_inside_try_is_caught() {
        // #445: the index errors are catchable, as on CVM1.
        let program = make_simple_program(vec![
            FastInstr::new(FastOp::EnterTry, 4, 0),
            FastInstr::new(FastOp::NewArray, 0, 0),
            FastInstr::new(FastOp::PushInt, 5, 0),
            FastInstr::simple(FastOp::Index),
            FastInstr::simple(FastOp::Halt),
        ]);
        assert_eq!(
            make_vm(program).run(10_000),
            FastYield::Finished(Some(RuntimeValue::String(
                "array index out of range: 5 (len 0)".to_string()
            )))
        );
    }

    #[test]
    fn a_caught_fault_or_throw_restores_the_stack_height_of_its_try() {
        // CRUSH-369 review: a fault can happen mid-expression, so operands
        // pushed since `EnterTry` (the 5 here) must be dropped before the
        // handler runs, as CVM1 does — else a `try` in a loop grows the stack.
        // h (pc 8) pops the caught value; done (pc 9) halts on an empty stack.
        let fault = make_simple_program(vec![
            FastInstr::new(FastOp::EnterTry, 8, 0),
            FastInstr::new(FastOp::PushInt, 5, 0),
            FastInstr::new(FastOp::PushInt, 1, 0),
            FastInstr::new(FastOp::PushInt, 0, 0),
            FastInstr::simple(FastOp::Div),
            FastInstr::simple(FastOp::Add),
            FastInstr::simple(FastOp::ExitTry),
            FastInstr::new(FastOp::Jump, 9, 0),
            FastInstr::simple(FastOp::Pop),
            FastInstr::simple(FastOp::Halt),
        ]);
        assert_eq!(make_vm(fault).run(10_000), FastYield::Finished(None));
        let throw = make_simple_program(vec![
            FastInstr::new(FastOp::EnterTry, 8, 0),
            FastInstr::new(FastOp::PushInt, 5, 0),
            FastInstr::new(FastOp::PushInt, 9, 0),
            FastInstr::simple(FastOp::Throw),
            FastInstr::simple(FastOp::Halt),
            FastInstr::simple(FastOp::Halt),
            FastInstr::simple(FastOp::Halt),
            FastInstr::simple(FastOp::Halt),
            FastInstr::simple(FastOp::Pop),
            FastInstr::simple(FastOp::Halt),
        ]);
        assert_eq!(make_vm(throw).run(10_000), FastYield::Finished(None));
    }

    #[test]
    fn a_cross_function_catch_drops_the_callee_locals() {
        // CRUSH-369 review: unwinding to a caller's handler must drop the
        // callee's locals with its frame. main: try { c() } catch, then the
        // handler reads its own (never assigned) slot 0 — which must be the
        // uninitialised-slot error, not the 99 the callee stored there.
        // c either faults (1/0) or throws.
        for raise in [
            vec![
                FastInstr::new(FastOp::PushInt, 1, 0),
                FastInstr::new(FastOp::PushInt, 0, 0),
                FastInstr::simple(FastOp::Div),
            ],
            vec![
                FastInstr::new(FastOp::PushInt, 7, 0),
                FastInstr::simple(FastOp::Throw),
                FastInstr::simple(FastOp::Halt),
            ],
        ] {
            let mut instrs = vec![
                FastInstr::new(FastOp::EnterTry, 3, 0),         // 0
                FastInstr::new(FastOp::Call, 0, 0),             // 1: call "c"
                FastInstr::simple(FastOp::Halt),                // 2: (not reached)
                FastInstr::simple(FastOp::Pop),                 // 3: handler drops the error
                FastInstr::new(FastOp::LoadLocalChecked, 0, 0), // 4
                FastInstr::simple(FastOp::Halt),                // 5
                FastInstr::new(FastOp::PushInt, 99, 0),         // 6: c
                FastInstr::new(FastOp::StoreLocal, 0, 0),       // 7
            ];
            instrs.extend(raise);
            let end = instrs.len();
            let program = make_multi_fn(instrs, vec!["c"], vec![("c", 6, end, 0)], 0);
            let mut vm = make_vm(program);
            match vm.run(10_000) {
                FastYield::Error(FastError::ExecutionError(msg)) => {
                    assert!(msg.contains("uninitialised slot 0"), "{msg}")
                }
                other => panic!("handler saw the callee's locals: {other:?}"),
            }
            assert!(
                vm.locals.is_empty(),
                "callee locals leaked: {:?}",
                vm.locals
            );
        }
    }

    #[test]
    fn fault_without_try_stays_fatal() {
        let program = make_simple_program(vec![
            FastInstr::new(FastOp::PushInt, 1, 0),
            FastInstr::new(FastOp::PushInt, 0, 0),
            FastInstr::simple(FastOp::Div),
            FastInstr::simple(FastOp::Halt),
        ]);
        let mut vm = make_vm(program);
        let r = vm.run(10_000);
        assert_eq!(r, FastYield::Error(FastError::DivisionByZero));
    }

    #[test]
    fn test_push_and_add() {
        let program = make_simple_program(vec![
            FastInstr::new(FastOp::PushInt, 10, 0),
            FastInstr::new(FastOp::PushInt, 20, 0),
            FastInstr::simple(FastOp::Add),
            FastInstr::simple(FastOp::Halt),
        ]);

        let mut vm = make_vm(program);
        let result = vm.run(100);

        assert_eq!(result, FastYield::Finished(Some(RuntimeValue::Int(30))));
    }

    #[test]
    fn test_comparison() {
        let program = make_simple_program(vec![
            FastInstr::new(FastOp::PushInt, 10, 0),
            FastInstr::new(FastOp::PushInt, 20, 0),
            FastInstr::simple(FastOp::Lt),
            FastInstr::simple(FastOp::Halt),
        ]);

        let mut vm = make_vm(program);
        let result = vm.run(100);

        assert_eq!(result, FastYield::Finished(Some(RuntimeValue::Bool(true))));
    }

    #[test]
    fn test_locals() {
        let program = make_simple_program(vec![
            FastInstr::new(FastOp::PushInt, 42, 0),
            FastInstr::new(FastOp::StoreLocal, 0, 0),
            FastInstr::new(FastOp::LoadLocal, 0, 0),
            FastInstr::simple(FastOp::Halt),
        ]);

        let mut vm = make_vm(program);
        let result = vm.run(100);

        assert_eq!(result, FastYield::Finished(Some(RuntimeValue::Int(42))));
    }

    #[test]
    fn test_budget_exhaustion() {
        let program = make_simple_program(vec![
            FastInstr::new(FastOp::PushInt, 1, 0),
            FastInstr::new(FastOp::PushInt, 1, 0),
            FastInstr::simple(FastOp::Add),
            FastInstr::new(FastOp::Jump, 0, 0), // Infinite loop
        ]);

        let mut vm = make_vm(program);
        let result = vm.run(10);

        assert_eq!(result, FastYield::BudgetExhausted);
    }

    #[test]
    fn test_throw_unwind_through_three_functions() {
        // Verifies Throw unwinding through main → a → b → c where c throws
        // and a's EnterTry catches. This exercises cross-frame handler search
        // (skipping frames with empty handlers), frame truncation on catch,
        // and correct return through the remaining call stack.
        //
        // Instruction layout:
        //
        // main (PCs 0-3):
        //   PC 0: EnterTry(8)      register handler at PC 8 (a's handler code)
        //   PC 1: Call(0, 0)       call "a"(0) — string index 0
        //   PC 2: Halt             return result from a (expected: 42)
        //   PC 3: Halt             (unused padding — handler points to PC 8)
        //
        // a (PCs 4-9):
        //   PC 4: EnterTry(8)      register handler at PC 8 (catches c's throw)
        //   PC 5: Call(1, 0)       call "b"(0) — string index 1
        //   PC 6: Halt             (not reached — c throws)
        //   PC 7: Halt             (not reached)
        //   PC 8: PushInt(42)      handler: push 42
        //   PC 9: Return           return 42 to main
        //
        // b (PCs 10-12):
        //   PC 10: Call(2, 0)      call "c"(0) — string index 2
        //   PC 11: Halt            (not reached — c throws)
        //   PC 12: Return          (not reached)
        //
        // c (PCs 13-15):
        //   PC 13: PushInt(7)      push error value 7
        //   PC 14: Throw           throw 7 → unwinds through b to a's handler
        //   PC 15: Halt            (not reached)
        let program = make_multi_fn(
            vec![
                FastInstr::new(FastOp::EnterTry, 8, 0), // 0: main
                FastInstr::new(FastOp::Call, 0, 0),     // 1: call "a"
                FastInstr::simple(FastOp::Halt),        // 2: return result
                FastInstr::simple(FastOp::Halt),        // 3: padding
                FastInstr::new(FastOp::EnterTry, 8, 0), // 4: a
                FastInstr::new(FastOp::Call, 1, 0),     // 5: call "b"
                FastInstr::simple(FastOp::Halt),        // 6: (not reached)
                FastInstr::simple(FastOp::Halt),        // 7: (not reached)
                FastInstr::new(FastOp::PushInt, 42, 0), // 8: handler
                FastInstr::simple(FastOp::Return),      // 9: return 42
                FastInstr::new(FastOp::Call, 2, 0),     // 10: b
                FastInstr::simple(FastOp::Halt),        // 11: (not reached)
                FastInstr::simple(FastOp::Return),      // 12: (not reached)
                FastInstr::new(FastOp::PushInt, 7, 0),  // 13: c
                FastInstr::simple(FastOp::Throw),       // 14: throw 7
                FastInstr::simple(FastOp::Halt),        // 15: (not reached)
            ],
            vec!["a", "b", "c"],
            vec![("a", 4, 10, 0), ("b", 10, 13, 0), ("c", 13, 16, 0)],
            0,
        );

        let mut vm = make_vm(program);
        let result = vm.run(10_000);

        // a's handler catches and returns 42. main's handler at PC 8 is never
        // reached because a's frame (lower in call stack) catches first.
        assert_eq!(
            result,
            FastYield::Finished(Some(RuntimeValue::Int(42))),
            "Throw through 3 functions should unwind to a's handler and return 42, got {:?}",
            result
        );
    }

    #[test]
    fn test_throw_unwinds_from_callee_to_caller_handler() {
        // Verifies that Throw from a called function unwinds the call stack
        // to a handler in the caller's frame. main has EnterTry, calls
        // "throws" which throws without its own handler.
        //
        // main (PCs 0-5):
        //   PC 0: PushStr(0)       push "err" (reused after throw)
        //   PC 1: EnterTry(5)      register handler at PC 5
        //   PC 2: Call(0, 0)       call "throws"(0) — string index 0
        //   PC 3: Halt             (not reached — throws throws)
        //   PC 4: Halt             (not reached)
        //   PC 5: Halt             handler — returns "err"
        //
        // throws (PCs 6-8):
        //   PC 6: Throw            throw — caught by main's handler
        //   PC 7: Halt             (not reached)
        //   PC 8: Halt             (not reached)
        let mut program = make_multi_fn(
            vec![
                FastInstr::new(FastOp::PushStr, 1, 0), // 0: push "err" (strings[1] after func names)
                FastInstr::new(FastOp::EnterTry, 5, 0), // 1: main handler at PC 5
                FastInstr::new(FastOp::Call, 0, 0),    // 2: call "throws"
                FastInstr::simple(FastOp::Halt),       // 3: (not reached)
                FastInstr::simple(FastOp::Halt),       // 4: (not reached)
                FastInstr::simple(FastOp::Halt),       // 5: handler — pops "err" as result
                FastInstr::simple(FastOp::Throw),      // 6: throws — caught by main
                FastInstr::simple(FastOp::Halt),       // 7: (not reached)
                FastInstr::simple(FastOp::Halt),       // 8: (not reached)
            ],
            vec!["throws"],
            vec![("throws", 6, 9, 0)],
            0,
        );
        program.symbols.intern_string("err");

        let mut vm = make_vm(program);
        let result = vm.run(10_000);

        // The handler at PC 5 executes Halt, which pops "err" from the stack.
        // The string was pushed by PushStr(0), and Throw re-pushes it onto the
        // handler's stack, so Halt returns Ref to "err".
        match &result {
            FastYield::Finished(Some(RuntimeValue::Ref(_))) => {} // OK
            other => panic!(
                "Throw from callee caught by main handler: expected Finished(Some(Ref)), got {:?}",
                other
            ),
        }
    }

    #[test]
    fn test_array_push_returns_array_reference() {
        let program = make_simple_program(vec![
            FastInstr::simple(FastOp::NewArray),
            FastInstr::new(FastOp::PushInt, 7, 0),
            FastInstr::simple(FastOp::ArrayPush),
            FastInstr::simple(FastOp::Len),
            FastInstr::simple(FastOp::Halt),
        ]);

        let mut vm = make_vm(program);
        assert_eq!(vm.run(100), FastYield::Finished(Some(RuntimeValue::Int(1))));
    }

    #[test]
    fn test_array_pop_returns_array_and_value() {
        let program = make_simple_program(vec![
            FastInstr::new(FastOp::PushInt, 7, 0),
            FastInstr::simple(FastOp::NewArray),
            FastInstr::simple(FastOp::ArrayPop),
            // Drop the removed value and inspect the returned array.
            FastInstr::simple(FastOp::Pop),
            FastInstr::simple(FastOp::Len),
            FastInstr::simple(FastOp::Halt),
        ]);

        let mut vm = make_vm(program);
        assert_eq!(vm.run(100), FastYield::Finished(Some(RuntimeValue::Int(0))));
    }

    #[test]
    fn test_throw_unwind_three_functions_uncaught() {
        // Verifies that Throw without any handler produces an error.
        // main → a → b → c where c throws and NO frame has a handler.
        //
        // main (PC 0-2):
        //   PC 0: Call(0, 0)       call "a"(0)
        //   PC 1: Halt             (not reached)
        //   PC 2: Halt             (not reached)
        //
        // a (PC 3-5):
        //   PC 3: Call(1, 0)       call "b"(0)
        //   PC 4: Halt             (not reached)
        //   PC 5: Halt             (not reached)
        //
        // b (PC 6-8):
        //   PC 6: Call(2, 0)       call "c"(0)
        //   PC 7: Halt             (not reached)
        //   PC 8: Halt             (not reached)
        //
        // c (PC 9-11):
        //   PC 9: PushInt(7)       push error value
        //   PC 10: Throw           throw 7 — no handler anywhere
        //   PC 11: Halt            (not reached)
        let program = make_multi_fn(
            vec![
                FastInstr::new(FastOp::Call, 0, 0),    // 0: main
                FastInstr::simple(FastOp::Halt),       // 1: (not reached)
                FastInstr::simple(FastOp::Halt),       // 2: (not reached)
                FastInstr::new(FastOp::Call, 1, 0),    // 3: a
                FastInstr::simple(FastOp::Halt),       // 4: (not reached)
                FastInstr::simple(FastOp::Halt),       // 5: (not reached)
                FastInstr::new(FastOp::Call, 2, 0),    // 6: b
                FastInstr::simple(FastOp::Halt),       // 7: (not reached)
                FastInstr::simple(FastOp::Halt),       // 8: (not reached)
                FastInstr::new(FastOp::PushInt, 7, 0), // 9: c
                FastInstr::simple(FastOp::Throw),      // 10: throw — uncaught
                FastInstr::simple(FastOp::Halt),       // 11: (not reached)
            ],
            vec!["a", "b", "c"],
            vec![("a", 3, 6, 0), ("b", 6, 9, 0), ("c", 9, 12, 0)],
            0,
        );

        let mut vm = make_vm(program);
        let result = vm.run(10_000);

        assert!(
            result.is_err(),
            "Uncaught throw through 3 functions should return an error, got {:?}",
            result
        );
    }

    #[test]
    fn test_throw_unwind_three_functions_with_rethrow_from_handler() {
        // Verifies Throw unwinding through main → a → b → c where c throws,
        // a's handler catches and *re-throws* (another Throw), and main's
        // handler catches the re-throw. This exercises the two-phase unwind:
        // first Throw finds a's handler, second Throw walks past a's now-empty
        // handler stack to find main's handler.
        //
        // main (PCs 0-6):
        //   PC 0: EnterTry(6)      register handler at PC 6 (catches a's re-throw)
        //   PC 1: Call(0, 0)       call "a"(0)
        //   PC 2: Halt             (not reached — re-throw unwinds)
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
        //   PC 11: Throw           handler: re-throw (value 7 is on stack from first catch)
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
        //   PC 18: Throw           throw 7 → caught by a's handler, then re-thrown
        //   PC 19: Halt            (not reached)
        let program = make_multi_fn(
            vec![
                FastInstr::new(FastOp::EnterTry, 6, 0),  // 0: main
                FastInstr::new(FastOp::Call, 0, 0),      // 1: call "a"
                FastInstr::simple(FastOp::Halt),         // 2: (not reached)
                FastInstr::simple(FastOp::Halt),         // 3: (not reached)
                FastInstr::simple(FastOp::Halt),         // 4: (not reached)
                FastInstr::simple(FastOp::Halt),         // 5: (not reached)
                FastInstr::simple(FastOp::Halt),         // 6: handler — pops 7
                FastInstr::new(FastOp::EnterTry, 11, 0), // 7: a
                FastInstr::new(FastOp::Call, 1, 0),      // 8: call "b"
                FastInstr::simple(FastOp::Halt),         // 9: (not reached)
                FastInstr::simple(FastOp::Halt),         // 10: (not reached)
                FastInstr::simple(FastOp::Throw),        // 11: handler: re-throw 7
                FastInstr::simple(FastOp::Halt),         // 12: (not reached)
                FastInstr::simple(FastOp::Halt),         // 13: (not reached)
                FastInstr::new(FastOp::Call, 2, 0),      // 14: b
                FastInstr::simple(FastOp::Halt),         // 15: (not reached)
                FastInstr::simple(FastOp::Halt),         // 16: (not reached)
                FastInstr::new(FastOp::PushInt, 7, 0),   // 17: c
                FastInstr::simple(FastOp::Throw),        // 18: throw 7
                FastInstr::simple(FastOp::Halt),         // 19: (not reached)
            ],
            vec!["a", "b", "c"],
            vec![("a", 7, 14, 0), ("b", 14, 17, 0), ("c", 17, 20, 0)],
            0,
        );

        let mut vm = make_vm(program);
        let result = vm.run(10_000);

        // c throws → a catches and re-throws → main catches. Result is Int(7).
        assert_eq!(
            result,
            FastYield::Finished(Some(RuntimeValue::Int(7))),
            "Rethrow through 3 functions: expected Int(7), got {:?}",
            result
        );
    }

    #[test]
    fn fastvm_respects_wall_clock_deadline() {
        // Infinite loop: JMP 0
        let program = make_simple_program(vec![FastInstr::new(FastOp::Jump, 0, 0)]);
        let mut vm = make_vm(program);
        let past = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_millis(5))
            .unwrap_or_else(std::time::Instant::now);
        let _guard = crate::wall::enter(past, 5);
        let result = vm.run(10_000);
        assert_eq!(
            result,
            FastYield::Error(FastError::ResourceLimitExceeded),
            "FastVM must honor active wall-clock deadline"
        );
    }

    #[test]
    fn fastvm_wall_check_is_decoupled_from_gc_counter() {
        let program = make_simple_program(vec![FastInstr::new(FastOp::Jump, 0, 0)]);
        let mut vm = make_vm(program);
        // Start just before CHECK_EVERY on wall_check_steps while instructions_since_gc is 0.
        vm.wall_check_steps = (crate::wall::CHECK_EVERY as u64) - 1;
        vm.instructions_since_gc = 0;
        let past = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_millis(5))
            .unwrap_or_else(std::time::Instant::now);
        let _guard = crate::wall::enter(past, 5);
        let result = vm.run(1);
        assert_eq!(
            result,
            FastYield::Error(FastError::ResourceLimitExceeded),
            "wall check must trigger on wall_check_steps even when instructions_since_gc was reset"
        );
    }

    #[test]
    fn resolve_host_request_rejects_expired_wall_deadline() {
        struct PanicCap(&'static str);
        impl crate::host::HostCap for PanicCap {
            fn spec(&self) -> crate::host::HostCapSpec {
                crate::host::HostCapSpec {
                    name: self.0.to_string(),
                    argc: None,
                    returns: true,
                }
            }
            fn call(&self, _args: Vec<crate::vm::Value>) -> Result<Option<crate::vm::Value>, String> {
                panic!("cap {} must not be invoked after wall-clock expiry", self.0);
            }
        }
        let mut caps = crate::host::HostCaps::new();
        caps.register(Box::new(PanicCap("ai_native.query")));
        let quotas = crate::vm::Quotas::default();
        let past = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_millis(5))
            .unwrap_or_else(std::time::Instant::now);
        let _guard = crate::wall::enter(past, 5);
        let req = HostRequest::AiQuery {
            args: serde_json::Value::Null,
        };
        assert!(resolve_host_request_with_quotas(&req, Some(&caps), &quotas).is_none());
    }
}
