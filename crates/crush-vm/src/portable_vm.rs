//! | section | role |
//! |---------|------|
//! | `Frame` struct | One call-frame's worth of VM state (locals slot table + ip + jump-target cache). |
//! | `PortableVm` struct | The VM — owns the bytecode module + frames + value stack + declared-capability registry + quotas. |
//! | `PortableVm::step` | The dispatcher loop. Fetches one opcode, calls `execute_instruction`, applies pc-delta, handles `VmYield`. |
//! | `PortableVm::execute_instruction` | The large match-on-opcode (~660 lines) that interprets one instruction and mutates VM state. |
//! | `PortableVm::dispatch_cap` | The capability-dispatch chokepoint (~135 lines) — routes `Capability::Call` to a declared native op (io.print, str.*, math.*, make_range, ...). |
//! | Helpers | Smaller methods on `PortableVm` + the free fns `value_to_text` and `run`. |
//! | `VmYield` enum | The boxed-Future yield surface used by `PortableVm::run` to suspend on async capability calls. |
//! | `#[cfg(test)] mod tests` | A handful of inline tests living alongside the production code. |
//!
//! ## Existence as a single file (the why)
//!
//! When `portable_vm.rs` was first authored it was ~150 lines. Frame, the
//! PortableVm struct, `step`, `execute_instruction`, and `dispatch_cap`
//! were all written together as one cohesive module because they share
//! state through `&mut self` borrows and the boundary between
//! "VM operation" and "VM dispatch" is fuzzy at the function-call level
//! (e.g. `execute_instruction` calls `dispatch_cap` for capability
//! opcodes). The file has grown in place through CRUSHCN-1 (Frame
//! promotion, +Frame slot table), CRUSHFMT-1 (TOML-quoted byte literals),
//! CRUSHRUN-S2 (async + spawn), and several other arc landings.
//!
//! ## Future split intent (DEFERRED — see history below; do not pick up
//! without re-reading this comment and the linked analysis)
//!
//! The `CRUSHPVMSPLIT` ticket arc was triaged with intent to extract the
//! dispatch logic into `crates/crush-vm/src/portable_vm/opcodes.rs` — a
//! private submodule with `pub(super) fn execute_instruction` and
//! `pub(super) fn dispatch_cap` lifted out, leaving `PortableVm::step`
//! as the public dispatcher. After **seven** attempts (six on the full
//! combined extraction `CRUSHPVMSPLIT-1`, one on the smaller-scope
//! `CRUSHPVMSPLIT-1a` variant that extracted `dispatch_cap` only), the
//! brittle-transform risk turned out to exceed the maintenance burden of
//! leaving the dispatch inline. Both PRs (#11 and #12) are open and
//! unmerged at the time of this writing.
//!
//! If a future attempt wants to land CRUSHPVMSPLIT-1b (`execute_instruction`
//! move only, with `CRUSHPVMSPLIT-1a`'s `dispatch_cap` extraction as
//! prior art), the path that minimises regression is:
//!
//! 1. **Single atomic Python pass** — read `portable_vm.rs` once, walk
//!    braces depth-aware from the function signature to find the closing
//!    brace, apply all transforms in one shot
//!    (`self.foo`→`vm.foo`, `self.dispatch_cap(`→`dispatch_cap(vm, `,
//!    `Self::`→`super::PortableVm::`, bare `self`→`vm`), write both
//!    `opcodes.rs` AND the post-extraction `portable_vm.rs` from the
//!    same in-memory model. Multi-pass bash sed cascades were the cause
//!    of every prior failure.
//! 2. **Per-binary `^test crush_vm` diff vs `origin/main`** — must return
//!    *zero differences*, not just a raw test count match. The
//!    per-binary name diff catches test-discovery regressions that
//!    raw counts miss (off-by-one sed ranges can eat test fn names).
//! 3. **Land as `CRUSHPVMSPLIT-1b`, not a combined re-shot** — one
//!    function at a time; never combine the two extractions into one
//!    PR after the `1a` precedent.
//!
//! Until then, this file stays as one module.

use crate::bytecode::{Program, instruction_size};
use crate::host::HostCaps;
use crate::scheduler::{
    array_get, need_array, need_array_index, need_list, need_set, need_tuple, need_vector,
    wrap_index,
};
use crate::vm::{Quotas, Value, VmError, VmResult};

/// A host-provided runner for `@lang` blocks (#91): `(lang, code, env)` →
/// the block's stdout (including the result-sentinel line the marshaling
/// prologue prints) or an error message. Used in place of spawning a
/// subprocess — e.g. by crush-web, where the page runs `@javascript` in a
/// Worker/iframe sandbox. The `polyglot.<lang>` capability gate still applies.
pub type LangExecutor = Box<dyn FnMut(&str, &str, &[(String, String)]) -> Result<String, String>>;

/// A frame in the call stack.
#[derive(Debug, Clone)]
pub struct Frame {
    /// Return instruction pointer (None for entry function).
    pub return_ip: Option<usize>,
    /// Local memory slots.
    pub memory: crate::vm::FrameSlots,
    /// What this frame's `RET` does with the callee's return value (see
    /// `crate::vm::RetValue`): accessor calls run as ordinary calls on
    /// this stack since the CRUSH-285 review.
    pub on_ret: crate::vm::RetValue,
}

impl Frame {
    pub fn new(return_ip: Option<usize>) -> Self {
        Self {
            return_ip,
            memory: crate::vm::FrameSlots::new(),
            on_ret: crate::vm::RetValue::Keep,
        }
    }
}

/// Instructions a green task runs before the next one gets a turn — the same
/// slice the native scheduler uses (`scheduler.rs` `SLICE_SIZE`), so both
/// engines interleave spawned tasks identically.
const TASK_SLICE: usize = 50;

/// A parked task's execution context.
#[derive(Debug, Default)]
struct TaskCtx {
    stack: Vec<Value>,
    call_stack: Vec<Frame>,
    ip: usize,
    try_stack: Vec<crate::vm::TryHandler>,
    captures: Vec<crate::block_capture::OutputCapture>,
    /// Runtime scope stack for `scope { ... }` (#176); per task, like
    /// `try_stack`/`captures`.
    scope_stack: Vec<crate::vm::ScopeFrame>,
}

/// One cooperative green task (#161).
#[derive(Debug, Default)]
struct GreenTask {
    /// Saved context while parked; `None` while running (or finished).
    ctx: Option<TaskCtx>,
    done: bool,
    /// The finished task's return value.
    result: Option<Value>,
    /// Handle id this task is blocked on in `AWAIT`.
    waiting_for: Option<usize>,
    /// True when this task is parked in `SCOPE_END`/`SCOPE_DRAIN` (#176):
    /// waking it pushes NOTHING — the scope op re-runs and collects the
    /// children's results itself.
    waiting_scope: bool,
    /// True when this task was spawned while its spawner had a scope frame
    /// open (#176): its unhandled catchable faults are captured for the
    /// enclosing scope instead of aborting the run.
    in_scope: bool,
    /// A catchable fault this task died with, captured for its enclosing
    /// scope (#176). Taken (`.take()`) by the scope join that throws it, so
    /// it is delivered exactly once. `None` for a task that finished
    /// normally (or whose failure was already delivered).
    error: Option<VmError>,
    /// Original thrown value of `error` when the child died by `throw`
    /// (#176), so the scope end rethrows it unchanged.
    error_value: Option<Value>,
}

/// Portable bytecode interpreter.
///
/// This is a self-contained CVM1 bytecode interpreter that doesn't
/// depend on nanovm's advanced features (fastvm, arena, etc.).
/// It uses the same bytecode format and Value types as crush-vm.
pub struct PortableVm {
    /// The loaded program.
    program: Program,
    /// Execution quotas.
    quotas: Quotas,
    /// Host capabilities.
    host_caps: Option<HostCaps>,
    /// Declared capabilities (from manifest.permissions).
    declared_caps: std::collections::HashSet<String>,
    /// Function entry points (name -> instruction offset).
    func_entry: std::collections::HashMap<String, usize>,
    /// Call stack frames.
    call_stack: Vec<Frame>,
    /// Value stack.
    stack: Vec<Value>,
    /// Output parts.
    out_parts: Vec<String>,
    /// Everything `io.eprint` wrote, in print order (CRUSH-241).
    err_parts: Vec<String>,
    /// How many `err_parts` entries `take_stderr()` has already returned.
    err_taken: usize,
    /// Current output length.
    out_len: usize,
    /// How many `out_parts` entries `take_output()` has already returned.
    out_taken: usize,
    /// Where `io.read` lines come from (process stdin unless the host says otherwise).
    input: crate::io_read::InputSource,
    /// Runs `@lang` blocks instead of a subprocess when set (#91).
    lang_executor: Option<LangExecutor>,
    /// Deferred `@lang` blocks: an EXEC_LANG yields
    /// `VmYield::HostCall { capability: "lang.exec", .. }` and runs again, with
    /// the result, once the host calls [`PortableVm::provide_lang_result`].
    lang_deferred: bool,
    /// The host's result for the pending deferred block: its stdout, or what it
    /// reported on failure.
    lang_result: Option<Result<String, String>>,
    /// Set by EXEC_LANG when it defers its block: the `lang.exec` arguments.
    lang_yield: Option<Vec<Value>>,
    /// Instruction pointer.
    ip: usize,
    /// Total instruction steps executed.
    steps: usize,
    /// Steps charged for host capability calls (`HostCap::cost`, CRUSH-800).
    /// Kept apart from `steps`: the wall-clock check runs every so many instructions.
    host_steps: usize,
    /// Wall-clock deadline for the run, armed on the first step (CRUSH-186).
    wall_deadline: Option<std::time::Instant>,
    /// Set by `jump_to` when the current instruction chose the next IP.
    jumped: bool,
    /// Whether the VM has halted.
    halted: bool,
    /// Whether privileged capabilities are allowed.
    privileged_allowed: bool,
    /// Active try blocks, innermost last.
    try_stack: Vec<crate::vm::TryHandler>,
    /// Open `lang.capture_begin`s of inline-lowered polyglot blocks (#312),
    /// innermost last; per task, like `try_stack`.
    captures: Vec<crate::block_capture::OutputCapture>,
    /// Runtime scope stack for `scope { ... }` (#176), innermost last; per
    /// task, like `try_stack`/`captures` — saved into `TaskCtx` on switch.
    scope_stack: Vec<crate::vm::ScopeFrame>,
    /// Original value of the last unhandled `THROW`, stashed just before
    /// `VmError::Uncaught` (text only) is returned (#176).
    last_thrown: Option<Value>,
    /// Green tasks (#161), indexed by handle id; `tasks[0]` is main. Empty
    /// until the first `SPAWN`, so programs that never spawn pay nothing.
    /// The running task's context lives in `stack` / `call_stack` / `ip` /
    /// `try_stack`; parked tasks keep theirs in `GreenTask::ctx`.
    tasks: Vec<GreenTask>,
    /// Handle id of the running task.
    current_task: usize,
    /// Instructions left in the running task's time slice.
    slice_remaining: usize,
    /// Set by `YIELD`, a blocking `AWAIT`, or a task finishing: switch tasks
    /// after the current instruction.
    switch_requested: bool,
    /// Bytecode-level breakpoints (instruction offsets).
    breakpoints: Vec<usize>,
    /// Per-IP counter: how many breakpoint hits have been reported
    /// for this IP without executing the instruction. When the count
    /// reaches the total number of breakpoints at that IP, the entry
    /// is cleared and the instruction executes.
    breakpoint_hit: std::collections::HashMap<usize, usize>,
    /// Per-IP total: how many breakpoints are registered at each
    /// bytecode offset. Precomputed in `set_breakpoints()` so the
    /// hot path in `step()` is an O(1) lookup instead of O(n)
    /// `.filter().count()`.
    breakpoint_count: std::collections::HashMap<usize, usize>,
    /// Pending `request_step`, cleared when it completes or another stop wins.
    step_request: Option<crate::debug::StepRequest>,
    /// Watched local slots (`add_watchpoint`).
    watches: Vec<crate::debug::Watch>,
    next_watch_id: u32,
    /// Why the last `DebugBreak` happened.
    last_stop: Option<crate::debug::DebugStop>,
    /// COSM: why the program's kind table can't run on this VM (`cosm_gate`,
    /// or a malformed table), found at load. `step` reports it before
    /// running anything.
    load_error: Option<LoadError>,
    /// COSM K1.4: the program's Kinds.
    kinds: crate::cosm_rt::KindTable,
    /// V3b (#522): the owning package of the code at each address.
    code_owners: crate::cosm_rt::CodeOwners,
    /// CRUSH-165: the hash chain over every executed instruction and cap call.
    #[cfg(feature = "transcript")]
    transcript: crate::transcript::Transcript,
}

/// A kind table this VM refused at load ([`PortableVm::new`]).
enum LoadError {
    Unsupported(String),
    Cosm(String),
}

impl PortableVm {
    /// Create a new portable VM with the given program.
    pub fn new(program: Program) -> Self {
        let (kinds, load_error) = match crate::cosm_rt::KindTable::load(&program) {
            Ok(kinds) => (kinds, None),
            Err(VmError::Unsupported(reason)) => {
                (Default::default(), Some(LoadError::Unsupported(reason)))
            }
            Err(e) => (Default::default(), Some(LoadError::Cosm(e.to_string()))),
        };
        // Extract permissions before moving program
        let permissions = program.manifest.permissions.clone();

        // Build function entry map
        let func_entry: std::collections::HashMap<String, usize> = program
            .manifest
            .functions
            .iter()
            .map(|(k, v)| (k.clone(), v.entry))
            .collect();

        // Determine entry point
        let start_ip = program
            .manifest
            .entry
            .as_deref()
            .and_then(|e| func_entry.get(e).copied())
            .unwrap_or_else(|| func_entry.values().copied().next().unwrap_or(0));

        // Initialize call stack with entry frame
        let call_stack = vec![Frame {
            return_ip: None,
            memory: crate::vm::FrameSlots::new(),
            on_ret: crate::vm::RetValue::Keep,
        }];

        let declared_caps: std::collections::HashSet<String> = permissions.into_iter().collect();
        #[cfg(feature = "transcript")]
        let transcript = crate::transcript::Transcript::new(&program);
        let code_owners = kinds.code_owners(func_entry.iter().map(|(n, &e)| (n.as_str(), e)));

        Self {
            program,
            quotas: Quotas::default(),
            host_caps: None,
            declared_caps,
            func_entry,
            call_stack,
            stack: Vec::new(),
            out_parts: Vec::new(),
            err_parts: Vec::new(),
            err_taken: 0,
            out_len: 0,
            out_taken: 0,
            input: crate::io_read::InputSource::Stdin,
            lang_executor: None,
            lang_deferred: false,
            lang_result: None,
            lang_yield: None,
            ip: start_ip,
            steps: 0,
            host_steps: 0,
            wall_deadline: None,
            jumped: false,
            halted: false,
            privileged_allowed: false,
            try_stack: Vec::new(),
            captures: Vec::new(),
            scope_stack: Vec::new(),
            last_thrown: None,
            tasks: Vec::new(),
            current_task: 0,
            slice_remaining: TASK_SLICE,
            switch_requested: false,
            breakpoints: Vec::new(),
            breakpoint_hit: std::collections::HashMap::new(),
            breakpoint_count: std::collections::HashMap::new(),
            step_request: None,
            watches: Vec::new(),
            next_watch_id: 0,
            last_stop: None,
            load_error,
            kinds,
            code_owners,
            #[cfg(feature = "transcript")]
            transcript,
        }
    }

    /// CRUSH-165: the transcript digest so far — every instruction executed
    /// and every capability call made since [`PortableVm::new`] (encoding in
    /// [`crate::transcript`]). Read it after `run()` (or any `step()`).
    #[cfg(feature = "transcript")]
    pub fn transcript_digest(&self) -> crate::transcript::TranscriptDigest {
        self.transcript.digest()
    }

    /// Set execution quotas.
    pub fn set_quotas(&mut self, quotas: Quotas) {
        self.quotas = quotas;
    }

    /// Register host capabilities.
    pub fn set_host_caps(&mut self, host_caps: HostCaps) {
        self.host_caps = Some(host_caps);
    }

    /// Run `@lang` blocks through `executor` instead of spawning a subprocess
    /// (#91). The block still needs its `polyglot.<lang>` grant; the executor
    /// only decides *where* granted code runs.
    pub fn set_lang_executor(&mut self, executor: LangExecutor) {
        self.lang_executor = Some(executor);
    }

    /// Hand `@lang` blocks to the host instead of running them during a step,
    /// for a host that runs a block asynchronously (a browser running
    /// JavaScript with promises and timers). A granted block's EXEC_LANG makes
    /// `step()` return `VmYield::HostCall { capability: "lang.exec", args:
    /// [lang, code, env] }` (`env` a map of the block's inputs, as a
    /// subprocess would get them) without advancing; the host runs it, calls
    /// [`PortableVm::provide_lang_result`], and the next `step()` finishes the
    /// EXEC_LANG with that result: its output, its `->` values, or its error.
    /// Takes precedence over [`PortableVm::set_lang_executor`].
    pub fn set_lang_deferred(&mut self, deferred: bool) {
        self.lang_deferred = deferred;
    }

    /// The result of the block a `lang.exec` yield handed out: `Ok(stdout)`, or
    /// `Err(message)` for a block that failed (what a subprocess would print
    /// on stderr).
    pub fn provide_lang_result(&mut self, result: Result<String, String>) {
        self.lang_result = Some(result);
    }

    /// Choose where `io.read` lines come from. The default is process stdin.
    ///
    /// With [`InputSource::Interactive`], an `io.read` that finds no pending
    /// line makes `step()` return `VmYield::HostCall { capability: "io.read",
    /// args: [] }` *before* executing the `CAP_CALL`: IP, stack and step count
    /// are untouched, so after [`PortableVm::provide_input`] the next `step()`
    /// executes the read normally. Nothing is re-executed and no output is lost.
    pub fn set_input(&mut self, input: crate::io_read::InputSource) {
        self.input = input;
    }

    /// Queue a line for an interactive input source (see [`PortableVm::set_input`]).
    pub fn provide_input(&mut self, line: &str) -> Result<(), &'static str> {
        self.input.provide(line)
    }

    /// Signal EOF to an interactive input source: pending lines are still
    /// served, after which `io.read` returns `""` instead of pausing.
    pub fn close_input(&mut self) {
        self.input.close();
    }

    /// Output printed since the previous `take_output()` call (or since the
    /// start). Does not affect the full transcript in `VmResult::output`.
    pub fn take_output(&mut self) -> String {
        let fresh = self.out_parts[self.out_taken..].concat();
        self.out_taken = self.out_parts.len();
        fresh
    }

    /// Stderr text (`io.eprint`) written since the previous `take_stderr()`
    /// call (or since the start). `VmResult::stderr` holds the whole thing.
    pub fn take_stderr(&mut self) -> String {
        let fresh = self.err_parts[self.err_taken..].concat();
        self.err_taken = self.err_parts.len();
        fresh
    }

    /// Total steps used so far: instructions executed, plus what the host
    /// capabilities they called declare as their cost ([`HostCap::cost`](crate::HostCap::cost)).
    pub fn steps(&self) -> usize {
        self.steps.saturating_add(self.host_steps)
    }

    /// Allow or disallow privileged capabilities.
    pub fn set_privileged_allowed(&mut self, allowed: bool) {
        self.privileged_allowed = allowed;
    }

    /// Seed the operand stack with `args` for the entry function, following
    /// the compiler's calling convention: arguments are pushed in reverse so
    /// the callee's prologue (`STORE 0`, `STORE 1`, ...) pops them in
    /// declaration order. Together with `manifest.entry` this lets a host call
    /// one function of a compiled library directly and read its return value
    /// off `VmResult::stack`. Call before the first `step()` / `run()`.
    pub fn push_entry_args(&mut self, args: Vec<Value>) {
        for arg in args.into_iter().rev() {
            self.push(arg);
        }
    }

    /// Get the program.
    pub fn program(&self) -> &Program {
        &self.program
    }

    /// Whether the VM has halted (ret from entry frame).
    pub fn is_halted(&self) -> bool {
        self.halted
    }

    /// Register bytecode-level breakpoints. Each entry is an
    /// instruction offset in the program. When execution reaches
    /// one of these offsets, `step()` returns `DebugBreak` *before*
    /// executing the instruction.
    ///
    /// Resets per-IP hit counters so existing breakpoints that
    /// re-register at the same address fire again.
    pub fn set_breakpoints(&mut self, ips: &[usize]) {
        self.breakpoints = ips.to_vec();
        self.breakpoint_hit.clear();
        self.breakpoint_count.clear();
        for &ip in ips {
            *self.breakpoint_count.entry(ip).or_insert(0) += 1;
        }
    }

    /// Current instruction pointer (bytecode offset).
    pub fn current_ip(&self) -> usize {
        self.ip
    }

    /// Number of frames on the call stack (1 = running the entry function).
    pub fn call_depth(&self) -> usize {
        self.call_stack.len()
    }

    /// The value in local `slot` of the frame at call depth `depth`
    /// (1 = entry frame), if that frame exists and the slot is assigned.
    pub fn local(&self, depth: usize, slot: u16) -> Option<&Value> {
        self.call_stack
            .get(depth.checked_sub(1)?)
            .and_then(|f| f.memory.get(&slot))
    }

    /// Pause again after a step of the given kind (see [`StepMode`]).
    /// `step()` then returns `DebugBreak` *before* the instruction where
    /// the step ends, with [`DebugStop::Step`] in [`last_stop`]. A
    /// breakpoint or watchpoint hit on the way ends the step early.
    /// Replaces any pending request.
    ///
    /// [`StepMode`]: crate::debug::StepMode
    /// [`DebugStop::Step`]: crate::debug::DebugStop::Step
    /// [`last_stop`]: Self::last_stop
    pub fn request_step(&mut self, mode: crate::debug::StepMode) {
        self.step_request = Some(crate::debug::StepRequest {
            mode,
            depth: self.call_stack.len(),
            executed: false,
        });
    }

    /// Drop a pending `request_step`.
    pub fn cancel_step(&mut self) {
        self.step_request = None;
    }

    /// Watch local `slot` in `scope`. After an instruction changes the
    /// slot's value (assignment, or an in-place edit of an array/map it
    /// holds), `step()` returns `DebugBreak` with [`DebugStop::Watch`] in
    /// [`last_stop`]; unlike a breakpoint, the changing instruction has
    /// already run. The first assignment of an unset slot counts as a
    /// change.
    ///
    /// [`DebugStop::Watch`]: crate::debug::DebugStop::Watch
    /// [`last_stop`]: Self::last_stop
    pub fn add_watchpoint(
        &mut self,
        slot: u16,
        scope: crate::debug::WatchScope,
    ) -> crate::debug::WatchId {
        let id = crate::debug::WatchId(self.next_watch_id);
        self.next_watch_id += 1;
        let mut watch = crate::debug::Watch {
            id,
            slot,
            scope,
            seen: None,
        };
        watch.seen = self.observe(&watch);
        self.watches.push(watch);
        id
    }

    /// Remove a watchpoint. Returns whether it existed.
    pub fn remove_watchpoint(&mut self, id: crate::debug::WatchId) -> bool {
        let before = self.watches.len();
        self.watches.retain(|w| w.id != id);
        self.watches.len() != before
    }

    /// Registered watchpoints as `(id, slot, scope)`, in creation order.
    pub fn watchpoints(
        &self,
    ) -> impl Iterator<Item = (crate::debug::WatchId, u16, crate::debug::WatchScope)> + '_ {
        self.watches.iter().map(|w| (w.id, w.slot, w.scope))
    }

    /// What a debug client of this VM may do, from the `debug.*` grants in
    /// its host capabilities (`None` without any; see
    /// `HostCaps::grant_debug`).
    pub fn debug_visibility(&self) -> crate::debug::DebugVisibility {
        crate::debug::DebugVisibility::granted(self.host_caps.as_ref())
    }

    /// The frame at call `depth` (1 = entry), with its locals rendered by
    /// `redactor`: the snapshot never holds a raw value, so it carries no
    /// more than the redactor's visibility allows.
    pub fn frame_snapshot(
        &self,
        depth: usize,
        redactor: &crate::debug::Redactor,
    ) -> Option<crate::debug::FrameSnapshot> {
        let frame = self.call_stack.get(depth.checked_sub(1)?)?;
        // Below the top, a frame is parked at its callee's return address.
        let ip = match self.call_stack.get(depth) {
            Some(callee) => callee.return_ip?,
            None => self.ip,
        };
        let slots = frame.memory.keys_sorted();
        Some(crate::debug::FrameSnapshot {
            depth,
            function: self.function_at(ip).map(str::to_string),
            ip,
            locals: slots
                .into_iter()
                .filter_map(|slot| Some((slot, redactor.view(frame.memory.get(&slot)?))))
                .collect(),
        })
    }

    /// The function whose code contains `ip`: the one with the highest
    /// entry at or below it (functions are laid out one after another).
    pub fn function_at(&self, ip: usize) -> Option<&str> {
        self.func_entry
            .iter()
            .filter(|&(_, &entry)| entry <= ip)
            .max_by_key(|&(_, &entry)| entry)
            .map(|(name, _)| name.as_str())
    }

    /// The package that owns function `name`, from the program's COSM
    /// `fn_packages`; `None` for the root package (V3b, #522).
    pub fn function_package(&self, name: &str) -> Option<&str> {
        self.kinds.function_package(name)
    }

    /// The package that owns the executing function (the one whose code
    /// holds the instruction pointer); `None` for the root package (V3b,
    /// #522). What member visibility will compare against (V6, #525).
    pub fn current_function_package(&self) -> Option<&str> {
        self.code_owners.at(self.ip)
    }

    /// The loaded Kind `name`, if the program declares it.
    pub fn kind(&self, name: &str) -> Option<&std::rc::Rc<crate::cosm_rt::Kind>> {
        self.kinds.get(name).ok()
    }

    /// Why the most recent `VmYield::DebugBreak` happened. Cleared when
    /// the next instruction executes.
    pub fn last_stop(&self) -> Option<&crate::debug::DebugStop> {
        self.last_stop.as_ref()
    }

    /// `(depth, snapshot)` of a watch's slot right now, `None` when the
    /// watched frame doesn't exist.
    fn observe(
        &self,
        watch: &crate::debug::Watch,
    ) -> Option<(usize, Option<crate::debug::Snapshot>)> {
        let depth = match watch.scope {
            crate::debug::WatchScope::Frame(d) => d,
            crate::debug::WatchScope::Top => self.call_stack.len(),
        };
        let frame = self.call_stack.get(depth.checked_sub(1)?)?;
        Some((
            depth,
            frame
                .memory
                .get(&watch.slot)
                .map(crate::debug::Snapshot::of),
        ))
    }

    /// Re-read every watch after an instruction; report the first change.
    fn check_watches(&mut self) -> Option<crate::debug::DebugStop> {
        let mut hit = None;
        for i in 0..self.watches.len() {
            let now = self.observe(&self.watches[i]);
            let watch = &mut self.watches[i];
            if hit.is_none()
                && let (Some((d0, old)), Some((d1, Some(new)))) = (&watch.seen, &now)
                && d0 == d1
                && old.as_ref() != Some(new)
            {
                hit = Some(crate::debug::DebugStop::Watch {
                    id: watch.id,
                    slot: watch.slot,
                    depth: *d1,
                    old: old.as_ref().map(|s| s.value.clone()),
                    new: new.value.clone(),
                });
            }
            watch.seen = now;
        }
        hit
    }

    /// Execute a single instruction.
    ///
    /// If a breakpoint is set at the current IP, returns
    /// `Ok(Some(VmYield::DebugBreak { .. }))` *before* executing
    /// the instruction. The instruction at the breakpoint IP is
    /// NOT executed — the VM is paused with IP unchanged.
    ///
    /// When multiple breakpoints are registered at the same IP,
    /// `step()` returns `DebugBreak` for each one in sequence
    /// before executing the instruction. A per-IP hit counter
    /// tracks how many have fired; the instruction executes only
    /// when all breakpoints at that IP have been reported.
    pub fn step(&mut self) -> Result<Option<VmYield>, VmError> {
        if self.halted {
            return Ok(None);
        }
        match &self.load_error {
            Some(LoadError::Unsupported(reason)) => {
                return Err(VmError::Unsupported(reason.clone()));
            }
            Some(LoadError::Cosm(reason)) => return Err(VmError::Cosm(reason.clone())),
            None => {}
        }

        // Check breakpoints BEFORE execution. When multiple
        // breakpoints are registered at the same IP, each fires
        // separately before the instruction advances. The per-IP
        // counter tracks how many have already fired; the check
        // happens BEFORE incrementing so the Nth call fires the
        // Nth breakpoint rather than silently consuming it.
        if !self.breakpoints.is_empty() && self.breakpoint_count.contains_key(&self.ip) {
            let hit = self.breakpoint_hit.entry(self.ip).or_insert(0);
            let total = self.breakpoint_count.get(&self.ip).copied().unwrap_or(0);
            if *hit >= total {
                // All breakpoints at this IP have fired — clear and
                // fall through to execute.
                self.breakpoint_hit.remove(&self.ip);
            } else {
                *hit += 1;
                self.step_request = None;
                self.last_stop = Some(crate::debug::DebugStop::Breakpoint { ip: self.ip });
                return Ok(Some(VmYield::DebugBreak {
                    reason: format!("breakpoint at ip {}", self.ip),
                }));
            }
        }

        if let Some(req) = self.step_request
            && req.done_at(self.call_stack.len())
        {
            self.step_request = None;
            self.last_stop = Some(crate::debug::DebugStop::Step {
                mode: req.mode,
                ip: self.ip,
            });
            return Ok(Some(VmYield::DebugBreak {
                reason: format!("step at ip {}", self.ip),
            }));
        }

        self.check_step_quota()?;
        let limit_ms = self.quotas.max_wall_time_ms;
        if self.wall_deadline.is_none() && self.steps == 0 {
            self.wall_deadline = crate::wall::effective_deadline(limit_ms).map(|(d, _)| d);
        }
        if let Some(deadline) = self.wall_deadline
            && self.steps.is_multiple_of(crate::wall::CHECK_EVERY)
        {
            let report_limit = crate::wall::limit_ms().unwrap_or(limit_ms);
            crate::wall::check(deadline, report_limit)?;
        }
        self.check_stack_quota()?;

        let code = &self.program.code;
        let ip = self.ip;

        if ip >= code.len() {
            return Err(VmError::TruncatedInstruction(ip));
        }

        let opcode = code[ip];
        let next_ip = ip + instruction_size(opcode).ok_or(VmError::UnknownOpcode(opcode, ip))?;

        if opcode == crate::bytecode::CAP_CALL
            && self.input.would_block()
            && let Some(capability) = self.awaited_input_cap(ip)
        {
            return Ok(Some(VmYield::HostCall {
                capability,
                args: Vec::new(),
            }));
        }

        // Control-flow ops (CALL, RET, JMP/JZ/JNZ taken, THROW, AWAIT) set
        // the next IP through `jump_to`, which raises `jumped`. Comparing
        // `self.ip` before and after is not enough: a jump can land on the
        // instruction it came from — a `RET` back to the caller's own `RET`
        // (a recursive call in tail position, #94) or `loop: JMP loop`.
        self.jumped = false;
        // CRUSH-165 hook: PortableVm's one instruction-dispatch point.
        #[cfg(feature = "transcript")]
        let transcript_before = {
            let before = self.transcript.clone();
            let code = &self.program.code;
            self.transcript
                .record_instruction(ip, &code[ip..next_ip.min(code.len())]);
            before
        };
        // CRUSH-369: a catchable fault raised with a try handler active becomes
        // a caught `Value::Error` instead of aborting the run — the same unwind
        // a `THROW` would do (shared with the scheduler).
        if let Err(err) = self.execute_instruction(opcode, next_ip) {
            match crate::vm::raise_fault_to_handler(
                err,
                &mut self.try_stack,
                &mut self.call_stack,
                &mut self.stack,
                &mut self.captures,
            ) {
                Ok(handler_ip) => self.jump_to(handler_ip),
                Err(err) => {
                    // #176: a `throw` or catchable fault in a scope-registered
                    // child is captured for the enclosing scope instead of
                    // aborting the run: record it on the child, mark the child
                    // done, wake its waiters with Null, and keep running. The
                    // scope join throws the first undelivered failure after
                    // joining all children. Uncatchable faults (quotas,
                    // `sys.exit`, capability refusals, …) still abort the run,
                    // as does any fault in a task that is not in a scope.
                    if (matches!(err, VmError::Uncaught(_)) || err.is_catchable())
                        && self
                            .tasks
                            .get(self.current_task)
                            .map(|t| t.in_scope)
                            .unwrap_or(false)
                    {
                        let thrown = if matches!(err, VmError::Uncaught(_)) {
                            self.last_thrown.take()
                        } else {
                            None
                        };
                        self.finish_task_with_error(err, thrown);
                    } else {
                        return Err(err);
                    }
                }
            }
        }
        if let Some(args) = self.lang_yield.take() {
            // A deferred `@lang` block: this EXEC_LANG runs again once the
            // host provides its result (see `set_lang_deferred`).
            // It hasn't executed yet: un-record it, so the re-run that does
            // execute it is recorded once (CRUSH-165).
            #[cfg(feature = "transcript")]
            {
                self.transcript = transcript_before;
            }
            return Ok(Some(VmYield::HostCall {
                capability: "lang.exec".to_string(),
                args,
            }));
        }
        if !self.jumped {
            self.ip = next_ip;
        }
        self.steps += 1;
        // Cycle collector: a safepoint between instructions (no borrows held).
        if crate::cycles::due(self.steps) {
            crate::cycles::collect();
        }
        if !self.tasks.is_empty() && !self.halted {
            self.slice_remaining = self.slice_remaining.saturating_sub(1);
            if self.switch_requested || self.slice_remaining == 0 {
                self.switch_requested = false;
                self.switch_task();
            }
        }
        self.last_stop = None;
        if let Some(req) = self.step_request.as_mut() {
            req.executed = true;
        }

        if !self.watches.is_empty()
            && let Some(stop) = self.check_watches()
        {
            let reason = match &stop {
                crate::debug::DebugStop::Watch { id, slot, .. } => {
                    format!("watchpoint {} on slot {slot}", id.0)
                }
                _ => unreachable!("check_watches only reports watch stops"),
            };
            self.step_request = None;
            self.last_stop = Some(stop);
            return Ok(Some(VmYield::DebugBreak { reason }));
        }

        Ok(None)
    }

    /// Run the VM until it halts or yields.
    pub fn run(&mut self) -> Result<VmResult, VmError> {
        // Reads the cycle collector's settings; it collects (fully) once
        // `run` returns. Values the VM still holds stay held.
        let _cycles = crate::cycles::RunEnd::start();
        loop {
            if let Some(_yield) = self.step()? {
                // Handle yield if needed
                return Ok(self.take_result());
            }
            if self.halted {
                return Ok(self.take_result());
            }
        }
    }

    /// Make `ip` the next instruction instead of the one after the current.
    fn jump_to(&mut self, ip: usize) {
        self.ip = ip;
        self.jumped = true;
    }

    /// Execute a single instruction at the current IP.
    fn execute_instruction(&mut self, opcode: u8, next_ip: usize) -> Result<(), VmError> {
        use crate::bytecode::*;

        match opcode {
            NOP => {}
            PUSH => {
                let val = i64::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 9]
                        .try_into()
                        .unwrap(),
                );
                self.push(Value::Int(val));
            }
            PUSH_F64 => {
                let val = f64::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 9]
                        .try_into()
                        .unwrap(),
                );
                self.push(Value::Float(val));
            }
            PUSH_STR => {
                let idx = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let s = self
                    .program
                    .consts
                    .get(idx)
                    .ok_or(VmError::ConstOutOfRange(idx))?;
                self.push(Value::Str(s.clone()));
            }
            PUSH_BOOL => {
                let v = i64::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 9]
                        .try_into()
                        .unwrap(),
                );
                self.push(Value::Bool(v != 0));
            }
            PUSH_NULL => {
                self.push(Value::Null);
            }
            POP => {
                self.pop()?;
            }
            DUP => {
                let v = self.peek()?.clone();
                self.push(v);
            }
            SWAP => {
                let a = self.pop()?;
                let b = self.pop()?;
                self.push(a);
                self.push(b);
            }
            ROT => {
                let a = self.pop()?;
                let b = self.pop()?;
                let c = self.pop()?;
                self.push(b);
                self.push(c);
                self.push(a);
            }
            PICK => {
                let n = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                if n >= self.stack.len() {
                    return Err(VmError::StackUnderflow);
                }
                self.push(self.stack[self.stack.len() - 1 - n].clone());
            }
            ROLL => {
                let n = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                if n >= self.stack.len() {
                    return Err(VmError::StackUnderflow);
                }
                let idx = self.stack.len() - 1 - n;
                let v = self.stack.remove(idx);
                self.push(v);
            }
            // `+` concatenates when either side is a string and two arrays concatenate
            // (CRUSH-135); anything else non-numeric is a TypeError naming the bad operand.
            // `add_values` and the other helpers do all of that, as they do in scheduler.rs.
            ADD | SUB | MUL | DIV | MOD => {
                let b = self.pop()?;
                let a = self.pop()?;
                let result = match opcode {
                    ADD => crate::arithmetic::add_values(&a, &b)?,
                    SUB => crate::arithmetic::sub_values(&a, &b)?,
                    MUL => crate::arithmetic::mul_values(&a, &b)?,
                    DIV => crate::arithmetic::div_values(&a, &b)?,
                    MOD => crate::arithmetic::mod_values(&a, &b)?,
                    _ => unreachable!(),
                };
                self.push(result);
            }
            NEG => {
                let a = self.pop()?;
                self.push(crate::arithmetic::neg_value(&a)?);
            }
            MATH_POW => {
                let exp = need_num(self.pop()?)?;
                let base = need_num(self.pop()?)?;
                let base_f = to_f64_p(&base);
                let exp_f = to_f64_p(&exp);
                self.push(Value::Float(base_f.powf(exp_f)));
            }
            MATH_SQRT | MATH_ABS | MATH_ROUND | MATH_FLOOR | MATH_CEIL => {
                let a = need_num(self.pop()?)?;
                let af = to_f64_p(&a);
                let res = match opcode {
                    MATH_SQRT => af.sqrt(),
                    MATH_ABS => af.abs(),
                    MATH_ROUND => af.round(),
                    MATH_FLOOR => af.floor(),
                    MATH_CEIL => af.ceil(),
                    _ => unreachable!(),
                };
                self.push(Value::Float(res));
            }
            VEC_ADD => {
                let right = self.pop()?;
                let left = self.pop()?;
                if let (Value::Array(a), Value::Array(b)) = (&left, &right) {
                    let a_ref = a.borrow();
                    let b_ref = b.borrow();
                    let len = a_ref.len().min(b_ref.len());
                    let mut res = Vec::with_capacity(len);
                    for i in 0..len {
                        let va = to_f64_p(&a_ref[i]);
                        let vb = to_f64_p(&b_ref[i]);
                        res.push(Value::Float(va + vb));
                    }
                    self.push(Value::new_array(res));
                } else {
                    return Err(VmError::TypeError {
                        expected: "array",
                        got: "non-array in VEC_ADD",
                    });
                }
            }
            VEC_DOT => {
                let right = self.pop()?;
                let left = self.pop()?;
                if let (Value::Array(a), Value::Array(b)) = (&left, &right) {
                    let a_ref = a.borrow();
                    let b_ref = b.borrow();
                    let len = a_ref.len().min(b_ref.len());
                    let mut sum = 0.0;
                    for i in 0..len {
                        let va = to_f64_p(&a_ref[i]);
                        let vb = to_f64_p(&b_ref[i]);
                        sum += va * vb;
                    }
                    self.push(Value::Float(sum));
                } else {
                    return Err(VmError::TypeError {
                        expected: "array",
                        got: "non-array in VEC_DOT",
                    });
                }
            }
            MAT_MUL => {
                // Naive Matrix Multiply assuming arrays of arrays (List[List[float]])
                let right = self.pop()?;
                let left = self.pop()?;
                if let (Value::Array(a), Value::Array(b)) = (&left, &right) {
                    let a_ref = a.borrow();
                    let b_ref = b.borrow();
                    let mut res = Vec::new();
                    // Just fallback to returning null if shape is bad for now
                    if a_ref.is_empty() || b_ref.is_empty() {
                        self.push(Value::new_array(vec![]));
                    } else {
                        let rows_a = a_ref.len();
                        let cols_a = if let Value::Array(first) = &a_ref[0] {
                            first.borrow().len()
                        } else {
                            0
                        };
                        let cols_b = if let Value::Array(first) = &b_ref[0] {
                            first.borrow().len()
                        } else {
                            0
                        };

                        for i in 0..rows_a {
                            let mut row_res = Vec::new();
                            for j in 0..cols_b {
                                let mut sum = 0.0;
                                for k in 0..cols_a {
                                    let val_a = if let Value::Array(r) = &a_ref[i] {
                                        to_f64_p(&r.borrow()[k])
                                    } else {
                                        0.0
                                    };
                                    let val_b = if let Value::Array(r) = &b_ref[k] {
                                        to_f64_p(&r.borrow()[j])
                                    } else {
                                        0.0
                                    };
                                    sum += val_a * val_b;
                                }
                                row_res.push(Value::Float(sum));
                            }
                            res.push(Value::new_array(row_res));
                        }
                        self.push(Value::new_array(res));
                    }
                } else {
                    return Err(VmError::TypeError {
                        expected: "array",
                        got: "non-array in MAT_MUL",
                    });
                }
            }
            EQ | NE => {
                let b = self.pop()?;
                let a = self.pop()?;
                self.push(match opcode {
                    EQ => Value::Bool(a == b),
                    NE => Value::Bool(a != b),
                    _ => unreachable!(),
                });
            }
            LT | GT | LE | GE => {
                let b = self.pop()?;
                let a = self.pop()?;
                let result = match opcode {
                    LT => crate::arithmetic::compare_values(&a, &b, |x, y| x < y)?,
                    GT => crate::arithmetic::compare_values(&a, &b, |x, y| x > y)?,
                    LE => crate::arithmetic::compare_values(&a, &b, |x, y| x <= y)?,
                    GE => crate::arithmetic::compare_values(&a, &b, |x, y| x >= y)?,
                    _ => unreachable!(),
                };
                self.push(result);
            }
            AND | OR => {
                let b = self.pop()?;
                let a = self.pop()?;
                self.push(match opcode {
                    AND => Value::Bool(a.is_truthy() && b.is_truthy()),
                    OR => Value::Bool(a.is_truthy() || b.is_truthy()),
                    _ => unreachable!(),
                });
            }
            BITAND | BITOR | BITXOR | SHL | SHR => {
                // Int operands only; shift count 0..=63, checked left shift (#425).
                use crate::arithmetic::BitOp;
                let b = self.pop()?;
                let a = self.pop()?;
                let op = match opcode {
                    BITAND => BitOp::And,
                    BITOR => BitOp::Or,
                    BITXOR => BitOp::Xor,
                    SHL => BitOp::Shl,
                    _ => BitOp::Shr,
                };
                self.push(crate::arithmetic::bitwise_values(op, &a, &b)?);
            }
            BITNOT => {
                let a = self.pop()?;
                self.push(crate::arithmetic::bitnot_value(&a)?);
            }
            NOT => {
                let a = self.pop()?;
                self.push(Value::Bool(!a.is_truthy()));
            }
            TYPEOF => {
                let v = self.pop()?;
                let name =
                    crate::cosm_rt::type_name(&v).unwrap_or_else(|| v.type_name().to_string());
                self.push(Value::Str(name));
            }
            CAST => {
                let idx = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let type_name = self
                    .program
                    .consts
                    .get(idx)
                    .ok_or(VmError::ConstOutOfRange(idx))?
                    .clone();
                let v = self.pop()?;
                match type_name.as_str() {
                    "str" | "string" => self.push(Value::Str(value_to_text(&v))),
                    "int" | "i64" => {
                        self.push(match v {
                            Value::Int(_) => v,
                            Value::Float(f) => Value::Int(f as i64),
                            Value::Str(s) => Value::Int(s.parse().unwrap_or(0)),
                            Value::Bool(b) => Value::Int(if b { 1 } else { 0 }),
                            _ => Value::Int(0),
                        });
                    }
                    "float" | "f64" => {
                        self.push(match v {
                            Value::Float(_) => v,
                            Value::Int(i) => Value::Float(i as f64),
                            Value::Str(s) => Value::Float(s.parse().unwrap_or(0.0)),
                            Value::Bool(b) => Value::Float(if b { 1.0 } else { 0.0 }),
                            _ => Value::Float(0.0),
                        });
                    }
                    "bool" => self.push(Value::Bool(v.is_truthy())),
                    _ => self.push(v),
                }
            }
            LOAD => {
                let slot = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                );
                let frame = self.call_stack.last().ok_or(VmError::StackUnderflow)?;
                let v = frame.memory.get(&slot).ok_or(VmError::UninitSlot(slot))?;
                self.push(v.clone());
            }
            STORE => {
                let slot = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                );
                let v = self.pop()?;
                let frame = self.call_stack.last_mut().ok_or(VmError::StackUnderflow)?;
                frame.memory.insert(slot, v);
            }
            JMP | JZ | JNZ => {
                let target = u32::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 5]
                        .try_into()
                        .unwrap(),
                ) as usize;
                if target > self.program.code.len() {
                    return Err(VmError::BadJump(target));
                }
                let take = match opcode {
                    JMP => true,
                    JZ => !self.pop()?.is_truthy(),
                    JNZ => self.pop()?.is_truthy(),
                    _ => unreachable!(),
                };
                if take {
                    self.jump_to(target);
                }
            }
            PRINT => {
                let v = self.pop()?;
                let s = value_to_text(&self.render_hooked(&v)?.unwrap_or(v));
                self.out_len += s.len();
                if self.out_len > self.quotas.max_output {
                    return Err(VmError::OutputQuota(self.quotas.max_output));
                }
                self.emit_part(s);
            }
            CAP_CALL => {
                let idx = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let argc = self.program.code[self.ip + 3] as usize;

                let cap = self
                    .program
                    .consts
                    .get(idx)
                    .ok_or(VmError::ConstOutOfRange(idx))?
                    .clone();

                let mut args = Vec::with_capacity(argc);
                for _ in 0..argc {
                    args.push(self.pop()?);
                }
                args.reverse();
                if crate::cosm_rt::is_text_cap(&cap) {
                    for a in args.iter_mut() {
                        if let Some(text) = self.render_hooked(a)? {
                            *a = text;
                        }
                    }
                }
                if crate::cosm_rt::is_index_cap(&cap, &args) {
                    let access = crate::scheduler::check_cap_permitted(
                        &cap,
                        self.declared_caps.contains(cap.as_str()),
                        &self.quotas,
                    )
                    .and_then(|()| crate::cosm_rt::index_cap(&cap, &args));
                    // CRUSH-165 hook: an index cap's outcome.
                    #[cfg(feature = "transcript")]
                    self.transcript.record_cap(
                        &cap,
                        &args,
                        match &access {
                            Ok(crate::cosm_rt::IndexAccess::Done(v)) => {
                                crate::transcript::CapOutcome::Value(v)
                            }
                            Ok(crate::cosm_rt::IndexAccess::Call { .. }) => {
                                crate::transcript::CapOutcome::AccessorCall
                            }
                            Err(e) => crate::transcript::CapOutcome::Error(e),
                        },
                    );
                    match access? {
                        crate::cosm_rt::IndexAccess::Done(v) => self.push(v),
                        crate::cosm_rt::IndexAccess::Call { call, after } => {
                            let on_ret = match after {
                                Some(v) => crate::vm::RetValue::Replace(v),
                                None => crate::vm::RetValue::Keep,
                            };
                            self.call_accessor(call, next_ip, on_ret)?;
                        }
                    }
                    return Ok(());
                }
                let args = crate::cosm_rt::cap_args(&cap, args)?;

                if cap == "parallel_map" {
                    let mapped = crate::scheduler::check_cap_permitted(
                        &cap,
                        self.declared_caps.contains(cap.as_str()),
                        &self.quotas,
                    )
                    .and_then(|()| self.parallel_map(&args));
                    // CRUSH-165 hook: parallel_map's results (its workers aren't transcribed).
                    #[cfg(feature = "transcript")]
                    self.transcript.record_cap(
                        &cap,
                        &args,
                        match &mapped {
                            Ok((_, results)) => crate::transcript::CapOutcome::Value(results),
                            Err(e) => crate::transcript::CapOutcome::Error(e),
                        },
                    );
                    let (output, results) = mapped?;
                    if !output.is_empty() {
                        self.out_len += output.len();
                        if self.out_len > self.quotas.max_output {
                            return Err(VmError::OutputQuota(self.quotas.max_output));
                        }
                        self.emit_part(output);
                    }
                    self.push(results);
                } else {
                    // CRUSH-165: `dispatch_cap` consumes the args; keep a copy to hash.
                    #[cfg(feature = "transcript")]
                    let recorded_args = args.clone();
                    let result = self.dispatch_cap(&cap, args);
                    // CRUSH-165 hook: every other CAP_CALL (built-in and host caps).
                    #[cfg(feature = "transcript")]
                    self.transcript.record_cap(
                        &cap,
                        &recorded_args,
                        crate::transcript::CapOutcome::of(&result),
                    );
                    let value = result?;
                    if let Some(v) = value {
                        let cost = self.result_cost(&cap, &v);
                        // `steps` doesn't count this CAP_CALL yet.
                        let used = self.steps + 1;
                        crate::host_cost::charge(&mut self.host_steps, used, cost, &self.quotas)?;
                        self.push(v);
                    }
                }
            }
            CALL => {
                let idx = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let fname = self
                    .program
                    .consts
                    .get(idx)
                    .ok_or(VmError::ConstOutOfRange(idx))?;

                let func_entry = self.get_function_entry(fname)?;
                if self.call_stack.len() >= self.quotas.max_call_depth {
                    return Err(VmError::CallDepthQuota(self.quotas.max_call_depth));
                }

                // Arguments stay on the stack (main VM convention).
                // Callee accesses them via stack operations or LOAD/STORE slots.
                self.call_stack.push(Frame::new(Some(next_ip)));
                self.jump_to(func_entry);
            }
            MAKE_CLOSURE => {
                let code = &self.program.code;
                let idx =
                    u16::from_be_bytes(code[self.ip + 1..self.ip + 3].try_into().unwrap()) as usize;
                let (arity, ncap) = (code[self.ip + 3], code[self.ip + 4] as usize);
                let fname = self
                    .program
                    .consts
                    .get(idx)
                    .ok_or(VmError::ConstOutOfRange(idx))?
                    .clone();
                self.get_function_entry(&fname)?;
                let mut captured = Vec::with_capacity(ncap);
                for _ in 0..ncap {
                    captured.push(self.pop()?);
                }
                captured.reverse();
                self.push(Value::new_func(crate::vm::FuncValue {
                    name: fname,
                    arity,
                    captured,
                }));
            }
            CELL_NEW => {
                let v = self.pop()?;
                self.push(Value::new_cell(v));
            }
            CELL_GET => {
                let c = crate::vm::cell(&self.pop()?)?;
                let v = c.borrow().clone();
                self.push(v);
            }
            CELL_SET => {
                // Stack: value, then the cell on top.
                let c = crate::vm::cell(&self.pop()?)?;
                *c.borrow_mut() = self.pop()?;
            }
            CALL_VALUE => {
                // Stack: args (pushed last-first, as for CALL), then the callee.
                let argc = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let callee = self.pop()?;
                let func = crate::vm::callable(&callee, argc)?;
                let func_entry = self.get_function_entry(&func.name)?;
                if self.call_stack.len() >= self.quotas.max_call_depth {
                    return Err(VmError::CallDepthQuota(self.quotas.max_call_depth));
                }
                // Captured values are the callee's leading parameters.
                for v in func.captured.iter().rev() {
                    self.push(v.clone());
                }
                self.call_stack.push(Frame::new(Some(next_ip)));
                self.jump_to(func_entry);
            }
            CALL_VALUE_APPLY => {
                // Stack: callee, then its argument array.
                let args = match self.pop()? {
                    Value::Array(values) => values.borrow().clone(),
                    other => return Err(VmError::ApplyArgsType(other.type_name())),
                };
                let callee = self.pop()?;
                let func = crate::vm::callable(&callee, args.len())?;
                let func_entry = self.get_function_entry(&func.name)?;
                if self.call_stack.len() >= self.quotas.max_call_depth {
                    return Err(VmError::CallDepthQuota(self.quotas.max_call_depth));
                }
                for value in args.iter().rev() {
                    self.push(value.clone());
                }
                for value in func.captured.iter().rev() {
                    self.push(value.clone());
                }
                self.call_stack.push(Frame::new(Some(next_ip)));
                self.jump_to(func_entry);
            }
            RET => {
                let frame = self.call_stack.pop().ok_or(VmError::StackUnderflow)?;
                // A `return` from inside a `try` leaves its handler behind; it
                // must not catch a later throw in the caller.
                let depth = self.call_stack.len();
                self.try_stack.retain(|h| h.call_depth <= depth);
                // An accessor frame (CRUSH-285 review): its return
                // value stands where the member op's result belongs,
                // adjusted per the frame (see `RetValue`).
                if !matches!(frame.on_ret, crate::vm::RetValue::Keep) {
                    self.stack.pop();
                    if let crate::vm::RetValue::Replace(v) = frame.on_ret {
                        self.stack.push(v);
                    }
                }
                match frame.return_ip {
                    // A spawned task's entry function returned: the task is
                    // done; main returning ends the program (Go-style, #177).
                    None if self.current_task != 0 => {
                        let result = self.stack.pop().unwrap_or(Value::Null);
                        self.finish_task(result);
                    }
                    None => {
                        self.halted = true;
                    }
                    Some(ret_ip) => {
                        self.jump_to(ret_ip);
                    }
                }
            }
            NEW_ARRAY => {
                let count = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let mut vals = Vec::with_capacity(count);
                for _ in 0..count {
                    vals.push(self.pop()?);
                }
                vals.reverse();
                self.push(Value::new_array(vals));
            }
            ARR_GET => {
                let idx_v = self.pop()?;
                let arr_v = self.pop()?;
                match arr_v {
                    Value::Map(map_rc) => {
                        let key = crate::map_ops::map_key_string(&idx_v)?;
                        self.push(crate::map_ops::map_get(&map_rc.borrow(), &key)?);
                    }
                    Value::Record(r) => {
                        let v = match crate::cosm_rt::index_get(&r, &idx_v)? {
                            crate::cosm_rt::IndexAccess::Done(v) => Some(v),
                            crate::cosm_rt::IndexAccess::Call { call, .. } => {
                                self.call_accessor(call, next_ip, crate::vm::RetValue::Keep)?;
                                None
                            }
                        };
                        if let Some(v) = v {
                            self.push(v);
                        }
                    }
                    Value::Array(arr_rc) => {
                        let v = array_get(&arr_rc.borrow(), &idx_v)?;
                        self.push(v);
                    }
                    Value::Str(s) => {
                        let idx = need_array_index(&idx_v)?;
                        let ch = if s.is_ascii() {
                            let actual = wrap_index(idx, s.len())?;
                            (s.as_bytes()[actual] as char).to_string()
                        } else {
                            let len = s.chars().count();
                            let actual = wrap_index(idx, len)?;
                            s.chars()
                                .nth(actual)
                                .map(|c| c.to_string())
                                .unwrap_or_default()
                        };
                        self.push(Value::Str(ch));
                    }
                    _ => {
                        return Err(VmError::TypeError {
                            expected: "array, map, or string",
                            got: arr_v.type_name(),
                        });
                    }
                }
            }
            ARR_SET => {
                let val = self.pop()?;
                let idx_v = self.pop()?;
                let arr_v = self.pop()?;
                match arr_v {
                    Value::Map(map_rc) => {
                        let key = crate::map_ops::map_key_string(&idx_v)?;
                        map_rc.borrow_mut().insert(key, val);
                        self.push(Value::Map(map_rc));
                    }
                    rec @ Value::Record(_) => {
                        let key = crate::map_ops::map_key_string(&idx_v)?;
                        if self
                            .set_member(&rec, &key, val, next_ip, rec.clone())?
                            .is_some()
                        {
                            self.push(rec);
                        }
                    }
                    other => {
                        let idx = need_array_index(&idx_v)?;
                        let arr_rc = need_array(other)?;
                        {
                            let mut arr = arr_rc.borrow_mut();
                            let len = arr.len();
                            let actual = wrap_index(idx, len)?;
                            arr[actual] = val;
                        }
                        self.push(Value::Array(arr_rc));
                    }
                }
            }
            ARR_LEN => {
                let v = self.pop()?;
                match v {
                    Value::Array(arr_rc) => {
                        self.push(Value::Int(arr_rc.borrow().len() as i64));
                    }
                    Value::Map(map_rc) => {
                        self.push(Value::Int(map_rc.borrow().len() as i64));
                    }
                    // CRUSH-114 / CRUSH-467 (#632): len() accepts strings (character
                    // length, shared with str.len and every other backend via crate::str_len).
                    Value::Str(s) => {
                        self.push(Value::Int(crate::str_len::str_len(&s)));
                    }
                    other => {
                        return Err(VmError::TypeError {
                            expected: "array, map, or string",
                            got: other.type_name(),
                        });
                    }
                }
            }
            ARR_PUSH => {
                let val = self.pop()?;
                let arr_rc = need_array(self.pop()?)?;
                arr_rc.borrow_mut().push(val);
                self.push(Value::Array(arr_rc));
            }
            ARR_POP => {
                let arr_rc = need_array(self.pop()?)?;
                let val = arr_rc.borrow_mut().pop().unwrap_or(Value::Null);
                self.push(Value::Array(arr_rc.clone()));
                self.push(val);
            }
            NEW_TUPLE => {
                let count = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let mut vals = Vec::with_capacity(count);
                for _ in 0..count {
                    vals.push(self.pop()?);
                }
                vals.reverse();
                self.push(Value::new_tuple(vals));
            }
            TUPLE_PUSH => {
                let val = self.pop()?;
                let mut t = need_tuple(self.pop()?)?;
                t.push(val);
                self.push(Value::Tuple(t));
            }
            NEW_LIST => {
                let count = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let mut vals = Vec::with_capacity(count);
                for _ in 0..count {
                    vals.push(self.pop()?);
                }
                vals.reverse();
                self.push(Value::new_list(vals));
            }
            LIST_PUSH => {
                let val = self.pop()?;
                let l_rc = need_list(self.pop()?)?;
                l_rc.borrow_mut().push_back(val);
                self.push(Value::List(l_rc));
            }
            NEW_VECTOR => {
                let count = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let mut vals = Vec::with_capacity(count);
                for _ in 0..count {
                    vals.push(self.pop()?);
                }
                vals.reverse();
                self.push(Value::new_vector(vals));
            }
            VECTOR_PUSH => {
                let val = self.pop()?;
                let v_rc = need_vector(self.pop()?)?;
                v_rc.borrow_mut().push(val);
                self.push(Value::Vector(v_rc));
            }
            NEW_SET => {
                let count = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let mut vals = Vec::with_capacity(count);
                for _ in 0..count {
                    vals.push(self.pop()?);
                }
                vals.reverse();
                self.push(Value::new_set(vals));
            }
            SET_PUSH => {
                let val = self.pop()?;
                let s_rc = need_set(self.pop()?)?;
                s_rc.borrow_mut().push(val); // In actual Set might check uniqueness, using Vec for now
                self.push(Value::Set(s_rc));
            }
            MAP_KEYS => {
                let val = self.pop()?;
                match val {
                    Value::Map(m) => {
                        // Insertion order (MapStore is an IndexMap).
                        let keys: Vec<String> = m.borrow().keys().cloned().collect();
                        let key_vals: Vec<Value> = keys.into_iter().map(Value::Str).collect();
                        self.push(Value::new_array(key_vals));
                    }
                    Value::Record(r) => self.push(crate::cosm_rt::keys(&r)),
                    other => self.push(other),
                }
            }
            NEW_OBJ => {
                self.push(Value::new_map(std::collections::HashMap::new()));
            }
            SET_FIELD => {
                let idx = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let field = self
                    .program
                    .consts
                    .get(idx)
                    .ok_or(VmError::ConstOutOfRange(idx))?
                    .clone();
                let val = self.pop()?;
                let map_rc = match self.pop()? {
                    Value::Map(m) => m,
                    // A struct instance (COSM K1.4): SET_MEMBER.
                    rec @ Value::Record(_) => {
                        if self
                            .set_member(&rec, &field, val, next_ip, rec.clone())?
                            .is_some()
                        {
                            self.push(rec);
                        }
                        return Ok(());
                    }
                    other => {
                        return Err(VmError::TypeError {
                            expected: "map",
                            got: other.type_name(),
                        });
                    }
                };
                map_rc.borrow_mut().insert(field, val);
                self.push(Value::Map(map_rc));
            }
            GET_FIELD => {
                let idx = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let field = self
                    .program
                    .consts
                    .get(idx)
                    .ok_or(VmError::ConstOutOfRange(idx))?
                    .clone();
                let map_rc = match self.pop()? {
                    Value::Map(m) => m,
                    // A struct instance (COSM K1.4): GET_MEMBER, but a name the
                    // instance doesn't have reads `null`, as on a map.
                    target @ (Value::Record(_) | Value::Kind(_)) => {
                        if let Some(v) = self.get_member(&target, &field, false, next_ip)? {
                            self.push(v);
                        }
                        return Ok(());
                    }
                    other => {
                        return Err(VmError::TypeError {
                            expected: "map",
                            got: other.type_name(),
                        });
                    }
                };
                let val = map_rc.borrow().get(&field).cloned().unwrap_or(Value::Null);
                self.push(val);
            }
            // ── COSM K1.4 (CRUSH-zorro-43): the generic member ops (`cosm_rt`) ──
            GET_MEMBER => {
                let name = self.const_operand()?;
                let target = self.pop()?;
                if let Some(v) = self.get_member(&target, &name, true, next_ip)? {
                    self.push(v);
                }
            }
            SET_MEMBER => {
                let name = self.const_operand()?;
                let val = self.pop()?;
                let target = self.pop()?;
                if self
                    .set_member(&target, &name, val, next_ip, target.clone())?
                    .is_some()
                {
                    self.push(target);
                }
            }
            HAS_MEMBER => {
                let name = self.const_operand()?;
                let target = self.pop()?;
                self.push(Value::Bool(crate::cosm_rt::has_member(&target, &name)?));
            }
            DEL_MEMBER => {
                let name = self.const_operand()?;
                let target = self.pop()?;
                crate::cosm_rt::del_member(&target, &name)?;
                self.push(target);
            }
            CALL_MEMBER => {
                let name = self.const_operand()?;
                let argc = self.program.code[self.ip + 3] as usize;
                let recv = self.pop()?;
                match crate::cosm_rt::call_member(&recv, &name, argc)? {
                    crate::cosm_rt::MemberCall::Call(callee) => {
                        self.call_callee(callee, next_ip)?
                    }
                    crate::cosm_rt::MemberCall::Done(v) => self.push(v),
                    crate::cosm_rt::MemberCall::Builtin => {
                        let mut args = Vec::with_capacity(argc);
                        for _ in 0..argc {
                            args.push(self.pop()?);
                        }
                        let v = crate::receiver_builtins::call_array_member(&recv, &name, &args)?;
                        self.push(v);
                    }
                }
            }
            CONSTRUCT => {
                let kind = self.kinds.get(&self.const_operand()?)?.clone();
                let argc = self.program.code[self.ip + 3] as usize;
                let base = self
                    .stack
                    .len()
                    .checked_sub(argc)
                    .ok_or(VmError::StackUnderflow)?;
                // First argument first (they were pushed last-first).
                let args: Vec<Value> = self.stack[base..].iter().rev().cloned().collect();
                match crate::cosm_rt::construct(&kind, &args)? {
                    crate::cosm_rt::Construction::Done(v) => {
                        self.stack.truncate(base);
                        self.push(v);
                    }
                    crate::cosm_rt::Construction::Call { instance, callee } => {
                        // An initialiser's instance stays below the arguments;
                        // the `POP` after this instruction drops its return
                        // value.
                        if let Some(instance) = instance {
                            self.stack.insert(base, instance);
                        }
                        self.call_callee(callee, next_ip)?;
                    }
                }
            }
            // CRUSH-277 D8: a class name as a value.
            LOAD_KIND => {
                let kind = self.kinds.get(&self.const_operand()?)?.clone();
                self.push(Value::Kind(kind));
            }
            NEW_RECORD => {
                let record = crate::cosm_rt::new_record(self.kinds.get(&self.const_operand()?)?);
                self.push(record);
            }
            GET_SLOT | SET_SLOT => {
                let slot = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let val = if opcode == SET_SLOT {
                    Some(self.pop()?)
                } else {
                    None
                };
                let target = self.pop()?;
                let Value::Record(r) = &target else {
                    return Err(VmError::TypeError {
                        expected: "record",
                        got: target.type_name(),
                    });
                };
                match val {
                    Some(v) => {
                        r.set_slot(slot, v)?;
                        self.push(target);
                    }
                    None => {
                        let v = r.slot(slot)?;
                        self.push(v);
                    }
                }
            }
            IS_KIND => {
                let name = self.const_operand()?;
                let v = self.pop()?;
                self.push(Value::Bool(crate::cosm_rt::is_kind(&v, &name)));
            }
            COPY => {
                let v = self.pop()?;
                self.push(crate::cosm_rt::copy_value(&v));
            }
            ENTER_TRY => {
                let target = u32::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 5]
                        .try_into()
                        .unwrap(),
                ) as usize;
                if target > self.program.code.len() {
                    return Err(VmError::BadJump(target));
                }
                self.try_stack.push(crate::vm::TryHandler {
                    handler_ip: target,
                    call_depth: self.call_stack.len(),
                    stack_len: self.stack.len(),
                });
            }
            EXIT_TRY => {
                self.try_stack.pop();
            }
            THROW => {
                let err_val = self.pop()?;
                // A throw out of an inline-lowered polyglot block fails the
                // block, as a failing EXEC_LANG does: fatal, its output
                // dropped (#312).
                let handler_depth = self.try_stack.last().map(|h| h.call_depth);
                if let Some(err) = crate::block_capture::escaping_throw(
                    &mut self.captures,
                    handler_depth,
                    &err_val,
                ) {
                    return Err(err);
                }
                if let Some(handler) = self.try_stack.pop() {
                    // Unwind to the frame and stack height that entered the try.
                    self.call_stack.truncate(handler.call_depth);
                    self.stack.truncate(handler.stack_len);
                    self.jump_to(handler.handler_ip);
                    self.push(err_val);
                    return Ok(());
                }
                let text = value_to_text(&err_val);
                self.last_thrown = Some(err_val);
                return Err(VmError::Uncaught(text));
            }
            STR_CONTAINS | STR_STARTS_WITH | STR_ENDS_WITH => {
                let needle = self.pop()?;
                let haystack = self.pop()?;
                let haystack_str = value_to_text(&haystack);
                let pattern_str = value_to_text(&needle);
                let res = match opcode {
                    STR_CONTAINS => haystack_str.contains(&pattern_str),
                    STR_STARTS_WITH => haystack_str.starts_with(&pattern_str),
                    STR_ENDS_WITH => haystack_str.ends_with(&pattern_str),
                    _ => unreachable!(),
                };
                self.push(Value::Bool(res));
            }
            STR_TO_UPPER | STR_TO_LOWER | STR_TRIM => {
                let s = self.pop()?;
                let text = value_to_text(&s);
                let res = match opcode {
                    STR_TO_UPPER => text.to_uppercase(),
                    STR_TO_LOWER => text.to_lowercase(),
                    STR_TRIM => text.trim().to_string(),
                    _ => unreachable!(),
                };
                self.push(Value::Str(res));
            }
            STR_SPLIT => {
                let delim = self.pop()?;
                let s = self.pop()?;
                // #444: `Display`, as the scheduler VM's STR_SPLIT does.
                let text = s.to_string();
                let d = delim.to_string();
                let parts: Vec<Value> = if d.is_empty() {
                    text.chars().map(|c| Value::Str(c.to_string())).collect()
                } else {
                    text.split(&d).map(|p| Value::Str(p.to_string())).collect()
                };
                self.push(Value::new_array(parts));
            }
            STR_REPLACE => {
                let to = self.pop()?;
                let from = self.pop()?;
                let s = self.pop()?;
                self.push(Value::Str(
                    value_to_text(&s).replace(&value_to_text(&from), &value_to_text(&to)),
                ));
            }
            STR_JOIN => {
                let delim = self.pop()?;
                let arr_v = self.pop()?;
                let d = value_to_text(&delim);
                match arr_v {
                    Value::Array(elems) => {
                        let parts: Vec<String> = elems.borrow().iter().map(value_to_text).collect();
                        self.push(Value::Str(parts.join(&d)));
                    }
                    other => {
                        return Err(VmError::TypeError {
                            expected: "array",
                            got: other.type_name(),
                        });
                    }
                }
            }
            MAKE_RANGE => {
                let end_v = self.pop()?;
                let start_v = self.pop()?;
                self.push(crate::make_range::make_range_values(&[start_v, end_v])?);
            }
            EXEC_LANG => {
                let idx = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let spec_json = self
                    .program
                    .consts
                    .get(idx)
                    .ok_or(VmError::ConstOutOfRange(idx))?
                    .clone();
                let spec: std::collections::HashMap<String, serde_json::Value> =
                    serde_json::from_str(&spec_json).map_err(|_| {
                        VmError::UnknownCap("exec_lang: invalid args JSON".to_string())
                    })?;
                let lang = spec.get("lang").and_then(|v| v.as_str()).unwrap_or("?");
                let code_str = spec.get("code").and_then(|v| v.as_str()).unwrap_or("");
                let crush_line = spec
                    .get("crush_line")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32);
                let var_count =
                    spec.get("var_count").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let mut var_names: Vec<String> = Vec::with_capacity(var_count);
                let mut var_values: Vec<Value> = Vec::with_capacity(var_count);
                for i in 0..var_count {
                    let key = format!("var_{}", i);
                    if let Some(name) = spec.get(&key).and_then(|v| v.as_str()) {
                        var_names.push(name.to_string());
                        var_values.push(self.pop()?);
                    }
                }
                var_values.reverse();
                let deps: Vec<String> = spec
                    .get("deps")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                // Use the SAME allowlist as scheduler.rs — not Command::new(lang).arg("-c").
                // crush-diff caught this drifting: `javascript` needs `node -e`, not a binary
                // named "javascript" with `-c`. An unknown language is a loud error, never a
                // silent spawn attempt. (Re-checked inside `run_exec_lang_stdout` too, cheaply — kept
                // here so an unknown language fails before the capability gate, not after.)
                crate::scheduler::resolve_lang_binary(lang).ok_or_else(|| {
                    VmError::UnknownCap(format!("no executor registered for language '{lang}'"))
                })?;
                // CAPABILITY GATE — must match scheduler.rs exactly (crush-diff would catch drift).
                // A @lang block spawns an interpreter with full host authority; require polyglot.<lang>.
                let gate = crate::scheduler::polyglot_gate_name(lang);
                crate::scheduler::check_cap_permitted(
                    &gate,
                    self.declared_caps.contains(&gate),
                    &self.quotas,
                )?;
                if self
                    .host_caps
                    .as_ref()
                    .map(|h| h.get(&gate).is_none())
                    .unwrap_or(true)
                {
                    return Err(VmError::UnknownCap(format!(
                        "@{lang} requires the '{gate}' capability (run with --polyglot to grant it); refusing to spawn"
                    )));
                }
                let env_vars: Vec<(String, String)> = var_names
                    .iter()
                    .zip(var_values.iter())
                    .map(|(name, val)| {
                        Ok((
                            name.clone(),
                            crate::scheduler::value_to_polyglot_env(lang, val)?,
                        ))
                    })
                    .collect::<Result<Vec<_>, VmError>>()?;
                // SHARED with scheduler.rs's EXEC_LANG handler: the embedder's
                // `PolyglotExecutor` from `host_caps` (CRUSH-271), else the built-in
                // `SubprocessExecutor` (`crate::scheduler::run_exec_lang_stdout` — see its doc
                // comment for the CRUSH-20 buckets-sandboxing wiring). A `LangExecutor` set with
                // `set_lang_executor` (#91) takes precedence over both.
                let outcome: Result<crate::scheduler::ExecLangOutcome, VmError> = if self
                    .lang_deferred
                {
                    match self.lang_result.take() {
                        Some(Ok(stdout)) => Ok(crate::scheduler::parse_exec_lang_stdout(&stdout)),
                        Some(Err(message)) => Err(crate::scheduler::lang_runtime_error(
                            lang,
                            message.as_bytes(),
                            crush_line,
                        )),
                        None => {
                            // Hand the block to the host: put the inputs back,
                            // so this EXEC_LANG runs again with its result.
                            let env = Value::new_map(
                                env_vars
                                    .iter()
                                    .map(|(k, v)| (k.clone(), Value::Str(v.clone()))),
                            );
                            for value in var_values {
                                self.push(value);
                            }
                            self.lang_yield = Some(vec![
                                Value::Str(lang.to_string()),
                                Value::Str(code_str.to_string()),
                                env,
                            ]);
                            return Ok(());
                        }
                    }
                } else {
                    match self.lang_executor.as_mut() {
                        // #91: the host runs the block (e.g. a browser Worker).
                        Some(executor) => match executor(lang, code_str, &env_vars) {
                            Ok(stdout) => Ok(crate::scheduler::parse_exec_lang_stdout(&stdout)),
                            // What the guest reported, as a subprocess's stderr is: the
                            // same error, and message, as a native run of the block.
                            Err(message) => Err(crate::scheduler::lang_runtime_error(
                                lang,
                                message.as_bytes(),
                                crush_line,
                            )),
                        },
                        None => {
                            let outputs = crate::lang_exec::declared_outputs(&spec);
                            let grants = crate::lang_exec::effective_grants(
                                self.host_caps.as_ref(),
                                |name| self.declared_caps.contains(name),
                                &self.quotas,
                            );
                            let request = crate::lang_exec::PolyglotRequest {
                                grants: &grants,
                                lang,
                                code: code_str,
                                vars: &env_vars,
                                outputs: &outputs,
                                deps: &deps,
                                gate: &gate,
                                deadline_ms: crate::wall::remaining_ms_checked(
                                    self.quotas.max_wall_time_ms,
                                )?,
                                crush_line,
                            };
                            let executor = self
                                .host_caps
                                .as_ref()
                                .and_then(|h| h.polyglot_executor())
                                .map(|e| e.as_ref());
                            crate::lang_exec::run_block(executor, &request)
                        }
                    }
                };
                // CRUSH-165 hook: the polyglot block, as cap `polyglot.<lang>`
                // (the same shape as the scheduler's, whichever executor ran it).
                #[cfg(feature = "transcript")]
                {
                    let transcript = &mut self.transcript;
                    crate::transcript::record_exec_lang(
                        &mut |name, args, outcome| transcript.record_cap(name, args, outcome),
                        &gate,
                        lang,
                        code_str,
                        &env_vars,
                        outcome
                            .as_ref()
                            .map(|o| (o.visible.as_str(), &o.result_value)),
                    );
                }
                let outcome = outcome?;
                self.out_len += outcome.visible.len();
                if self.out_len > self.quotas.max_output {
                    return Err(VmError::OutputQuota(self.quotas.max_output));
                }
                self.emit_part(outcome.visible);
                // Push declared outputs in reverse so the first `store`
                // (`out_0`) sees the first declared value on top (CRUSH-270).
                let out_values =
                    crate::scheduler::exec_lang_outputs(&spec, &outcome.result_value, lang)?;
                for value in out_values.into_iter().rev() {
                    self.push(value);
                }
            }
            AI_QUERY | AI_SYNTHESIZE | AI_AGENT_DELEGATION | AI_SEMANTIC_MATCH
            | AI_LEARNING_LOOP | AI_CONTEXT_AWARE | AI_TOOLCHAIN | AI_GOAL_DECLARATION
            | AI_PROGRESS_UPDATE | AI_KNOWLEDGE_SHARING => {
                // CRUSH-32/156: gate the AI opcodes through `self.host_caps.get("ai_native.<kind>")`
                // with payload + stack operands (mirrors scheduler.rs; contract in `crate::ai_args`).
                let kind = crate::bytecode::ai_native_kind_for_opcode(opcode)
                    .expect("AI opcode byte in combined match arm must map to a known kind");
                let idx = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let raw = self
                    .program
                    .consts
                    .get(idx)
                    .ok_or(VmError::ConstOutOfRange(idx))?;
                let payload = crate::ai_args::parse_payload(raw)?;
                let n = crate::ai_args::stack_argc(&payload);
                if self.stack.len() < n {
                    return Err(VmError::StackUnderflow);
                }
                let operands = self.stack.split_off(self.stack.len() - n);
                #[cfg(feature = "transcript")]
                let recorded_args: Vec<Value> = std::iter::once(Value::Str(raw.clone()))
                    .chain(operands.iter().cloned())
                    .collect();
                let value = crate::ai_args::dispatch(
                    kind,
                    &payload,
                    operands,
                    self.host_caps.as_ref(),
                    &self.quotas,
                    crate::wall::remaining_ms_checked(self.quotas.max_wall_time_ms)?,
                );
                // CRUSH-165 hook: an AI opcode, as cap `ai_native.<kind>`.
                #[cfg(feature = "transcript")]
                self.transcript.record_cap(
                    &format!("ai_native.{kind}"),
                    &recorded_args,
                    crate::transcript::CapOutcome::of_value(&value),
                );
                self.push(value?);
            }
            // CRUSH-33 Commit 2: combined DOM arm mirroring the AI arm above.
            // Gates DOM opcodes through `self.host_caps.get("dom_native.<kind>")`
            // (uses `call(vec![])` with empty args since the DOM cap stub ignores
            // VM-stack args today — preserved for parity with the AI bridge).
            // Slots are 0x9A-0x9F (CRUD/nav) and 0xB5-0xB8
            // (parent/attr/text/event) per CRUSH-33 Commit 1; the
            // `dom_native_kind_for_opcode` switch maps slot -> kind.
            // GitHub issue #378 (CRUSH-234's AI fix, mirrored): ungranted is a
            // named `VmError::CapDenied` (`crate::dom_args`) — not a silent
            // null — and a granted handler's error propagates.
            DOM_QUERY | DOM_GET | DOM_SET | DOM_CREATE | DOM_REMOVE | DOM_CHILD | DOM_PARENT
            | DOM_ATTR | DOM_TEXT | DOM_EVENT => {
                let kind = crate::bytecode::dom_native_kind_for_opcode(opcode)
                    .expect("DOM opcode byte in combined match arm must map to a known kind");
                let value = crate::dom_args::dispatch(
                    kind,
                    self.host_caps.as_ref(),
                    &self.quotas,
                    crate::wall::remaining_ms_checked(self.quotas.max_wall_time_ms)?,
                );
                // CRUSH-165 hook: a DOM opcode, as cap `dom_native.<kind>`.
                #[cfg(feature = "transcript")]
                self.transcript.record_cap(
                    &format!("dom_native.{kind}"),
                    &[],
                    crate::transcript::CapOutcome::of_value(&value),
                );
                self.push(value?);
            }
            SPAWN => {
                let argc = u16::from_be_bytes(
                    self.program.code[self.ip + 1..self.ip + 3]
                        .try_into()
                        .unwrap(),
                ) as usize;
                let callee = self.pop()?;
                let mut args = Vec::with_capacity(argc);
                for _ in 0..argc {
                    args.push(self.pop()?);
                }
                args.reverse();
                let fn_name = crate::scheduler::spawn_target(callee, argc, &mut args)?;
                // A real green task, like the native scheduler: it runs at the
                // next YIELD / slice boundary, not only when awaited (#161).
                match self.func_entry.get(&fn_name) {
                    Some(&entry) => {
                        if self.tasks.is_empty() {
                            self.tasks.push(GreenTask::default()); // main, running
                        }
                        let id = self.tasks.len();
                        // #176: a spawn while a scope frame is open registers
                        // the child in the innermost frame, so the scope
                        // joins it even when the spawn happens in a helper
                        // function or lambda called from the scope.
                        let in_scope = if let Some(frame) = self.scope_stack.last_mut() {
                            frame.children.push(id as u64);
                            true
                        } else {
                            false
                        };
                        self.tasks.push(GreenTask {
                            ctx: Some(TaskCtx {
                                stack: args,
                                call_stack: vec![Frame::new(None)],
                                ip: entry,
                                try_stack: Vec::new(),
                                captures: Vec::new(),
                                scope_stack: Vec::new(),
                            }),
                            in_scope,
                            ..GreenTask::default()
                        });
                        self.push(Value::Handle(id as u64));
                    }
                    // Not a null handle: `await` would turn it into a null result.
                    None => return Err(VmError::UnknownFunction(fn_name)),
                }
            }
            YIELD => {
                if self.tasks.is_empty() {
                    // Nothing spawned: no other task to hand control to.
                    #[cfg(not(target_arch = "wasm32"))]
                    std::thread::yield_now();
                } else {
                    self.switch_requested = true;
                }
            }
            AWAIT => {
                let handle = self.pop()?;
                match handle {
                    Value::Handle(id) => {
                        let id = id as usize;
                        match self.tasks.get(id).map(|t| (id, t.done)) {
                            // Already finished: its result right away.
                            Some((id, true)) => {
                                let v = self.tasks[id].result.clone().unwrap_or(Value::Null);
                                self.push(v);
                            }
                            // Still running: block until it finishes; `finish_task`
                            // pushes the result onto this task's stack.
                            Some((id, false)) if id != self.current_task => {
                                self.tasks[self.current_task].waiting_for = Some(id);
                                self.switch_requested = true;
                            }
                            // Awaiting self, or a handle with no live task: nothing
                            // to join — keep the previous behaviour (push null).
                            _ => self.push(Value::Null),
                        }
                    }
                    // Not a handle: `await v` returns `v` itself (JS semantics,
                    // issue #251) — push the awaited value straight back.
                    other => self.push(other),
                }
            }
            // #176: runtime scope frames for `scope { ... }`.
            SCOPE_BEGIN => {
                // Push a frame; `spawn` while it is innermost registers the
                // child in it (dynamic membership — a helper or lambda
                // called from the scope joins it too).
                self.scope_stack.push(crate::vm::ScopeFrame {
                    children: Vec::new(),
                });
            }
            SCOPE_END => self.scope_join(false)?,
            SCOPE_DRAIN => self.scope_join(true)?,
            // HALT in a spawned task ends only that task (owner decision
            // 2026-10-15), like the scheduler; main's HALT ends the program.
            HALT if self.current_task != 0 => {
                let result = self.stack.pop().unwrap_or(Value::Null);
                self.finish_task(result);
            }
            HALT => {
                self.halted = true;
            }
            _ => return Err(VmError::UnknownOpcode(opcode, self.ip)),
        }

        Ok(())
    }

    /// The line-reading capability (`io.read` or `io.read_line`) the
    /// `CAP_CALL` at `ip` invokes, if it is permitted. A denied one must not
    /// pause: it falls through so `dispatch_cap` reports the denial.
    fn awaited_input_cap(&self, ip: usize) -> Option<String> {
        let idx = self.program.code.get(ip + 1..ip + 3)?;
        let idx = u16::from_be_bytes([idx[0], idx[1]]) as usize;
        let cap = self.program.consts.get(idx)?;
        (matches!(cap.as_str(), "io.read" | "io.read_line")
            && self.declared_caps.contains(cap.as_str())
            && self.quotas.cap_allowed(cap))
        .then(|| cap.clone())
    }

    /// `parallel_map` without threads (wasm): the same share-nothing jobs as
    /// the native scheduler, one after another, so the results, the output and
    /// the first error are identical (#175).
    fn parallel_map(&self, args: &[Value]) -> Result<(String, Value), VmError> {
        let jobs = crate::parallel::jobs(args)?;
        let program = crate::parallel::worker_program(&self.program);
        let entry = *self
            .func_entry
            .get(&jobs.function)
            .ok_or_else(|| VmError::UnknownFunction(jobs.function.clone()))?;
        let mut worker = crate::parallel::Worker::new(&jobs);
        let results = (0..jobs.items.len())
            .map(|i| {
                let mut vm = PortableVm::new(program.clone());
                vm.quotas = self.quotas.clone();
                // Items share this VM's deadline, not a fresh one each (#422).
                vm.wall_deadline = self.wall_deadline;
                vm.ip = entry;
                vm.stack = worker.stack(i);
                let result = vm.run();
                worker.check()?;
                let result = result?;
                let value = result.stack.last().cloned().unwrap_or(Value::Null);
                Ok((result.output, crate::parallel::move_out(&value)?))
            })
            .collect();
        let mapped = crate::parallel::collect(results)?;
        // Items share this VM's deadline (#422); also catch one that passed
        // just as the last item finished.
        if let Some(deadline) = self.wall_deadline {
            crate::wall::check(deadline, self.quotas.max_wall_time_ms)?;
        }
        Ok(mapped)
    }

    fn dispatch_cap(&mut self, cap: &str, args: Vec<Value>) -> Result<Option<Value>, VmError> {
        // CRUSH-186: blocking host caps see the run's remaining wall time.
        let limit_ms = self.quotas.max_wall_time_ms;
        let _wall_guard = self.wall_deadline.map(|d| crate::wall::enter(d, limit_ms));
        // Check permission
        crate::scheduler::check_cap_permitted(cap, self.declared_caps.contains(cap), &self.quotas)?;

        // Built-in portable capabilities
        if let Some(spec) = crate::caps::capabilities().get(cap) {
            if let Some(expected) = spec.argc
                && args.len() != expected
            {
                return Err(VmError::CapArity {
                    cap: cap.to_string(),
                    expected,
                    got: args.len(),
                });
            }
            return match cap {
                "io.print" => {
                    let parts: Vec<String> = args.iter().map(value_to_text).collect();
                    let line = crate::io_print::format_io_print_line(&parts);
                    self.out_len += line.len();
                    if self.out_len > self.quotas.max_output {
                        return Err(VmError::OutputQuota(self.quotas.max_output));
                    }
                    self.emit_part(line);
                    Ok(None)
                }
                // stdout's twin on stderr (CRUSH-241).
                "io.eprint" => {
                    let parts: Vec<String> = args.iter().map(value_to_text).collect();
                    let line = crate::io_print::format_io_print_line(&parts);
                    self.out_len += line.len();
                    if self.out_len > self.quotas.max_output {
                        return Err(VmError::OutputQuota(self.quotas.max_output));
                    }
                    self.err_parts.push(line);
                    Ok(None)
                }
                // Like io.print but without the newline (C printf, Rust print!).
                "io.write" => {
                    let text: String = args.iter().map(|a| a.as_text()).collect();
                    self.out_len += text.len();
                    if self.out_len > self.quotas.max_output {
                        return Err(VmError::OutputQuota(self.quotas.max_output));
                    }
                    self.emit_part(text);
                    Ok(None)
                }
                // Issue #636: a barrier — everything emitted before this is
                // already handed to the host; the streaming runners flush
                // per part, so there is nothing left to push here.
                "io.flush" => Ok(None),
                "py.print_sep_end" => {
                    crate::vm::reject_func_print(&args)?;
                    let line = crate::io_print::format_py_print_sep_end(&args);
                    self.out_len += line.len();
                    if self.out_len > self.quotas.max_output {
                        return Err(VmError::OutputQuota(self.quotas.max_output));
                    }
                    self.emit_part(line);
                    Ok(None)
                }
                "py.print" => {
                    crate::vm::reject_func_print(&args)?;
                    let parts: Vec<String> =
                        args.iter().map(crate::io_print::py_value_to_text).collect();
                    let line = crate::io_print::format_py_print_line(&parts);
                    self.out_len += line.len();
                    if self.out_len > self.quotas.max_output {
                        return Err(VmError::OutputQuota(self.quotas.max_output));
                    }
                    self.emit_part(line);
                    Ok(None)
                }
                "math.truediv" => crate::arithmetic::true_div_values(&args[0], &args[1]).map(Some),
                "js.arity" => crate::js_ops::arity(&args[0]).map(Some),
                "js.div" => crate::arithmetic::js_div_values(&args[0], &args[1]).map(Some),
                "js.add" => crate::js_ops::add(&args[0], &args[1]).map(Some),
                "js.truthy" => Ok(Some(crate::js_ops::truthy(&args[0]))),
                "js.loose_eq" => crate::js_ops::loose_eq(&args[0], &args[1]).map(Some),
                "js.strict_eq" => crate::js_ops::strict_eq(&args[0], &args[1]).map(Some),
                "js.length" => crate::js_ops::length(&args[0]).map(Some),
                "js.format" => crate::js_ops::format(&args).map(Some),
                "js.method" => crate::js_ops::method(&args).map(Some),
                "conv.text" => crate::num_text::text_as(&args[0], &args[1]).map(Some),
                "lang.marshal" => crate::marshal::marshal_cap(&args),
                "lang.capture_begin" => {
                    crate::block_capture::begin(&mut self.captures, &args, self.call_stack.len())
                }
                "lang.capture_end" => {
                    crate::block_capture::end(&mut self.captures, &mut self.out_parts)
                }
                "seq.slice" => {
                    crate::seq::slice_values(&args[0], &args[1], &args[2], &args[3]).map(Some)
                }
                "math.power" => crate::arithmetic::power_values(&args[0], &args[1]).map(Some),
                "math.floordiv" => {
                    crate::arithmetic::floor_div_values(&args[0], &args[1]).map(Some)
                }
                "math.floormod" => {
                    crate::arithmetic::floor_mod_values(&args[0], &args[1]).map(Some)
                }
                "io.read" => self
                    .input
                    .read_line()
                    .map(|line| Some(Value::Str(line)))
                    .map_err(|error| VmError::Io(error.to_string())),
                "io.read_line" => self
                    .input
                    .read_line_opt()
                    .map(|line| Some(line.map_or(Value::Null, Value::Str)))
                    .map_err(|error| VmError::Io(error.to_string())),
                "str.concat" => {
                    let s: String = args.iter().map(value_to_text).collect::<Vec<_>>().concat();
                    Ok(Some(Value::Str(s)))
                }
                "str.len" => {
                    let s = value_to_text(&args[0]);
                    Ok(Some(Value::Int(crate::str_len::str_len(&s))))
                }
                "str.contains" => crate::rust_methods::call(cap, &args)
                    .map(Some)
                    .map_err(VmError::Io),
                "str.split" => {
                    // #444: `Display`, as the scheduler VM's `str.split` does.
                    let s = args[0].to_string();
                    let delim = args[1].to_string();
                    let parts: Vec<Value> = if delim.is_empty() {
                        s.chars().map(|c| Value::Str(c.to_string())).collect()
                    } else {
                        s.split(&delim).map(|p| Value::Str(p.to_string())).collect()
                    };
                    Ok(Some(Value::new_array(parts)))
                }
                "str.replace" => crate::rust_methods::call(cap, &args)
                    .map(Some)
                    .map_err(VmError::Io),
                "str.join" => {
                    let delim = value_to_text(&args[1]);
                    match &args[0] {
                        Value::Array(elems) => {
                            let parts: Vec<String> =
                                elems.borrow().iter().map(value_to_text).collect();
                            Ok(Some(Value::Str(parts.join(&delim))))
                        }
                        other => Err(VmError::TypeError {
                            expected: "array",
                            got: other.type_name(),
                        }),
                    }
                }
                "conv.chr" | "str.chr" => {
                    let codepoint = match &args[0] {
                        Value::Int(value) => *value,
                        other => {
                            return Err(VmError::TypeError {
                                expected: "int",
                                got: other.type_name(),
                            });
                        }
                    };
                    let character = u32::try_from(codepoint)
                        .ok()
                        .and_then(char::from_u32)
                        .ok_or(VmError::TypeError {
                            expected: "valid Unicode codepoint",
                            got: "invalid codepoint",
                        })?;
                    Ok(Some(Value::Str(character.to_string())))
                }
                "conv.ord" | "str.ord" => {
                    let text = match &args[0] {
                        Value::Str(value) => value,
                        other => {
                            return Err(VmError::TypeError {
                                expected: "string",
                                got: other.type_name(),
                            });
                        }
                    };
                    let mut chars = text.chars();
                    let character = chars.next().ok_or(VmError::TypeError {
                        expected: "single Unicode character",
                        got: "empty string",
                    })?;
                    if chars.next().is_some() {
                        return Err(VmError::TypeError {
                            expected: "single Unicode character",
                            got: "multi-character string",
                        });
                    }
                    Ok(Some(Value::Int(character as i64)))
                }
                "make_range" => crate::make_range::make_range_values(&args).map(Some),
                "arr_slice" | "append" | "push" | "pop" | "arr_set" | "arr_get" | "has_key"
                | "map_get" => {
                    crate::receiver_builtins::call_cap(cap, &args).map(Some)
                }
                _ => Err(VmError::UnknownCap(cap.to_string())),
            };
        }

        // Privilege check for host-provided capabilities
        if !self.privileged_allowed && crate::caps::is_privileged(cap) {
            return Err(VmError::CapDenied(format!(
                "privileged cap requires elevated grant: {cap}"
            )));
        }

        // Host-provided capabilities
        if let Some(host) = &self.host_caps
            && let Some(handler) = host.get(cap)
        {
            let spec = handler.spec();
            if let Some(expected) = spec.argc
                && args.len() != expected
            {
                return Err(VmError::CapArity {
                    cap: cap.to_string(),
                    expected,
                    got: args.len(),
                });
            }
            // PortableVm intentionally uses the synchronous `call_with_deadline`
            // fallback rather than `HostCap::start_async`: it is single-threaded
            // and runs on targets such as `wasm32-unknown-unknown` without an OS
            // thread-parking scheduler loop. Non-blocking green-thread parking
            // (`start_async` / `WaitState::Cap`) lives in `scheduler.rs`.
            let deadline_ms = crate::wall::remaining_ms_checked(self.quotas.max_wall_time_ms)?;
            // Before the call: one the budget can't cover never runs.
            let fixed = u64::from(handler.cost().fixed);
            crate::host_cost::charge(&mut self.host_steps, self.steps + 1, fixed, &self.quotas)?;
            return match handler.call_with_deadline(args, deadline_ms) {
                // A host cap that returns nothing (`fs.write`, `akg.write`, …) still
                // leaves Null: the compiler only knows the built-ins' arity, so it pops
                // the result of every host call, and `let x = fs.write(..)` stores one
                // (CRUSH-183: these used to end every program with `stack underflow`).
                Ok(v) => Ok(Some(v.unwrap_or(Value::Null))),
                Err(crate::host::HostCapError::Timeout) => Err(VmError::CapTimeout {
                    cap: cap.to_string(),
                    limit_ms: self.quotas.max_wall_time_ms,
                }),
                Err(crate::host::HostCapError::Message(msg)) => Err(VmError::cap_failed(cap, msg)),
                Err(crate::host::HostCapError::TimedOut {
                    timeout_ms,
                    message,
                }) => Err(VmError::cap_timed_out(cap, timeout_ms, message)),
                Err(crate::host::HostCapError::Network { message }) => {
                    Err(VmError::cap_network(cap, message))
                }
                Err(crate::host::HostCapError::Exit(code)) => Err(VmError::Exit(code)),
            };
        }

        Err(VmError::UnknownCap(cap.to_string()))
    }

    /// The string-constant operand of the current instruction.
    fn const_operand(&self) -> Result<String, VmError> {
        let idx = u16::from_be_bytes(
            self.program.code[self.ip + 1..self.ip + 3]
                .try_into()
                .unwrap(),
        ) as usize;
        self.program
            .consts
            .get(idx)
            .cloned()
            .ok_or(VmError::ConstOutOfRange(idx))
    }

    /// COSM K1.4: call `callee` as `CALL_VALUE` calls a function value — its
    /// leading values (the receiver) on top of the arguments already pushed.
    fn call_callee(
        &mut self,
        callee: crate::cosm_rt::Callee,
        next_ip: usize,
    ) -> Result<(), VmError> {
        let entry = self.get_function_entry(&callee.func)?;
        if self.call_stack.len() >= self.quotas.max_call_depth {
            return Err(VmError::CallDepthQuota(self.quotas.max_call_depth));
        }
        for v in callee.leading.into_iter().rev() {
            self.push(v);
        }
        self.call_stack.push(Frame::new(Some(next_ip)));
        self.jump_to(entry);
        Ok(())
    }

    /// COSM K1.4: `v` with every Record whose Kind has a `str`/`repr` hook
    /// printed through it (`None` when nothing has one). The hook runs to
    /// completion in a nested VM over this program, like a `parallel_map`
    /// item; what it prints is kept.
    fn render_hooked(&mut self, v: &Value) -> Result<Option<Value>, VmError> {
        if !self.kinds.has_print_hooks() {
            return Ok(None);
        }
        let mut hook = |f: &str, recv: Value| -> Result<Value, VmError> {
            let entry = self.get_function_entry(f)?;
            let mut vm = PortableVm::new(self.program.clone());
            vm.quotas = self.quotas.clone();
            vm.wall_deadline = self.wall_deadline;
            vm.ip = entry;
            vm.stack = vec![recv];
            // CRUSH-165: the hook's instructions go into this VM's chain, as
            // the scheduler's nested `run_from` records into its run's.
            #[cfg(feature = "transcript")]
            {
                vm.transcript = self.transcript.clone();
            }
            let result = vm.run();
            #[cfg(feature = "transcript")]
            {
                self.transcript = vm.transcript.clone();
            }
            let result = result?;
            if !result.output.is_empty() {
                self.out_len += result.output.len();
                if self.out_len > self.quotas.max_output {
                    return Err(VmError::OutputQuota(self.quotas.max_output));
                }
                self.emit_part(result.output);
            }
            Ok(result.stack.last().cloned().unwrap_or(Value::Null))
        };
        crate::cosm_rt::render_hooked(v, &mut hook)
    }

    /// A member read that may be a getter call (CRUSH-277 S4). `None`:
    /// a getter call was jumped to — its return value lands on the
    /// stack where the read's result belongs.
    fn get_member(
        &mut self,
        target: &Value,
        name: &str,
        strict: bool,
        next_ip: usize,
    ) -> Result<Option<Value>, VmError> {
        match crate::cosm_rt::get_member(target, name, strict)? {
            crate::cosm_rt::MemberRead::Done(v) => Ok(Some(v)),
            crate::cosm_rt::MemberRead::Call(call) => {
                self.call_accessor(call, next_ip, crate::vm::RetValue::Keep)?;
                Ok(None)
            }
        }
    }

    /// A member write that may be a setter call (CRUSH-277 S4). `None`:
    /// a setter call was jumped to — `leave` replaces its return value
    /// on the stack (the write op's result is the record written).
    fn set_member(
        &mut self,
        target: &Value,
        name: &str,
        val: Value,
        next_ip: usize,
        leave: Value,
    ) -> Result<Option<()>, VmError> {
        match crate::cosm_rt::set_member(target, name, val)? {
            crate::cosm_rt::MemberWrite::Done => Ok(Some(())),
            crate::cosm_rt::MemberWrite::Call(call) => {
                self.call_accessor(call, next_ip, crate::vm::RetValue::Replace(leave))?;
                Ok(None)
            }
        }
    }

    /// COSM S4 (CRUSH-277), reworked by the CRUSH-285 review: run a
    /// getter/setter as an ordinary call on this VM's own stack, where
    /// the member op stands — the same frames, step count, call-depth
    /// budget and try handlers as the code around it. (It previously
    /// ran in a nested VM with fresh budgets: a self-reading getter
    /// recursed through native frames until the process aborted, a
    /// getter loop could spend the whole step quota per call, and a
    /// getter's throw bypassed the program's own `try`/`catch`.)
    fn call_accessor(
        &mut self,
        call: crate::cosm_rt::AccessorCall,
        next_ip: usize,
        on_ret: crate::vm::RetValue,
    ) -> Result<(), VmError> {
        let entry = self.get_function_entry(&call.func)?;
        if self.call_stack.len() >= self.quotas.max_call_depth {
            return Err(VmError::CallDepthQuota(self.quotas.max_call_depth));
        }
        for v in call.args.iter().rev() {
            self.push(v.clone());
        }
        let mut frame = Frame::new(Some(next_ip));
        frame.on_ret = on_ret;
        self.call_stack.push(frame);
        self.jump_to(entry);
        Ok(())
    }

    fn get_function_entry(&self, name: &str) -> Result<usize, VmError> {
        self.func_entry
            .get(name)
            .copied()
            .ok_or_else(|| VmError::UnknownFunction(name.to_string()))
    }

    fn push(&mut self, v: Value) {
        self.stack.push(v);
    }

    fn pop(&mut self) -> Result<Value, VmError> {
        self.stack.pop().ok_or(VmError::StackUnderflow)
    }

    fn peek(&self) -> Result<&Value, VmError> {
        self.stack.last().ok_or(VmError::StackUnderflow)
    }

    fn check_step_quota(&self) -> Result<(), VmError> {
        if self.steps() >= self.quotas.max_steps {
            return Err(VmError::StepQuota(self.quotas.max_steps));
        }
        Ok(())
    }

    /// What `cap` charges for the size of the `value` it returned
    /// (CRUSH-800): nothing for a VM built-in, which wins over a host
    /// capability of the same name.
    fn result_cost(&self, cap: &str, value: &Value) -> u64 {
        match self.host_caps.as_ref().and_then(|h| h.get(cap)) {
            Some(handler) if !crate::caps::capabilities().contains_key(cap) => {
                handler.cost().for_result(value)
            }
            _ => 0,
        }
    }

    fn check_stack_quota(&self) -> Result<(), VmError> {
        if self.stack.len() > self.quotas.max_stack {
            return Err(VmError::StackQuota(self.quotas.max_stack));
        }
        Ok(())
    }

    /// Join the innermost runtime scope frame (#176): block until its
    /// children finish, then collect their results (`drain: false`) or
    /// discard them (`drain: true`, unwinding on `throw`/`return`/`break`/
    /// `continue`). Parks on the first unfinished child by jumping to the
    /// current ip without advancing, so the instruction re-runs when woken
    /// (a scope wait pushes nothing on wake).
    fn scope_join(&mut self, drain: bool) -> Result<(), VmError> {
        if self.scope_stack.is_empty() {
            return Err(VmError::Unsupported(
                "scope_end/scope_drain with no live scope frame".to_string(),
            ));
        }
        let children: Vec<u64> = self.scope_stack.last().unwrap().children.clone();
        let unfinished = children.iter().copied().find(|&id| {
            self.tasks
                .get(id as usize)
                .map(|t| !t.done)
                .unwrap_or(false)
        });
        if let Some(child_id) = unfinished {
            let me = self.current_task;
            self.tasks[me].waiting_for = Some(child_id as usize);
            self.tasks[me].waiting_scope = true;
            self.jump_to(self.ip);
            self.switch_requested = true;
            return Ok(());
        }
        // All children done: pop the frame.
        self.scope_stack.pop();
        if drain {
            // Discard results and failures: the in-flight throw/return that
            // is unwinding the scope wins.
            return Ok(());
        }
        // Collect results in spawn order; remember the first undelivered
        // child failure (if any) to throw after joining all children.
        let mut results = Vec::with_capacity(children.len());
        let mut first_err: Option<(VmError, Option<Value>)> = None;
        for &child_id in &children {
            let Some(child) = self.tasks.get_mut(child_id as usize) else {
                results.push(Value::Null);
                continue;
            };
            if first_err.is_none()
                && let Some(e) = child.error.take()
            {
                first_err = Some((e, child.error_value.take()));
            }
            results.push(child.result.clone().unwrap_or(Value::Null));
        }
        match first_err {
            Some((err, thrown)) => {
                // Propagate the child's failure in this task (the scope
                // produces no value on this path). With no handler the run
                // fails with the child's error.
                match crate::vm::deliver_child_error(
                    &mut self.try_stack,
                    &mut self.call_stack,
                    &mut self.stack,
                    &mut self.captures,
                    err,
                    thrown,
                ) {
                    Ok(handler_ip) => self.jump_to(handler_ip),
                    Err((err, thrown)) => {
                        // Carry the original thrown value in the error
                        // path: the caller's capture (an enclosing scope)
                        // takes it from `last_thrown`, set right here.
                        self.last_thrown = thrown;
                        return Err(err);
                    }
                }
            }
            None => self.push(Value::new_array(results)),
        }
        Ok(())
    }

    /// The running task finished with `result`: record it, wake its waiters,
    /// and switch away.
    fn finish_task(&mut self, result: Value) {
        self.finish_task_inner(Some(result), None, None);
    }

    /// The running task died with a catchable fault while registered in a
    /// scope (#176): record the failure for the enclosing scope, wake its
    /// waiters with `Null` (as for any dead task), and switch away. The
    /// scope join throws the first undelivered failure after joining all
    /// children.
    fn finish_task_with_error(&mut self, err: VmError, thrown: Option<Value>) {
        self.finish_task_inner(None, Some(err), thrown);
    }

    /// Mark the running task finished: record `result` (or a captured
    /// `error`), wake its waiters, and switch away.
    fn finish_task_inner(
        &mut self,
        result: Option<Value>,
        error: Option<VmError>,
        error_value: Option<Value>,
    ) {
        let me = self.current_task;
        for (i, t) in self.tasks.iter_mut().enumerate() {
            if i != me && t.waiting_for == Some(me) {
                t.waiting_for = None;
                // #176: a scope join re-runs its instruction and collects
                // the children's results itself — wake it without pushing.
                if !t.waiting_scope
                    && let Some(ctx) = t.ctx.as_mut()
                {
                    ctx.stack.push(result.clone().unwrap_or(Value::Null));
                }
                t.waiting_scope = false;
            }
        }
        let task = &mut self.tasks[me];
        task.done = true;
        task.result = result;
        task.error = error;
        task.error_value = error_value;
        self.switch_requested = true;
    }

    /// Whether task `i` can run: not finished and not blocked.
    fn task_runnable(&self, i: usize) -> bool {
        let t = &self.tasks[i];
        !t.done && t.waiting_for.is_none()
    }

    /// Park the running task (unless it finished) and resume the next runnable
    /// one, round-robin. If nothing is runnable — every task finished or blocked
    /// — the program ends, as in the native scheduler.
    fn switch_task(&mut self) {
        self.slice_remaining = TASK_SLICE;
        let n = self.tasks.len();
        let cur = self.current_task;
        let next = (1..=n)
            .map(|k| (cur + k) % n)
            .find(|&i| self.task_runnable(i));
        // Nothing runnable: the program ends with main's result, as natively.
        let Some(next) = next.or((cur != 0).then_some(0)) else {
            self.halted = true;
            return;
        };
        if !self.task_runnable(next) {
            self.halted = true;
        }
        if next == cur {
            return;
        }
        let parked = TaskCtx {
            stack: std::mem::take(&mut self.stack),
            call_stack: std::mem::take(&mut self.call_stack),
            ip: self.ip,
            try_stack: std::mem::take(&mut self.try_stack),
            captures: std::mem::take(&mut self.captures),
            scope_stack: std::mem::take(&mut self.scope_stack),
        };
        if !self.tasks[cur].done {
            self.tasks[cur].ctx = Some(parked);
        }
        let ctx = self.tasks[next].ctx.take().unwrap_or_default();
        self.stack = ctx.stack;
        self.call_stack = ctx.call_stack;
        self.ip = ctx.ip;
        self.try_stack = ctx.try_stack;
        self.captures = ctx.captures;
        self.scope_stack = ctx.scope_stack;
        self.current_task = next;
    }

    /// One piece of program output: held by an open block capture, if any
    /// (#312), else appended to the output.
    fn emit_part(&mut self, part: String) {
        crate::block_capture::emit(&mut self.captures, &mut self.out_parts, part);
    }

    fn take_result(&self) -> VmResult {
        VmResult {
            output: self.out_parts.concat(),
            stderr: self.err_parts.concat(),
            steps: self.steps(),
            halted: self.halted,
            stack: self.stack.clone(),
            return_value: None,
        }
    }
}

/// Yield types for VM execution.
#[derive(Debug, Clone)]
pub enum VmYield {
    /// VM has finished execution.
    Finished,
    /// VM is waiting for a host capability.
    HostCall {
        capability: String,
        args: Vec<Value>,
    },
    /// VM has hit a breakpoint (for debugging).
    DebugBreak { reason: String },
}

/// A number, or the TypeError scheduler.rs raises with `need_num!`. Without
/// it `to_i64`/`to_f64_p` read a bool or string as 0.
fn need_num(v: Value) -> Result<Value, VmError> {
    if v.is_numeric() {
        Ok(v)
    } else {
        Err(VmError::TypeError {
            expected: "numeric",
            got: v.type_name(),
        })
    }
}

fn to_f64_p(v: &Value) -> f64 {
    match v {
        Value::Int(i) => *i as f64,
        Value::Float(f) => *f,
        _ => 0.0,
    }
}

/// Convert a Value to its text representation (for printing/string operations).
pub fn value_to_text(v: &Value) -> String {
    match v {
        Value::Null => "null".to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => crate::float_text::crush_float_to_text(*f),
        Value::Str(s) => s.clone(),
        Value::Array(a) => {
            let items: Vec<String> = a.borrow().iter().map(value_to_text).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Tuple(t) => {
            let items: Vec<String> = t.iter().map(value_to_text).collect();
            format!("({})", items.join(", "))
        }
        Value::List(l) => {
            let items: Vec<String> = l.borrow().iter().map(value_to_text).collect();
            format!("List[{}]", items.join(", "))
        }
        Value::Vector(v) => {
            let items: Vec<String> = v.borrow().iter().map(value_to_text).collect();
            format!("Vector[{}]", items.join(", "))
        }
        Value::Set(s) => {
            let items: Vec<String> = s.borrow().iter().map(value_to_text).collect();
            format!("Set{{{}}}", items.join(", "))
        }
        Value::Map(m) => {
            let items: Vec<String> = m
                .borrow()
                .iter()
                .map(|(k, v)| format!("{}: {}", k, value_to_text(v)))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
        Value::Error(e) => format!("error({})", e),
        Value::Bytes(b) => format!("<{} bytes>", b.len()),
        Value::Handle(id) => format!("<handle {}>", id),
        Value::Foreign(id) => format!("<foreign {}>", id),
        Value::Func(func) => format!("<fn {}>", func.display_name()),
        Value::Cell(_) => "<cell>".to_string(),
        // Crush's struct print: the map the struct used to be.
        Value::Record(r) => {
            let items: Vec<String> = r
                .fields()
                .iter()
                .map(|(k, v)| format!("{}: {}", k, value_to_text(v)))
                .collect();
            format!("{{{}}}", items.join(", "))
        }
        Value::Kind(k) => format!("<kind {}>", k.name()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembler::assemble;

    #[test]
    fn test_portable_vm_basic() {
        let source = r#"
            .func main
            PUSH_STR "hello"
            CAP_CALL "io.print" 1
            HALT
        "#;
        let program = assemble(source, Some(&["io.print"]), Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run().unwrap();
        assert_eq!(result.output, "hello\n");
        assert!(result.halted);
    }

    #[test]
    fn test_portable_vm_arithmetic() {
        let source = r#"
            .func main
            PUSH 10
            PUSH 5
            ADD
            CAP_CALL "io.print" 1
            HALT
        "#;
        let program = assemble(source, Some(&["io.print"]), Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run().unwrap();
        assert_eq!(result.output, "15\n");
    }

    #[test]
    fn test_portable_vm_eq_cross_type_int_float() {
        // CRUSHVM-EQ-1: portable_vm shares crate::vm::Value's PartialEq
        // with the scheduler, so `2 == 2.0` must also be `true` here.
        let source = r#"
            .func main
            PUSH 2
            PUSH_F64 2.0
            EQ
            CAP_CALL "io.print" 1
            HALT
        "#;
        let program = assemble(source, Some(&["io.print"]), Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run().unwrap();
        assert_eq!(result.output, "true\n");
    }

    #[test]
    fn test_portable_vm_ne_cross_type_int_float() {
        let source = r#"
            .func main
            PUSH 2
            PUSH_F64 2.1
            NE
            CAP_CALL "io.print" 1
            HALT
        "#;
        let program = assemble(source, Some(&["io.print"]), Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run().unwrap();
        assert_eq!(result.output, "true\n");
    }

    #[test]
    fn test_portable_vm_function_call() {
        let source = r#"
            .func add
            ADD
            RET
            .func main
            PUSH 10
            PUSH 5
            CALL add
            CAP_CALL "io.print" 1
            HALT
        "#;
        let program = assemble(source, Some(&["io.print"]), Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run();
        match result {
            Ok(r) => {
                assert_eq!(r.output, "15\n");
            }
            Err(e) => {
                eprintln!("VM Error: {:?}", e);
                panic!("VM Error: {:?}", e);
            }
        }
    }

    #[test]
    fn test_portable_vm_spawn_with_args() {
        let source = r#"
            .func main
            PUSH 99
            PUSH_STR "double"
            SPAWN 1
            AWAIT
            HALT
            .func double
            PUSH 2
            MUL
            RET
        "#;
        let program = assemble(source, None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run().unwrap();
        assert_eq!(result.stack, vec![Value::Int(198)]);
    }

    #[test]
    fn test_portable_vm_array() {
        let source = r#"
            .func main
            PUSH 1
            PUSH 2
            PUSH 3
            NEW_ARRAY 3
            ARR_LEN
            CAP_CALL "io.print" 1
            HALT
        "#;
        let program = assemble(source, Some(&["io.print"]), Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run().unwrap();
        assert_eq!(result.output, "3\n");
    }

    #[test]
    fn test_portable_arr_len_string() {
        // CRUSH-114 / #632 parity: len() accepts strings (character length,
        // shared via crate::str_len) — mirrors arr_len_accepts_strings.
        let program = assemble("PUSH_STR \"abc\"\nARR_LEN\nHALT", None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run().unwrap();
        assert_eq!(result.stack, vec![Value::Int(3)]);
        let program = assemble("PUSH_STR \"héllo\"\nARR_LEN\nHALT", None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run().unwrap();
        assert_eq!(result.stack, vec![Value::Int(5)]);
    }

    // ── parity tests (mirror canonical src/tests.rs for these opcodes) ─────
    //
    // The canonical VM in `src/tests.rs` exercises each operand/type via
    // `run_src(<source>) -> VmResult`. These parity tests do the same shape
    // against `PortableVm` to lock the implementations in lockstep. Naming
    // uses a `test_portable_` prefix so they cannot collide with the canonical
    // `mod tests` once both run in the same `cargo test --workspace` build.
    //
    // EXEC_LANG parity is verified by `test_portable_exec_lang_partial_binding`
    // below — the pop-on-name pattern used here matches the canonical
    // green-thread scheduler (scheduler.rs EXEC_LANG arm). Both VMs now
    // produce identical subprocess env-var sets on any EXEC_LANG-shaped
    // program, including the partial-binding case (var_count > name_count).

    #[test]
    fn test_portable_push_bool() {
        // PUSH_BOOL operand is i64 (0/1); map to bool value via `v != 0`.
        let program = assemble("PUSH_BOOL 1\nHALT", None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let r = vm.run().unwrap();
        assert_eq!(r.stack, vec![Value::Bool(true)]);

        let program = assemble("PUSH_BOOL 0\nHALT", None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let r = vm.run().unwrap();
        assert_eq!(r.stack, vec![Value::Bool(false)]);
    }

    #[test]
    fn test_portable_new_obj_creates_empty_map() {
        let program = assemble("NEW_OBJ\nHALT", None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let r = vm.run().unwrap();
        assert_eq!(r.stack.len(), 1);
        assert!(matches!(r.stack[0], Value::Map(_)));
    }

    #[test]
    fn test_portable_set_field_and_get_field() {
        let source = r#"NEW_OBJ
DUP
PUSH_STR "hello"
SET_FIELD "greeting"
GET_FIELD "greeting"
HALT"#;
        let program = assemble(source, None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let r = vm.run().unwrap();
        assert_eq!(r.stack.len(), 2);
        assert!(matches!(r.stack[0], Value::Map(_)));
        assert_eq!(r.stack[1], Value::Str("hello".to_string()));
    }

    #[test]
    fn test_portable_get_field_missing_returns_null() {
        let program = assemble(
            r#"NEW_OBJ
GET_FIELD "missing"
HALT"#,
            None,
            Some("test"),
        )
        .unwrap();
        let mut vm = PortableVm::new(program);
        let r = vm.run().unwrap();
        assert_eq!(r.stack, vec![Value::Null]);
    }

    #[test]
    fn test_portable_map_type_name() {
        // Mirrors canonical `tests.rs::map_type_name` (the `Value::type_name`
        // method is `pub(crate)` on `crush_vm::vm::Value`, so the test — in the
        // same crate — can call it directly).
        let program = assemble("NEW_OBJ\nHALT", None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let r = vm.run().unwrap();
        assert!(matches!(r.stack[0], Value::Map(_)));
        assert_eq!(r.stack[0].type_name(), "map");
    }

    #[test]
    fn test_portable_throw_basic() {
        // Uncaught THROW (no enter_try on the stack) must produce an error.
        let program = assemble(
            r#"PUSH_STR "oops"
THROW
HALT"#,
            None,
            Some("test"),
        )
        .unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run();
        assert!(result.is_err(), "expected uncaught THROW to error");
    }

    #[test]
    fn test_portable_enter_try_and_exit_try_no_error() {
        // try { push 1 } catch { push 2 }
        // No throw occurs; EXIT_TRY should pop the handler and fall through
        // to `done:`. Stack must equal `[1]`.
        let source = r#"ENTER_TRY handler
PUSH 1
EXIT_TRY
JMP done
handler:
PUSH 2
done:
HALT"#;
        let program = assemble(source, None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let r = vm.run().unwrap();
        assert_eq!(r.stack, vec![Value::Int(1)]);
    }

    #[test]
    fn test_portable_try_catch_catches_throw() {
        // try { throw "err" } catch { pop error, push 99 }
        // After THROW the error value is pushed onto the stack and the ip
        // jumps to handler:. Catch handler pops the error and pushes 99.
        let source = r#"ENTER_TRY handler
PUSH_STR "err"
THROW
EXIT_TRY
JMP done
handler:
POP
PUSH 99
done:
HALT"#;
        let program = assemble(source, None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let r = vm.run().unwrap();
        assert_eq!(r.stack, vec![Value::Int(99)]);
    }

    #[test]
    fn test_portable_throw_error_value_on_stack_in_handler() {
        // try { throw "msg" } catch { the error value is already on stack }
        // The handler exits with HALT, leaving "msg" on the stack.
        let source = r#"ENTER_TRY handler
PUSH_STR "msg"
THROW
EXIT_TRY
JMP done
handler:
HALT
done:
HALT"#;
        let program = assemble(source, None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let r = vm.run().unwrap();
        assert_eq!(r.stack, vec![Value::Str("msg".to_string())]);
    }

    #[test]
    fn test_portable_a_fault_inside_try_is_caught_as_an_error_value() {
        // CRUSH-369: try { 1/0 } catch { } — the DivByZero fault unwinds to
        // the handler as a caught Value::Error carrying the fault's message,
        // and execution resumes at the handler, exactly like a THROW would.
        let source = r#"ENTER_TRY handler
PUSH 1
PUSH 0
DIV
EXIT_TRY
JMP done
handler:
HALT
done:
HALT"#;
        let program = assemble(source, None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let r = vm.run().unwrap();
        assert_eq!(r.stack, vec![Value::Error("division by zero".to_string())]);
    }

    #[test]
    fn test_portable_a_fault_without_try_still_aborts() {
        let program = assemble("PUSH 1\nPUSH 0\nDIV\nHALT", None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run();
        assert!(matches!(result, Err(VmError::DivByZero)), "{result:?}");
    }

    #[test]
    fn test_portable_a_fault_in_a_callee_unwinds_to_the_callers_try() {
        let source = r#".func main
    ENTER_TRY handler
    PUSH 0
    CALL boom
    EXIT_TRY
    JMP done
handler:
    HALT
done:
    HALT
.func boom
    PUSH 1
    PUSH 0
    DIV
    RET"#;
        let program = assemble(source, None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let r = vm.run().unwrap();
        assert_eq!(r.stack, vec![Value::Error("division by zero".to_string())]);
    }

    #[test]
    fn test_portable_call_depth_quota_is_not_catchable() {
        // Quotas stay fatal (CRUSH-369): infinite recursion inside try still
        // ends the run with the quota error.
        let source = r#".func main
    ENTER_TRY handler
    PUSH 0
    CALL recurse
    EXIT_TRY
    JMP done
handler:
    POP
    PUSH 99
done:
    HALT
.func recurse
    PUSH 1
    CALL recurse
    RET"#;
        let program = assemble(source, None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run();
        assert!(
            matches!(result, Err(VmError::CallDepthQuota(_))),
            "{result:?}"
        );
    }

    #[test]
    fn test_portable_arr_push_and_arr_pop() {
        // Build [1, 2] using ARR_PUSH: each push leaves the array on the
        // stack (DUP-first). Final array on the stack should hold [1,2].
        let source = r#"NEW_ARRAY 0
    DUP
    PUSH 1
    ARR_PUSH
    DUP
    PUSH 2
    ARR_PUSH
    HALT"#;
        let program = assemble(source, None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let r = vm.run().unwrap();
        let last = r.stack.last().expect("should have a value");
        match last {
            Value::Array(arr) => {
                let borrowed = arr.borrow();
                assert_eq!(borrowed.len(), 2);
                assert_eq!(borrowed[0], Value::Int(1));
                assert_eq!(borrowed[1], Value::Int(2));
            }
            other => panic!("expected array, got {other:?}"),
        }
    }

    #[test]
    fn test_portable_arr_pop_removes_last() {
        // Build [1, 2, 3], pop once (yields 3 + [1,2]), pop once more
        // (yields 2 + [1]). Stack top is 2; second-to-top is [1].
        let source = r#"NEW_ARRAY 0
    DUP
    PUSH 1
    ARR_PUSH
    DUP
    PUSH 2
    ARR_PUSH
    DUP
    PUSH 3
    ARR_PUSH
    ARR_POP
    POP
    ARR_POP
    HALT"#;
        let program = assemble(source, None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let r = vm.run().unwrap();
        let len = r.stack.len();
        assert!(len >= 2, "expected at least 2 values, got {len}");
        match &r.stack[len - 1] {
            Value::Int(v) => assert_eq!(*v, 2),
            other => panic!("expected Int(2), got {other:?}"),
        }
        match &r.stack[len - 2] {
            Value::Array(arr) => {
                let borrowed = arr.borrow();
                assert_eq!(borrowed.len(), 1);
                assert_eq!(borrowed[0], Value::Int(1));
            }
            other => panic!("expected Array([1]), got {other:?}"),
        }
    }
    /// CRUSH-226: `EXEC_LANG` passes the declared-caps and `allowed_caps`
    /// checks like every `CAP_CALL` (mirrors scheduler.rs's
    /// `exec_lang_permission_tests`). Denied before any spawn.
    fn portable_python_block(declared: &[&str], quotas: Quotas) -> PortableVm {
        let spec = serde_json::json!({"lang": "python", "code": "print(1)", "var_count": 0});
        let src = format!(
            "EXEC_LANG \"{}\"\nHALT",
            spec.to_string().replace('"', "\\\"")
        );
        let mut vm = PortableVm::new(assemble(&src, Some(declared), Some("test")).unwrap());
        let mut caps = crate::HostCaps::new();
        caps.grant_polyglot(&["python"]);
        vm.set_host_caps(caps);
        vm.set_quotas(quotas);
        vm
    }

    #[test]
    fn test_portable_exec_lang_respects_allowed_caps() {
        let quotas = Quotas {
            allowed_caps: Some(vec!["io.print".into()]),
            ..Quotas::default()
        };
        let mut vm = portable_python_block(&["polyglot.python"], quotas);
        match vm.run() {
            Err(VmError::CapDenied(cap)) => assert_eq!(cap, "polyglot.python"),
            other => panic!("expected CapDenied(polyglot.python), got {other:?}"),
        }
    }

    #[test]
    fn test_portable_exec_lang_requires_declared_gate() {
        let mut vm = portable_python_block(&[], Quotas::default());
        match vm.run() {
            Err(VmError::CapNotDeclared(cap)) => assert_eq!(cap, "polyglot.python"),
            other => panic!("expected CapNotDeclared(polyglot.python), got {other:?}"),
        }
    }

    #[test]
    fn test_portable_exec_lang_partial_binding() {
        // EXEC_LANG with var_count=3 but only var_0 is named.
        // Pop-on-name should pop 1 value (for var_0); unconditional pop would
        // pop 3 and crash with StackUnderflow.
        let spec = serde_json::json!({
            "lang": "bash",
            "code": "echo -n $FOO",
            "var_count": 3,
            "var_0": "FOO",
        });
        let src = format!(
            "PUSH_STR \"hello\"\nEXEC_LANG \"{}\"\nHALT",
            spec.to_string().replace('"', "\\\"")
        );
        let program = assemble(&src, Some(&["polyglot.bash"]), Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let mut caps = crate::HostCaps::new();
        caps.grant_polyglot(&["bash"]);
        vm.set_host_caps(caps);
        let result = vm.run().unwrap();
        assert_eq!(result.output, "hello");
        assert!(result.halted);
    }

    #[test]
    fn test_portable_exec_lang_all_named() {
        // Common path: var_count == number of named slots (k == N).
        let spec = serde_json::json!({
            "lang": "bash",
            "code": "echo -n ${X}${Y}",
            "var_count": 2,
            "var_0": "X",
            "var_1": "Y",
        });
        let src = format!(
            "PUSH_STR \"ab\"\nPUSH_STR \"AB\"\nEXEC_LANG \"{}\"\nHALT",
            spec.to_string().replace('"', "\\\"")
        );
        let program = assemble(&src, Some(&["polyglot.bash"]), Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let mut caps = crate::HostCaps::new();
        caps.grant_polyglot(&["bash"]);
        vm.set_host_caps(caps);
        let result = vm.run().unwrap();
        assert_eq!(result.output, "abAB");
        assert!(result.halted);
    }

    // CRUSH-18 regression: before this fix, EVERY non-zero EXEC_LANG exit —
    // a real guest exception, not just a missing capability — was folded
    // into `VmError::UnknownCap`, the same variant used for "the
    // capability doesn't exist"/"the capability wasn't granted". A guest
    // failure must surface as its own `VmError::LangRuntimeError`,
    // carrying the `.crush`-source line of the `@lang { ... }` block
    // (from the compiler's `crush_line` spec field).
    #[test]
    fn test_portable_conv_chr_ord_round_trip_unicode() {
        let program = assemble(
            "PUSH 233\nCAP_CALL \"conv.chr\" 1\nCAP_CALL \"conv.ord\" 1\nHALT",
            Some(&["conv.chr", "conv.ord"]),
            Some("test"),
        )
        .unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run().unwrap();
        assert_eq!(result.stack, vec![Value::Int(233)]);

        let program = assemble(
            "PUSH 128512\nCAP_CALL \"conv.chr\" 1\nCAP_CALL \"conv.ord\" 1\nHALT",
            Some(&["conv.chr", "conv.ord"]),
            Some("test"),
        )
        .unwrap();
        let mut vm = PortableVm::new(program);
        let result = vm.run().unwrap();
        assert_eq!(result.stack, vec![Value::Int(128512)]);
    }

    #[test]
    fn test_portable_conv_chr_ord_reject_invalid_values() {
        for source in [
            "PUSH -1\nCAP_CALL \"conv.chr\" 1\nHALT",
            "PUSH 55296\nCAP_CALL \"conv.chr\" 1\nHALT",
            "PUSH 1114112\nCAP_CALL \"conv.chr\" 1\nHALT",
            "PUSH_STR \"\"\nCAP_CALL \"conv.ord\" 1\nHALT",
            "PUSH_STR \"ab\"\nCAP_CALL \"conv.ord\" 1\nHALT",
        ] {
            let program = assemble(source, Some(&["conv.chr", "conv.ord"]), Some("test")).unwrap();
            let mut vm = PortableVm::new(program);
            assert!(vm.run().is_err(), "expected rejection: {source}");
        }
    }

    #[test]
    fn test_portable_exec_lang_guest_failure_maps_to_lang_runtime_error_not_unknown_cap() {
        let spec = serde_json::json!({
            "lang": "bash",
            "code": "echo -n 'boom' >&2; exit 1",
            "var_count": 0,
            "crush_line": 7,
        });
        let src = format!(
            "EXEC_LANG \"{}\"\nHALT",
            spec.to_string().replace('"', "\\\"")
        );
        let program = assemble(&src, Some(&["polyglot.bash"]), Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        let mut caps = crate::HostCaps::new();
        caps.grant_polyglot(&["bash"]);
        vm.set_host_caps(caps);
        match vm.run() {
            Err(VmError::LangRuntimeError {
                lang,
                message,
                crush_line,
                ..
            }) => {
                assert_eq!(lang, "bash");
                assert!(
                    message.contains("boom"),
                    "message should carry the guest's stderr, got: {message}"
                );
                assert_eq!(crush_line, Some(7), "should surface the .crush-source line");
            }
            other => panic!("expected VmError::LangRuntimeError, got {other:?}"),
        }
    }

    const READ_TWICE: &str = "PUSH_STR \"name?\"\nCAP_CALL \"io.print\" 1\nCAP_CALL \"io.read\" 0\nCAP_CALL \"io.print\" 1\nCAP_CALL \"io.read\" 0\nCAP_CALL \"io.print\" 1\nHALT";

    /// Step until the VM yields or halts.
    fn step_until_pause(vm: &mut PortableVm) -> Result<Option<VmYield>, VmError> {
        while !vm.is_halted() {
            if let Some(y) = vm.step()? {
                return Ok(Some(y));
            }
        }
        Ok(None)
    }

    fn read_twice_vm() -> PortableVm {
        let program = assemble(READ_TWICE, Some(&["io.print", "io.read"]), Some("test")).unwrap();
        PortableVm::new(program)
    }

    #[test]
    fn test_portable_io_read_supplied_input_then_eof() {
        let mut vm = read_twice_vm();
        vm.set_input(crate::io_read::InputSource::supplied("alice\r\n"));
        let result = vm.run().unwrap();
        assert!(result.halted);
        // Second read ran past the supplied text: EOF is "".
        assert_eq!(result.output, "name?\nalice\n\n");
    }

    const READ_LINE_THRICE: &str = "CAP_CALL \"io.read_line\" 0\nCAP_CALL \"io.print\" 1\nCAP_CALL \"io.read_line\" 0\nCAP_CALL \"io.print\" 1\nCAP_CALL \"io.read_line\" 0\nCAP_CALL \"io.print\" 1\nHALT";

    /// CRUSH-239: `io.read_line` returns "" for a blank line and null only at EOF.
    #[test]
    fn test_portable_io_read_line_blank_line_vs_eof() {
        let program = assemble(
            READ_LINE_THRICE,
            Some(&["io.print", "io.read_line"]),
            Some("test"),
        )
        .unwrap();
        let mut vm = PortableVm::new(program);
        vm.set_input(crate::io_read::InputSource::supplied("\nx\n"));
        let result = vm.run().unwrap();
        assert!(result.halted);
        assert_eq!(result.output, "\nx\nnull\n");
    }

    #[test]
    fn test_portable_io_read_line_interactive_pauses_and_eofs_as_null() {
        let program = assemble(
            READ_LINE_THRICE,
            Some(&["io.print", "io.read_line"]),
            Some("test"),
        )
        .unwrap();
        let mut vm = PortableVm::new(program);
        vm.set_input(crate::io_read::InputSource::interactive());
        let y = step_until_pause(&mut vm).unwrap();
        assert!(
            matches!(&y, Some(VmYield::HostCall { capability, .. }) if capability == "io.read_line"),
            "expected an io.read_line pause, got {y:?}"
        );
        vm.provide_input("").unwrap();
        vm.close_input();
        assert!(step_until_pause(&mut vm).unwrap().is_none());
        assert_eq!(vm.take_result().output, "\nnull\nnull\n");
    }

    #[test]
    fn test_portable_io_read_interactive_pauses_and_resumes() {
        let mut vm = read_twice_vm();
        vm.set_input(crate::io_read::InputSource::interactive());

        let y = step_until_pause(&mut vm).unwrap();
        assert!(
            matches!(&y, Some(VmYield::HostCall { capability, args }) if capability == "io.read" && args.is_empty()),
            "expected an io.read pause, got {y:?}"
        );
        assert_eq!(vm.take_output(), "name?\n");
        let (ip, steps) = (vm.current_ip(), vm.steps());

        // Without input the VM stays paused on the same instruction.
        assert!(matches!(vm.step().unwrap(), Some(VmYield::HostCall { .. })));
        assert_eq!((vm.current_ip(), vm.steps()), (ip, steps));

        vm.provide_input("alice").unwrap();
        let y = step_until_pause(&mut vm).unwrap();
        assert!(matches!(y, Some(VmYield::HostCall { .. })));
        assert_eq!(vm.take_output(), "alice\n");
        assert_eq!(vm.take_output(), "");

        // EOF after close: the pending read returns "" and the program finishes.
        vm.close_input();
        assert!(step_until_pause(&mut vm).unwrap().is_none());
        assert!(vm.is_halted());
        assert_eq!(vm.take_output(), "\n");
        assert_eq!(vm.take_result().output, "name?\nalice\n\n");
    }

    #[test]
    fn test_portable_io_read_interactive_does_not_pause_when_undeclared() {
        let program = assemble("CAP_CALL \"io.read\" 0\nHALT", None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        vm.set_input(crate::io_read::InputSource::interactive());
        assert!(matches!(vm.step(), Err(VmError::CapNotDeclared(cap)) if cap == "io.read"));
    }

    // #94: a jump that lands on the instruction it came from used to look
    // like "no jump" and fall through to the next instruction.
    #[test]
    fn test_portable_recursive_tail_call_returns_through_same_ret() {
        // The inner `f` returns to `done`, the very `RET` it is executing.
        let source = r#"
            .func main
            PUSH 1
            CALL f
            PUSH 7
            CAP_CALL "io.print" 1
            HALT
            .func f
            JZ done
            PUSH 0
            CALL f
            done:
            RET
        "#;
        let program = assemble(source, Some(&["io.print"]), Some("test")).unwrap();
        let expected = crate::vm::run(&program, &Quotas::default()).unwrap();
        let result = PortableVm::new(program).run().unwrap();
        assert_eq!(result.output, "7\n");
        assert_eq!(
            (result.output, result.stack, result.steps),
            (expected.output, expected.stack, expected.steps)
        );
    }

    #[test]
    fn test_portable_self_jump_loops_until_step_quota() {
        let program = assemble("loop:\nJMP loop\nPUSH 1\nHALT", None, Some("test")).unwrap();
        let mut vm = PortableVm::new(program);
        vm.set_quotas(Quotas {
            max_steps: 10,
            ..Default::default()
        });
        assert!(
            matches!(vm.run(), Err(VmError::StepQuota(_))),
            "fell through the self-jump"
        );
        assert_eq!(vm.current_ip(), 0);
    }
}
