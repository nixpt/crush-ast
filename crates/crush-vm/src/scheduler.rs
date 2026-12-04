//! Green-thread scheduler for the CVM1 interpreter.
//!
//! Runs multiple green threads cooperatively, round-robin, SLICE_SIZE
//! instructions at a time.  SPAWN creates a new green thread, AWAIT parks
//! the caller until the target finishes, YIELD gives up the remaining slice.
//!
//! The Program is shared (read-only) across all green threads — each thread
//! owns its own ip + stack + call_stack + try_stack.

use std::collections::HashMap;

use crate::bytecode::{self, *};
use crate::caps::capabilities;
use crate::host::HostCaps;
use crate::vm::{Frame, GreenThread, LangFailurePhase, Quotas, Value, VmError, VmResult, WaitState};

const SLICE_SIZE: usize = 50;

/// Marks the line in a polyglot block's stdout that carries its marshaled
/// return value, as JSON, so it can be told apart from the block's own
/// ordinary prints (which must still flow through untouched — stdout is a
/// shared channel, and the two must never be conflated). NUL bytes can't
/// appear in ordinary program output, so this cannot collide by accident.
pub const CRUSH_RESULT_SENTINEL: &str = "\u{0}CRUSH_RESULT\u{0}";

/// Does `@lang`'s guest source get a marshaling rewrite spliced into it by
/// `crush_lang_sdk::compile`, and therefore expect JSON on the way in?
///
/// Only Python and JavaScript have one. A bash block reads `$FOO` raw, so
/// JSON-encoding its inputs would hand it `"hello"` — quotes and all — where
/// it used to see `hello` (CRUSH-68 regression, caught by the portable-VM
/// bash tests). Keep this list in step with `prepare_stmts`' match arm.
pub(crate) fn lang_expects_json_env(lang: &str) -> bool {
    matches!(canonical_lang(lang), Some("python") | Some("javascript"))
}

/// Encode a Crush [`Value`] for `EXEC_LANG` env-var inject (CRUSH-68).
///
/// Guest rewrites (`rewrite_python_marshaling`, `rewrite_javascript_marshaling`)
/// do `json.loads` / `JSON.parse` on these strings. Display/`as_text` is
/// **not** a substitute — it only accidentally works for ints/bools.
/// Languages with no rewrite keep the Display form via `as_text`.
pub(crate) fn value_to_polyglot_env(lang: &str, val: &Value) -> Result<String, VmError> {
    if !lang_expects_json_env(lang) {
        return Ok(val.as_text());
    }
    serde_json::to_string(val).map_err(|_| VmError::TypeError {
        expected: "JSON-serializable polyglot value",
        got: val.type_name(),
    })
}

/// Map an `@<lang>` polyglot block tag to the interpreter binary and the
/// flag it uses to execute a code string (this is NOT uniform across
/// languages — e.g. Node's `-c` means "check syntax only", not "execute";
/// `-e` is Node's equivalent of Python's `-c`). Returns `None` for
/// languages with no registered executor — callers must surface that as a
/// loud error, never a silent no-op (an unknown/misspelled language should
/// fail the same way whether or not one happens to exist on PATH under its
/// bare tag name).
/// Canonical capability-name suffix for a @lang tag: `python`/`py`/`python3` all map to the
/// single grant `polyglot.python`. This is what a host must grant to allow that language.
pub(crate) fn canonical_lang(lang: &str) -> Option<&'static str> {
    match lang {
        "python" | "python3" | "py" => Some("python"),
        "javascript" | "js" | "es6" | "ecmascript" | "node" => Some("javascript"),
        "bash" | "sh" => Some("bash"),
        _ => None,
    }
}

/// The `polyglot.<lang>` grant an `@lang` block needs: the canonical name
/// for a known tag, the raw tag otherwise. Both VM backends gate on it, and
/// [`crate::capabilities_used`] reports it, and the compiler declares it in
/// the manifest of any program containing that block.
pub fn polyglot_gate_name(lang: &str) -> String {
    match canonical_lang(lang) {
        Some(c) => format!("polyglot.{c}"),
        None => format!("polyglot.{lang}"),
    }
}

/// The two permission checks every capability use passes before it reaches
/// the host-caps registry: the program declared `cap` in its manifest
/// (`CapNotDeclared` otherwise), and the embedder's `Quotas::allowed_caps`
/// allowlist, when set, names it (`CapDenied` otherwise). SHARED by
/// `dispatch_cap` and the `EXEC_LANG` arm of both engines (CRUSH-226: the
/// polyglot gate used to skip both checks).
pub(crate) fn check_cap_permitted(
    cap: &str,
    declared: bool,
    quotas: &Quotas,
) -> Result<(), VmError> {
    if !declared {
        return Err(VmError::CapNotDeclared(cap.to_string()));
    }
    if !quotas.cap_allowed(cap) {
        return Err(VmError::CapDenied(cap.to_string()));
    }
    Ok(())
}

/// The @lang → (binary, exec-flag) allowlist. SHARED with portable_vm so the two backends can
/// never drift on which languages run or how (found drifting by crush-diff: portable used the raw
/// tag `javascript` with `-c`, scheduler mapped it to `node -e`). Public so host tooling
/// (`crush doctor`) checks for exactly the binaries `EXEC_LANG` will spawn.
pub fn resolve_lang_binary(lang: &str) -> Option<(&'static str, &'static str)> {
    match lang {
        "python" | "python3" | "py" => Some(("python3", "-c")),
        "javascript" | "js" | "es6" | "ecmascript" | "node" => Some(("node", "-e")),
        "bash" | "sh" => Some(("bash", "-c")),
        _ => None,
    }
}

/// Build a `VmError::LangRuntimeError` for an `EXEC_LANG` guest failure
/// (non-zero subprocess exit). SHARED between scheduler.rs and
/// portable_vm.rs so the two backends can't drift on how a guest exception
/// is classified — before CRUSH-18 both independently misclassified this
/// as `VmError::UnknownCap`, the same variant used for actual
/// capability-grant failures.
pub(crate) fn lang_runtime_error(lang: &str, stderr: &[u8], crush_line: Option<u32>) -> VmError {
    let guest_message = String::from_utf8_lossy(stderr).trim().to_string();
    let message = match crush_line {
        Some(l) => format!("(at .crush line {l}) {guest_message}"),
        None => guest_message,
    };
    VmError::LangRuntimeError {
        lang: lang.to_string(),
        message,
        crush_line,
        phase: LangFailurePhase::GuestException,
    }
}

/// Build a `VmError::LangRuntimeError` for a CRUSH-20 sandboxed-provisioning
/// failure (dependency resolve/fetch failed, or the sandboxed command itself
/// could not be built/spawned) — distinct from [`lang_runtime_error`]'s guest
/// exception: the guest program never got a chance to run at all here.
#[cfg_attr(not(feature = "sandboxed-polyglot"), expect(dead_code))]
pub(crate) fn sandbox_setup_error(
    lang: &str,
    message: impl Into<String>,
    crush_line: Option<u32>,
) -> VmError {
    VmError::LangRuntimeError {
        lang: lang.to_string(),
        message: message.into(),
        crush_line,
        phase: LangFailurePhase::SandboxSetup,
    }
}

/// Outcome of a wall-clock-bounded subprocess run.
pub(crate) enum CommandOutcome {
    Output(std::process::Output),
    TimedOut,
}

/// Run `cmd` to completion, but kill it and return `TimedOut` if it hasn't
/// exited within `limit_ms`. SHARED with portable_vm — both backends spawn
/// the same kind of polyglot subprocess and need the same bound.
///
/// `Child::wait_with_output()` alone has no timeout, and `Command::output()`
/// (what both `EXEC_LANG` handlers used before this) blocks unboundedly —
/// a hung `python3 -c` (or, eventually, a stalled network fetch inside a
/// bucket-sandboxed capability) would hang the whole interpreter with
/// nothing to stop it. Fixed by spawning, moving each pipe onto its own
/// reader thread immediately (so a chatty child can't deadlock by filling
/// an undrained pipe buffer while we poll), and polling `try_wait()` in
/// this thread against a deadline. `child` itself is never moved out of
/// this function, so it can still be killed here on timeout — only the
/// pipe handles (`ChildStdout`/`ChildStderr`, plain `Send` OS handles, not
/// `Value`) cross the thread boundary.
pub(crate) fn run_with_wall_clock_limit(
    mut cmd: std::process::Command,
    limit_ms: u64,
) -> std::io::Result<CommandOutcome> {
    use std::io::Read;
    use std::process::Stdio;

    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    // Put the child in its own new process group (unix only — see the
    // `libc` dependency comment in Cargo.toml). Killing a single tracked
    // PID is not enough: `bash -c "sleep 30"` forks `sleep` as bash's own
    // child, which inherits bash's stdout/stderr pipe write-ends. Kill
    // bash alone and `sleep` keeps running, still holding those fds open —
    // the reader threads below never see EOF until `sleep` exits on its
    // own, defeating the whole timeout. A process group lets us kill the
    // entire subtree at once.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.spawn()?;

    let stdout_handle = child.stdout.take();
    let stderr_handle = child.stderr.take();
    let stdout_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut out) = stdout_handle {
            let _ = out.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut err) = stderr_handle {
            let _ = err.read_to_end(&mut buf);
        }
        buf
    });

    // `None` for an unlimited budget (#505): wait for the child without a bound.
    let deadline = crate::wall::instant_after(limit_ms);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    };

    match status {
        Some(status) => {
            let stdout = stdout_reader.join().unwrap_or_default();
            let stderr = stderr_reader.join().unwrap_or_default();
            Ok(CommandOutcome::Output(std::process::Output {
                status,
                stdout,
                stderr,
            }))
        }
        None => {
            // Timed out: kill the whole process group (not just `child`)
            // so no descendant survives to keep the output pipes open,
            // then reap and join the reader threads.
            #[cfg(unix)]
            {
                // SAFETY: plain libc call, no pointers/aliasing involved.
                // `child.id()` is the pgid too, since we spawned it with
                // `process_group(0)` above (new group, leader = itself).
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
            }
            #[cfg(not(unix))]
            {
                let _ = child.kill();
            }
            let _ = child.wait();
            let _ = stdout_reader.join();
            let _ = stderr_reader.join();
            Ok(CommandOutcome::TimedOut)
        }
    }
}

/// Outcome of successfully running an `EXEC_LANG` polyglot block to
/// completion: the "visible" program output (its own prints, with the
/// `CRUSH_RESULT_SENTINEL` line stripped out) and the decoded marshaled
/// result value.
pub(crate) struct ExecLangOutcome {
    pub(crate) visible: String,
    pub(crate) result_value: Value,
}

/// Split a polyglot block's stdout into what it printed and its result
/// value (the `CRUSH_RESULT_SENTINEL` line). Shared by the subprocess path
/// and host-provided executors ([`crate::portable_vm::LangExecutor`]).
pub(crate) fn parse_exec_lang_stdout(raw: &str) -> ExecLangOutcome {
    // Last one wins, matching "the block's final bound output" if it somehow
    // printed the sentinel more than once.
    let result_payload = raw
        .lines()
        .filter_map(|line| line.strip_prefix(CRUSH_RESULT_SENTINEL))
        .next_back();
    // Shared with inline-lowered blocks (#312), so both modes print the same.
    let visible = crate::block_capture::visible_text(raw);
    let result_value = match result_payload {
        Some(payload) => serde_json::from_str::<Value>(payload)
            .unwrap_or_else(|_| Value::Str(payload.to_string())),
        None => Value::Str(visible.clone()),
    };
    ExecLangOutcome {
        visible,
        result_value,
    }
}

/// Extract an EXEC_LANG block's marshaled outputs from its parsed result (the
/// sentinel JSON object keyed by name), in the spec's `out_0`..`out_{k-1}`
/// declaration order (CRUSH-270). Shared by the subprocess path
/// ([`crate::scheduler`]) and [`crate::portable_vm`], so the two engines can
/// never drift on the multi-output protocol.
///
/// Returns `Ok(vec![])` for a block with no declared outputs. A declared name
/// missing from the object is a loud error naming the variable — never a
/// silent `null` (the epilogue already fails the guest on an unbound name,
/// so this is a defensive backstop for a protocol mismatch).
pub(crate) fn exec_lang_outputs(
    spec: &HashMap<String, serde_json::Value>,
    result: &Value,
    lang: &str,
) -> Result<Vec<Value>, VmError> {
    let out_count = spec.get("out_count").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    if out_count == 0 {
        return Ok(Vec::new());
    }
    let result_map = match result {
        Value::Map(m) => m.borrow(),
        _ => {
            return Err(VmError::UnknownCap(format!(
                "@{lang} block produced no marshaled outputs (expected {out_count})"
            )));
        }
    };
    let mut values = Vec::with_capacity(out_count);
    for i in 0..out_count {
        let key = format!("out_{i}");
        let name = spec.get(&key).and_then(|v| v.as_str()).unwrap_or("?");
        match result_map.get(name) {
            Some(v) => values.push(v.clone()),
            None => {
                return Err(VmError::UnknownCap(format!(
                    "@{lang} block did not produce its declared output `{name}`"
                )));
            }
        }
    }
    Ok(values)
}

/// Build + run the subprocess for an `EXEC_LANG` polyglot block. SHARED
/// between scheduler.rs and portable_vm.rs (CRUSH-20) — before this, each
/// backend inlined its own `Command::new(binary)` plus a copy of the
/// stdout-scanning logic, and portable_vm's copy had already drifted: it
/// never scanned for `CRUSH_RESULT_SENTINEL`, so a `@python` block's
/// marshaled `result` never survived the portable backend, only the raw
/// trimmed stdout text did. Fixed here as a side effect of the
/// consolidation this ticket's buckets wiring required anyway (same
/// "shared helper, no drift" precedent as `resolve_lang_binary`/
/// `lang_runtime_error` above — CRUSH-18 found the two backends had already
/// drifted once on the capability-error mapping).
///
/// When the `sandboxed-polyglot` feature is enabled, `binary` is provisioned
/// via `buckets` and run inside a bwrap sandbox (see `crate::bucket_exec`)
/// instead of the host's own interpreter; `deps` are additional `buckets`
/// package specs — bare bottle aliases (`openssl@^1.1`) or `pypi:`/`npm:`
/// registry specs (`pypi:six`, `npm:is-number@7`, CRUSH-66) — see
/// `Statement::LangBlock::deps`'s doc comment. When the feature is disabled
/// (the default), behavior is byte-for-byte unchanged from before this
/// ticket: a plain `Command::new(binary)` with the host's full authority,
/// `deps` silently unused.
///
/// Returns the block's raw stdout (sentinel line included). Since CRUSH-271
/// this is the body of [`crate::lang_exec::SubprocessExecutor`], the default
/// executor both engines fall back to when the embedder sets none.
pub(crate) fn run_exec_lang_stdout(
    lang: &str,
    code_str: &str,
    deps: &[String],
    env_vars: &[(String, String)],
    crush_line: Option<u32>,
    gate: &str,
    max_wall_time_ms: u64,
) -> Result<String, VmError> {
    let (binary, exec_flag) = resolve_lang_binary(lang).ok_or_else(|| {
        VmError::UnknownCap(format!("no executor registered for language '{lang}'"))
    })?;

    #[cfg(target_arch = "wasm32")]
    {
        let _ = (
            binary,
            exec_flag,
            code_str,
            deps,
            env_vars,
            crush_line,
            gate,
            max_wall_time_ms,
        );
        return Err(VmError::UnknownCap(format!(
            "@{lang}: polyglot subprocess execution is not supported on wasm32 targets"
        )));
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        #[cfg(feature = "sandboxed-polyglot")]
        let (cmd, remaining_ms) = crate::bucket_exec::build_sandboxed_command(
            lang,
            binary,
            exec_flag,
            code_str,
            deps,
            env_vars,
            max_wall_time_ms,
        )
        .map_err(|msg| sandbox_setup_error(lang, msg, crush_line))?;

        #[cfg(not(feature = "sandboxed-polyglot"))]
        let (cmd, remaining_ms) = {
            // `deps` is a sandboxed-only concept (CRUSH-20/CRUSH-66 buckets
            // package specs — bare bottles or `pypi:`/`npm:` registry specs)
            // — a no-op on the unsandboxed path, same as before this field
            // existed.
            let _ = deps;
            let mut cmd = std::process::Command::new(binary);
            cmd.arg(exec_flag).arg(code_str);
            for (name, val) in env_vars {
                cmd.env(name, val);
            }
            (cmd, max_wall_time_ms)
        };

        let output = match run_with_wall_clock_limit(cmd, remaining_ms)
            .map_err(|e| VmError::UnknownCap(format!("exec_lang({lang}): {e}")))?
        {
            CommandOutcome::Output(output) => output,
            CommandOutcome::TimedOut => {
                return Err(VmError::CapTimeout {
                    cap: gate.to_string(),
                    limit_ms: max_wall_time_ms,
                });
            }
        };

        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(lang_runtime_error(lang, &output.stderr, crush_line))
        }
    }
}

/// Actions a green thread can request from the scheduler.
pub(crate) enum StepAction {
    /// Normal execution: ip advanced to next_ip.
    Continue,
    /// Control flow changed ip (CALL, JMP, RET, THROW).
    Jump,
    /// Spawn a new green thread for this function name.
    Spawn(String, Vec<Value>),
    /// Main thread halted.
    Finish(VmResult),
    /// Thread finished (RET on non-entry frame → pop; on entry → done).
    Done(Option<Value>),
    /// Cooperative green-thread channel call (`chan.*`), handled in `run_from`
    /// where the scheduler owns both `threads` and `channels`.
    ChanCall(String, Vec<Value>),
    /// Cross-thread share-nothing channel call (`xchan.*`, Track B).
    XChanCall(String, Vec<Value>),
    /// OS worker thread call (`thread.spawn` / `thread.join`, Track B).
    ThreadCall(String, Vec<Value>),
    /// Cancel a spawned green task (`task.cancel(handle)`).
    TaskCancel(Vec<Value>),
    /// Non-blocking host capability returned `HostCapPoll::Pending`: park this
    /// green thread until the operation completes.
    ParkCap {
        cap_name: String,
        #[cfg(feature = "transcript")]
        recorded_args: Vec<Value>,
        op: Box<dyn crate::host::PendingCapOp>,
        wake_at: Option<std::time::Instant>,
    },
}

/// Run a program with the cooperative green-thread scheduler.
pub fn run_scheduled(
    program: &crate::bytecode::Program,
    quotas: &Quotas,
    host_caps: Option<&HostCaps>,
) -> Result<VmResult, VmError> {
    run_scheduled_streaming(program, quotas, host_caps, None)
}

/// [`run_scheduled`], also handing each piece of the main thread's output to
/// `sink` as soon as the instruction that printed it has run, so a host can
/// show it live, and output printed before an error isn't lost with it.
/// `VmResult::output` still holds all of it.
pub fn run_scheduled_streaming(
    program: &crate::bytecode::Program,
    quotas: &Quotas,
    host_caps: Option<&HostCaps>,
    sink: Option<&mut dyn FnMut(&str)>,
) -> Result<VmResult, VmError> {
    run_scheduled_streaming_split(program, quotas, host_caps, sink, None)
}

/// [`run_scheduled_streaming`] with stderr as a second stream (CRUSH-241):
/// `out_sink` gets everything printed by `io.print`/`py.print`/…, `err_sink`
/// everything `io.eprint` wrote, each as soon as the printing instruction has
/// run. `VmResult::output` and `VmResult::stderr` still hold all of it.
pub fn run_scheduled_streaming_split(
    program: &crate::bytecode::Program,
    quotas: &Quotas,
    host_caps: Option<&HostCaps>,
    out_sink: Option<&mut dyn FnMut(&str)>,
    err_sink: Option<&mut dyn FnMut(&str)>,
) -> Result<VmResult, VmError> {
    // A plain run inside a transcribed one (e.g. a host cap running a program
    // of its own) records nothing into the outer transcript (CRUSH-165).
    #[cfg(feature = "transcript")]
    let _paused = crate::transcript::active::Scope::enter(None);
    run_from(program, quotas, host_caps, out_sink, err_sink, None)
}

/// [`run_scheduled_streaming`], also hash-chaining every executed instruction
/// and capability call into a transcript (CRUSH-165; encoding in
/// [`crate::transcript`]). The digest is returned whether the run succeeded
/// or failed: a failed run's transcript ends at the instruction (or cap
/// error) that failed it.
#[cfg(feature = "transcript")]
pub fn run_scheduled_with_transcript(
    program: &crate::bytecode::Program,
    quotas: &Quotas,
    host_caps: Option<&HostCaps>,
    sink: Option<&mut dyn FnMut(&str)>,
) -> (
    Result<VmResult, VmError>,
    crate::transcript::TranscriptDigest,
) {
    let scope =
        crate::transcript::active::Scope::enter(Some(crate::transcript::Transcript::new(program)));
    let result = run_from(program, quotas, host_caps, sink, None, None);
    let transcript = scope
        .finish()
        .expect("the run's transcript is still installed");
    (result, transcript.digest())
}

/// Entry point for a spawned OS worker thread (`thread.spawn`, Track B),
/// sharing the parent's [`crate::xchan::XChanRegistry`].
pub(crate) fn run_worker(
    program: &crate::bytecode::Program,
    quotas: &Quotas,
    host_caps: Option<&HostCaps>,
    xchans: &std::sync::Arc<crate::xchan::XChanRegistry>,
    function: &str,
    stack: Vec<Value>,
) -> Result<VmResult, VmError> {
    run_from_inner(
        program,
        quotas,
        host_caps,
        None,
        None,
        Some((function, stack)),
        Some(std::sync::Arc::clone(xchans)),
    )
}

/// The scheduler loop. `start`: run that function with that stack (bottom →
/// top) as the main thread instead of the program's entry — a parallel_map
/// worker (#175).
fn run_from(
    program: &crate::bytecode::Program,
    quotas: &Quotas,
    host_caps: Option<&HostCaps>,
    sink: Option<&mut dyn FnMut(&str)>,
    err_sink: Option<&mut dyn FnMut(&str)>,
    start: Option<(&str, Vec<Value>)>,
) -> Result<VmResult, VmError> {
    run_from_inner(program, quotas, host_caps, sink, err_sink, start, None)
}

#[allow(clippy::too_many_arguments)]
fn run_from_inner(
    program: &crate::bytecode::Program,
    quotas: &Quotas,
    host_caps: Option<&HostCaps>,
    mut sink: Option<&mut dyn FnMut(&str)>,
    mut err_sink: Option<&mut dyn FnMut(&str)>,
    start: Option<(&str, Vec<Value>)>,
    shared_xchans: Option<std::sync::Arc<crate::xchan::XChanRegistry>>,
) -> Result<VmResult, VmError> {
    // COSM K1.4: the program's Kinds, built (or refused, see `cosm_gate`)
    // before anything runs.
    let kinds = std::rc::Rc::new(crate::cosm_rt::KindTable::load(program)?);
    // CRUSH-186: one wall-clock deadline for the whole run.
    let wall_deadline = crate::wall::deadline_in(quotas.max_wall_time_ms);
    let _wall_guard = wall_deadline.map(|d| crate::wall::enter(d, quotas.max_wall_time_ms));
    // An enclosing run's earlier deadline wins (`enter` keeps it): a
    // parallel_map item checks the caller's deadline, not a fresh one (#422).
    // The pair keeps the limit that deadline came from, so an expiry names it.
    let wall = crate::wall::current().or(wall_deadline.map(|d| (d, quotas.max_wall_time_ms)));
    let mut wall_ticks: usize = 0;
    let code = &program.code;
    let n = code.len();
    if n == 0 {
        // A genuinely empty program (e.g. a source file that lowers to no CAST
        // statements at all) is a degenerate but valid input, not an error —
        // there's nothing to run. Every other exit path in this scheduler
        // indexes into `code`/`threads` assuming at least one instruction
        // exists; short-circuit here instead of panicking on `code[0]`.
        return Ok(VmResult {
            output: String::new(),
            stderr: String::new(),
            steps: 0,
            halted: true,
            stack: Vec::new(),
            return_value: None,
        });
    }
    let declared: std::collections::HashSet<&str> = program
        .manifest
        .permissions
        .iter()
        .map(|s| s.as_str())
        .collect();

    let func_entry: HashMap<&str, usize> = program
        .manifest
        .functions
        .iter()
        .map(|(k, v)| (k.as_str(), v.entry))
        .collect();

    let start_ip = program
        .manifest
        .entry
        .as_deref()
        .and_then(|e| func_entry.get(e).copied())
        .unwrap_or_else(|| func_entry.values().copied().next().unwrap_or(0));

    let main_thread = match start {
        Some((function, stack)) => {
            let entry = func_entry
                .get(function)
                .copied()
                .ok_or_else(|| VmError::UnknownFunction(function.to_string()))?;
            GreenThread::with_args(entry, stack)
        }
        None => GreenThread::new(start_ip),
    };
    let mut threads: Vec<GreenThread> = vec![main_thread];
    let mut current: usize = 0;
    // How many of the main thread's output parts `sink` has seen.
    let mut streamed: usize = 0;
    // How many of its stderr parts `err_sink` has seen (CRUSH-241).
    let mut streamed_err: usize = 0;
    let mut slice_remaining = SLICE_SIZE;
    // Shared output buffer: all threads' prints go here in execution order,
    // so interleaved output appears in the right sequence. (Fixes #174 review:
    // per-thread buffers merged on finish produced wrong order.)
    let mut shared_out_parts: Vec<String> = Vec::new();
    let mut shared_out_len: usize = 0;
    // `io.eprint` parts, kept off `shared_out_parts` so stdout stays clean
    // (CRUSH-241). Same shared-across-threads ordering rule.
    let mut shared_err_parts: Vec<String> = Vec::new();
    // Per-VM cooperative green-thread channels (Track A).
    let mut channels = crate::channel::ChannelTable::new();
    // Shared cross-thread channel registry & per-VM OS worker table (Track B).
    let xchans = shared_xchans.unwrap_or_else(|| std::sync::Arc::new(crate::xchan::XChanRegistry::new()));
    let mut workers = crate::worker::WorkerTable::new();

    loop {
        // --- round-robin: find a runnable thread ---
        let mut any_runnable = false;
        let mut any_pending_cap = false;
        let mut earliest_wake: Option<std::time::Instant> = None;
        let start_scan = current;
        loop {
            // Wake parked threads whose wait condition has resolved.
            match &mut threads[current].wait {
                WaitState::Task(target) => {
                    let target = *target as usize;
                    if target >= threads.len() || threads[target].done {
                        let rv = threads
                            .get(target)
                            .and_then(|t| t.return_value.clone())
                            .unwrap_or(Value::Null);
                        threads[current].wait = WaitState::None;
                        threads[current].stack.push(rv);
                    }
                }
                WaitState::Cap { op, wake_at, .. } => {
                    match op.poll() {
                        crate::host::PendingPoll::Ready(res) => {
                            let WaitState::Cap {
                                cap_name,
                                #[cfg(feature = "transcript")]
                                recorded_args,
                                ..
                            } = std::mem::replace(&mut threads[current].wait, WaitState::None)
                            else {
                                unreachable!()
                            };
                            let mapped =
                                map_host_cap_result(&cap_name, quotas.max_wall_time_ms, res);
                            #[cfg(feature = "transcript")]
                            crate::transcript::active::cap(
                                &cap_name,
                                &recorded_args,
                                match &mapped {
                                    Ok(v) => crate::transcript::CapOutcome::Value(v),
                                    Err(e) => crate::transcript::CapOutcome::Error(e),
                                },
                            );
                            match mapped {
                                Ok(v) => threads[current].stack.push(v),
                                Err(err) => {
                                    let t = &mut threads[current];
                                    let handler_ip = crate::vm::raise_fault_to_handler(
                                        err,
                                        &mut t.try_stack,
                                        &mut t.call_stack,
                                        &mut t.stack,
                                        &mut t.captures,
                                    )?;
                                    t.ip = handler_ip;
                                }
                            }
                        }
                        crate::host::PendingPoll::Pending { wake_at: next } => {
                            *wake_at = next;
                            any_pending_cap = true;
                            if let Some(w) = next {
                                earliest_wake = Some(match earliest_wake {
                                    Some(prev) => prev.min(w),
                                    None => w,
                                });
                            }
                        }
                    }
                }
                WaitState::ChanSelect { chans, deadline } => {
                    if let Some((res_map, wake_sender)) = channels.try_select(chans) {
                        threads[current].wait = WaitState::None;
                        threads[current].stack.push(res_map);
                        if let Some(stid) = wake_sender
                            && let Some(sender) = threads.get_mut(stid)
                        {
                            sender.wait = WaitState::None;
                            sender.stack.push(Value::Bool(true));
                        }
                    } else if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                        threads[current].wait = WaitState::None;
                        threads[current]
                            .stack
                            .push(crate::channel::select_timeout_map());
                    } else if let Some(d) = *deadline {
                        any_pending_cap = true;
                        earliest_wake = Some(match earliest_wake {
                            Some(prev) => prev.min(d),
                            None => d,
                        });
                    }
                }
                WaitState::None | WaitState::ChanRecv(_) | WaitState::ChanSend(_) => {}
            }
            let t = &threads[current];
            if !t.done && t.wait.is_none() {
                any_runnable = true;
                break;
            }
            current = (current + 1) % threads.len();
            if current == start_scan {
                break;
            }
        }
        if !any_runnable {
            if any_pending_cap {
                if let Some((deadline, limit_ms)) = wall {
                    crate::wall::check(deadline, limit_ms)?;
                }
                let now = std::time::Instant::now();
                let mut sleep_dur = std::time::Duration::from_millis(5);
                if let Some(w) = earliest_wake {
                    sleep_dur = sleep_dur.min(w.saturating_duration_since(now));
                }
                if let Some((deadline, _)) = wall {
                    sleep_dur = sleep_dur.min(deadline.saturating_duration_since(now));
                }
                if !sleep_dur.is_zero() {
                    std::thread::sleep(sleep_dur);
                }
                continue;
            }
            // Every thread is done or blocked — return main thread result
            // with output from the shared buffer (all threads' prints in order).
            let main = &threads[0];
            return Ok(VmResult {
                output: shared_out_parts.concat(),
                stderr: shared_err_parts.concat(),
                steps: main.steps,
                halted: true,
                stack: main.stack.clone(),
                return_value: main.return_value.clone(),
            });
        }

        // --- run one instruction on the current thread ---
        let ip = threads[current].ip;
        // Guard BEFORE indexing `code[ip]` — a thread's ip can run past the end of
        // the code buffer (e.g. THROW jumping to a try-handler while the call_stack
        // still carries stale frames from callee functions invoked inside the try
        // block — see CRUSH-AOT-RETHROW-1). Without this check, `code[ip]` panics
        // with a raw index-out-of-bounds instead of surfacing a normal VmError,
        // which crashes the whole test process rather than letting the caller
        // observe a failed run. portable_vm.rs already guards this identically
        // (see `Vm::step`, `if ip >= code.len() { return Err(TruncatedInstruction) }`);
        // scheduler.rs was missing it.
        if ip >= n {
            return Err(VmError::TruncatedInstruction(ip));
        }
        let isize =
            bytecode::instruction_size(code[ip]).ok_or(VmError::UnknownOpcode(code[ip], ip))?;
        if ip + isize > n {
            return Err(VmError::TruncatedInstruction(ip));
        }
        let next_ip = ip + isize;

        threads[current].steps += 1;
        if threads[current].steps > quotas.max_steps {
            return Err(VmError::StepQuota(quotas.max_steps));
        }
        wall_ticks += 1;
        if let Some((deadline, limit_ms)) = wall
            && wall_ticks.is_multiple_of(crate::wall::CHECK_EVERY)
        {
            crate::wall::check(deadline, limit_ms)?;
        }
        // CRUSH-165 hook: the scheduler's one instruction-dispatch point.
        #[cfg(feature = "transcript")]
        crate::transcript::active::instruction(ip, &code[ip..next_ip]);

        // Borrow ends when execute_one returns — index access is safe in the match below.
        let action = execute_one(
            &mut threads[current],
            code,
            ip,
            next_ip,
            n,
            program,
            quotas,
            &declared,
            host_caps,
            &func_entry,
            &mut shared_out_parts,
            &mut shared_out_len,
            &mut shared_err_parts,
            &kinds,
        );
        // Before acting on an error: what the program printed so far still goes out.
        // Stream from the shared buffer so worker thread output appears live too.
        if let Some(sink) = sink.as_deref_mut() {
            for part in &shared_out_parts[streamed..] {
                sink(part);
            }
            streamed = shared_out_parts.len();
        }
        if let Some(err_sink) = err_sink.as_deref_mut() {
            for part in &shared_err_parts[streamed_err..] {
                err_sink(part);
            }
            streamed_err = shared_err_parts.len();
        }
        // CRUSH-369: a catchable fault raised with a try handler active in this
        // thread becomes a caught `Value::Error` instead of aborting the run —
        // the same unwind a `THROW` would do (shared with PortableVm).
        let mut fault_caught_at: Option<usize> = None;
        let action = match action {
            Ok(action) => action,
            Err(err) => {
                let thread = &mut threads[current];
                let handler_ip = crate::vm::raise_fault_to_handler(
                    err,
                    &mut thread.try_stack,
                    &mut thread.call_stack,
                    &mut thread.stack,
                    &mut thread.captures,
                )?;
                fault_caught_at = Some(handler_ip);
                StepAction::Jump
            }
        };
        if let Some(handler_ip) = fault_caught_at {
            threads[current].ip = handler_ip;
        }
        // HALT in a spawned task ends only that task (owner decision
        // 2026-10-15): it finishes like RET, its top-of-stack is its result
        // and its waiters wake. Only main's HALT ends the program.
        let action = match action {
            StepAction::Finish(result) if current != 0 => {
                StepAction::Done(result.stack.last().cloned())
            }
            other => other,
        };

        match action {
            StepAction::Continue => {
                threads[current].ip = next_ip;
            }
            StepAction::Jump => {
                // ip was already set inside execute_one (CALL, JMP, etc.)
            }
            StepAction::Spawn(fn_name, args) => {
                threads[current].ip = next_ip;
                let new_id = threads.len() as u64;
                // An unknown function used to spawn nothing and hand back
                // null, which `await` then turned into a null result.
                let entry = *func_entry
                    .get(fn_name.as_str())
                    .ok_or_else(|| VmError::UnknownFunction(fn_name.clone()))?;
                threads.push(GreenThread::with_args(entry, args));
                threads[current].stack.push(Value::Handle(new_id));
            }
            StepAction::Finish(result) => {
                return Ok(result);
            }
            StepAction::Done(ret_val) => {
                threads[current].done = true;
                threads[current].return_value = ret_val;
                // Capture return value before iterating to avoid aliasing.
                let rv = threads[current].return_value.clone().unwrap_or(Value::Null);
                for (i, thread) in threads.iter_mut().enumerate() {
                    if i != current && matches!(thread.wait, WaitState::Task(id) if id == current as u64) {
                        thread.wait = WaitState::None;
                        thread.stack.push(rv.clone());
                    }
                }
                // Go-style semantics (per #174 review): main returning ends the
                // program. Use `await` on a spawn handle when you need a task
                // to complete. Output uses the shared buffer, so interleaved
                // prints appear in execution order.
                if current == 0 {
                    return Ok(VmResult {
                        output: shared_out_parts.concat(),
                        stderr: shared_err_parts.concat(),
                        steps: threads[0].steps,
                        halted: true,
                        stack: threads[0].stack.clone(),
                        return_value: threads[0].return_value.clone(),
                    });
                }
            }
            StepAction::ParkCap {
                cap_name,
                #[cfg(feature = "transcript")]
                recorded_args,
                op,
                wake_at,
            } => {
                threads[current].ip = next_ip;
                threads[current].wait = WaitState::Cap {
                    cap_name,
                    #[cfg(feature = "transcript")]
                    recorded_args,
                    op,
                    wake_at,
                };
                threads[current].yielded = true;
            }
            StepAction::ChanCall(cap, args) => {
                threads[current].ip = next_ip;
                let chan_res: Result<(), VmError> = (|| {
                    match cap.as_str() {
                        "chan.new" => {
                            let id = channels.create(&args)?;
                            threads[current].stack.push(id);
                        }
                        "chan.send" => {
                            let (ch_id, action) = channels.send(&args, current)?;
                            match action {
                                crate::channel::ChanSendAction::Buffered => {
                                    threads[current].stack.push(Value::Bool(true));
                                }
                                crate::channel::ChanSendAction::DeliverTo {
                                    receiver_tid,
                                    value,
                                } => {
                                    threads[current].stack.push(Value::Bool(true));
                                    if let Some(recv) = threads.get_mut(receiver_tid) {
                                        recv.wait = WaitState::None;
                                        recv.stack.push(value);
                                    }
                                }
                                crate::channel::ChanSendAction::Park => {
                                    threads[current].wait = WaitState::ChanSend(ch_id);
                                    threads[current].yielded = true;
                                }
                            }
                        }
                        "chan.recv" => {
                            let (ch_id, action) = channels.recv(&args, current)?;
                            match action {
                                crate::channel::ChanRecvAction::Received { value, wake_sender } => {
                                    threads[current].stack.push(value);
                                    if let Some(stid) = wake_sender
                                        && let Some(sender) = threads.get_mut(stid)
                                    {
                                        sender.wait = WaitState::None;
                                        sender.stack.push(Value::Bool(true));
                                    }
                                }
                                crate::channel::ChanRecvAction::Closed => {
                                    threads[current].stack.push(Value::Null);
                                }
                                crate::channel::ChanRecvAction::Park => {
                                    threads[current].wait = WaitState::ChanRecv(ch_id);
                                    threads[current].yielded = true;
                                }
                            }
                        }
                        "chan.try_recv" => {
                            let (res_map, wake_sender) = channels.try_recv(&args)?;
                            threads[current].stack.push(res_map);
                            if let Some(stid) = wake_sender
                                && let Some(sender) = threads.get_mut(stid)
                            {
                                sender.wait = WaitState::None;
                                sender.stack.push(Value::Bool(true));
                            }
                        }
                        "chan.select" => {
                            let (ch_ids, timeout_ms) = channels.parse_select(&args)?;
                            if let Some((res_map, wake_sender)) = channels.try_select(&ch_ids) {
                                threads[current].stack.push(res_map);
                                if let Some(stid) = wake_sender
                                    && let Some(sender) = threads.get_mut(stid)
                                {
                                    sender.wait = WaitState::None;
                                    sender.stack.push(Value::Bool(true));
                                }
                            } else if timeout_ms == Some(0) {
                                threads[current]
                                    .stack
                                    .push(crate::channel::select_timeout_map());
                            } else {
                                let deadline = timeout_ms.and_then(|ms| {
                                    std::time::Instant::now()
                                        .checked_add(std::time::Duration::from_millis(ms))
                                });
                                threads[current].wait = WaitState::ChanSelect {
                                    chans: ch_ids,
                                    deadline,
                                };
                                threads[current].yielded = true;
                            }
                        }
                        "chan.close" => {
                            let close = channels.close(&args)?;
                            threads[current].stack.push(Value::Null);
                            for rtid in close.wake_receivers {
                                if let Some(recv) = threads.get_mut(rtid) {
                                    recv.wait = WaitState::None;
                                    recv.stack.push(Value::Null);
                                }
                            }
                            for stid in close.fail_senders {
                                if let Some(sender) = threads.get_mut(stid) {
                                    sender.wait = WaitState::None;
                                    let err =
                                        VmError::cap_failed("chan.send", "channel is closed");
                                    let handler_ip = crate::vm::raise_fault_to_handler(
                                        err,
                                        &mut sender.try_stack,
                                        &mut sender.call_stack,
                                        &mut sender.stack,
                                        &mut sender.captures,
                                    )?;
                                    sender.ip = handler_ip;
                                }
                            }
                        }
                        _ => return Err(VmError::UnknownCap(cap)),
                    }
                    Ok(())
                })();
                if let Err(err) = chan_res {
                    let t = &mut threads[current];
                    let handler_ip = crate::vm::raise_fault_to_handler(
                        err,
                        &mut t.try_stack,
                        &mut t.call_stack,
                        &mut t.stack,
                        &mut t.captures,
                    )?;
                    t.ip = handler_ip;
                }
            }
            StepAction::XChanCall(cap, args) => {
                threads[current].ip = next_ip;
                #[cfg(feature = "transcript")]
                let recorded_args = args.clone();
                let xchan_res: Result<(), VmError> = (|| {
                    match cap.as_str() {
                        "xchan.new" => {
                            let id = xchans.create(&args)?;
                            threads[current].stack.push(id);
                        }
                        "xchan.send" => match xchans.start_send(&args)? {
                            crate::xchan::XChanOutcome::Ready(v) => {
                                threads[current].stack.push(v);
                            }
                            crate::xchan::XChanOutcome::Pending { op, wake_at } => {
                                threads[current].wait = WaitState::Cap {
                                    cap_name: cap.clone(),
                                    #[cfg(feature = "transcript")]
                                    recorded_args,
                                    op,
                                    wake_at,
                                };
                                threads[current].yielded = true;
                            }
                        },
                        "xchan.recv" => match xchans.start_recv(&args, &kinds)? {
                            crate::xchan::XChanOutcome::Ready(v) => {
                                threads[current].stack.push(v);
                            }
                            crate::xchan::XChanOutcome::Pending { op, wake_at } => {
                                threads[current].wait = WaitState::Cap {
                                    cap_name: cap.clone(),
                                    #[cfg(feature = "transcript")]
                                    recorded_args,
                                    op,
                                    wake_at,
                                };
                                threads[current].yielded = true;
                            }
                        },
                        "xchan.try_recv" => {
                            let map = xchans.try_recv(&args, &kinds)?;
                            threads[current].stack.push(map);
                        }
                        "xchan.close" => {
                            let v = xchans.close(&args)?;
                            threads[current].stack.push(v);
                        }
                        _ => return Err(VmError::UnknownCap(cap)),
                    }
                    Ok(())
                })();
                if let Err(err) = xchan_res {
                    let t = &mut threads[current];
                    let handler_ip = crate::vm::raise_fault_to_handler(
                        err,
                        &mut t.try_stack,
                        &mut t.call_stack,
                        &mut t.stack,
                        &mut t.captures,
                    )?;
                    t.ip = handler_ip;
                }
            }
            StepAction::ThreadCall(cap, args) => {
                threads[current].ip = next_ip;
                #[cfg(feature = "transcript")]
                let recorded_args = args.clone();
                let thread_res: Result<(), VmError> = (|| {
                    match cap.as_str() {
                        "thread.spawn" => {
                            let id = workers.spawn(&args, program, quotas, host_caps, &xchans)?;
                            threads[current].stack.push(id);
                        }
                        "thread.join" => match workers.start_join(&args, &kinds)? {
                            crate::worker::JoinOutcome::Ready { output, value } => {
                                if !output.is_empty() {
                                    shared_out_len += output.len();
                                    if shared_out_len > quotas.max_output {
                                        return Err(VmError::OutputQuota(quotas.max_output));
                                    }
                                    crate::block_capture::emit(
                                        &mut threads[current].captures,
                                        &mut shared_out_parts,
                                        output,
                                    );
                                }
                                threads[current].stack.push(value);
                            }
                            crate::worker::JoinOutcome::Pending { op, wake_at } => {
                                threads[current].wait = WaitState::Cap {
                                    cap_name: cap.clone(),
                                    #[cfg(feature = "transcript")]
                                    recorded_args,
                                    op,
                                    wake_at,
                                };
                                threads[current].yielded = true;
                            }
                        },
                        _ => return Err(VmError::UnknownCap(cap)),
                    }
                    Ok(())
                })();
                if let Err(err) = thread_res {
                    let t = &mut threads[current];
                    let handler_ip = crate::vm::raise_fault_to_handler(
                        err,
                        &mut t.try_stack,
                        &mut t.call_stack,
                        &mut t.stack,
                        &mut t.captures,
                    )?;
                    t.ip = handler_ip;
                }
            }
            StepAction::TaskCancel(args) => {
                threads[current].ip = next_ip;
                let cancel_res: Result<Value, VmError> = (|| {
                    let [handle] = args.as_slice() else {
                        return Err(VmError::CapArity {
                            cap: "task.cancel".to_string(),
                            expected: 1,
                            got: args.len(),
                        });
                    };
                    let Value::Handle(target_id) = handle else {
                        return Err(VmError::TypeError {
                            expected: "task handle",
                            got: handle.type_name(),
                        });
                    };
                    let tid = *target_id as usize;
                    if tid == 0 {
                        return Err(VmError::cap_failed(
                            "task.cancel",
                            "cannot cancel main task",
                        ));
                    }
                    if tid >= threads.len() || threads[tid].done {
                        return Ok(Value::Bool(false));
                    }
                    threads[tid].done = true;
                    threads[tid].wait = WaitState::None;
                    threads[tid].return_value = Some(Value::Null);
                    for (i, t) in threads.iter_mut().enumerate() {
                        if i != tid && matches!(t.wait, WaitState::Task(id) if id == *target_id) {
                            t.wait = WaitState::None;
                            t.stack.push(Value::Null);
                        }
                    }
                    Ok(Value::Bool(true))
                })();
                match cancel_res {
                    Ok(v) => threads[current].stack.push(v),
                    Err(err) => {
                        let t = &mut threads[current];
                        let handler_ip = crate::vm::raise_fault_to_handler(
                            err,
                            &mut t.try_stack,
                            &mut t.call_stack,
                            &mut t.stack,
                            &mut t.captures,
                        )?;
                        t.ip = handler_ip;
                    }
                }
            }
        }

        // --- slice management ---
        slice_remaining -= 1;
        if slice_remaining == 0 || threads[current].yielded {
            threads[current].yielded = false;
            current = (current + 1) % threads.len();
            slice_remaining = SLICE_SIZE;
        }
    }
}

/// Execute one instruction on the given thread. Returns the action for the
/// scheduler to handle.
#[allow(clippy::too_many_arguments)]
fn execute_one(
    thread: &mut GreenThread,
    code: &[u8],
    ip: usize,
    next_ip: usize,
    n: usize,
    program: &crate::bytecode::Program,
    quotas: &Quotas,
    declared: &std::collections::HashSet<&str>,
    host_caps: Option<&HostCaps>,
    func_entry: &HashMap<&str, usize>,
    shared_out_parts: &mut Vec<String>,
    shared_out_len: &mut usize,
    shared_err_parts: &mut Vec<String>,
    kinds: &crate::cosm_rt::KindTable,
) -> Result<StepAction, VmError> {
    // Convenience aliases for thread state
    let stack = &mut thread.stack;
    let call_stack = &mut thread.call_stack;
    let try_stack = &mut thread.try_stack;
    // Output goes to the shared buffer so interleaved prints from all threads
    // appear in execution order. (Fixes #174 review: per-thread buffers
    // produced wrong order.)
    let out_parts = shared_out_parts;
    let out_len = shared_out_len;
    let err_parts = shared_err_parts;
    // An inline-lowered polyglot block's output is held here (#312).
    let captures = &mut thread.captures;

    macro_rules! pop {
        () => {{ stack.pop().ok_or(VmError::StackUnderflow)? }};
    }
    macro_rules! push {
        ($v:expr) => {{
            if stack.len() >= quotas.max_stack {
                return Err(VmError::StackQuota(quotas.max_stack));
            }
            stack.push($v);
        }};
    }
    macro_rules! need_num {
        ($v:expr) => {{
            let v = $v;
            if !v.is_numeric() {
                return Err(VmError::TypeError {
                    expected: "numeric",
                    got: v.type_name(),
                });
            }
            v
        }};
    }

    // COSM K1.4: call `callee` as `CALL_VALUE` calls a function value — its
    // leading values (the receiver) on top of the arguments already pushed.
    macro_rules! call_fn {
        ($callee:expr) => {{
            let callee: crate::cosm_rt::Callee = $callee;
            let entry = func_entry
                .get(callee.func.as_str())
                .copied()
                .ok_or_else(|| VmError::UnknownFunction(callee.func.clone()))?;
            if call_stack.len() >= quotas.max_call_depth {
                return Err(VmError::CallDepthQuota(quotas.max_call_depth));
            }
            for v in callee.leading.iter().rev() {
                push!(v.clone());
            }
            call_stack.push(Frame {
                return_ip: Some(next_ip),
                memory: crate::vm::FrameSlots::new(),
                on_ret: crate::vm::RetValue::Keep,
            });
            thread.ip = entry;
            return Ok(StepAction::Jump);
        }};
    }
    // COSM K1.4: print a Record through its Kind's `str`/`repr` hook — the
    // hook runs to completion in a nested run of this program.
    macro_rules! render_hooked {
        ($v:expr) => {{
            if !kinds.has_print_hooks() {
                None
            } else {
                let mut hook = |f: &str, recv: Value| -> Result<Value, VmError> {
                    let r = run_from(
                        program,
                        quotas,
                        host_caps,
                        None,
                        None,
                        Some((f, vec![recv])),
                    )?;
                    if !r.output.is_empty() {
                        *out_len += r.output.len();
                        if *out_len > quotas.max_output {
                            return Err(VmError::OutputQuota(quotas.max_output));
                        }
                        crate::block_capture::emit(captures, out_parts, r.output);
                    }
                    Ok(r.return_value.unwrap_or(Value::Null))
                };
                crate::cosm_rt::render_hooked(&$v, &mut hook)?
            }
        }};
    }
    // COSM S4 (CRUSH-277), reworked by the CRUSH-285 review: a
    // getter/setter runs as an ordinary call ON THIS THREAD, where the
    // member op stands — the same frame stack, step count, call-depth
    // budget and try handlers as the code around it. (It previously ran
    // in a nested `run_from` with fresh budgets: a self-reading getter
    // recursed through native frames until the process aborted, a
    // getter loop could spend the whole step quota per call, and a
    // getter's throw bypassed the program's own `try`/`catch`.) The
    // callee's `RET` leaves its return value where the member op's
    // result belongs; the frame's `on_ret` drops or replaces it for
    // writes. Diverges: never falls through.
    macro_rules! call_accessor {
        ($call:expr, $on_ret:expr) => {{
            let call: crate::cosm_rt::AccessorCall = $call;
            let entry = func_entry
                .get(call.func.as_str())
                .copied()
                .ok_or_else(|| VmError::UnknownFunction(call.func.clone()))?;
            if call_stack.len() >= quotas.max_call_depth {
                return Err(VmError::CallDepthQuota(quotas.max_call_depth));
            }
            for v in call.args.iter().rev() {
                push!(v.clone());
            }
            call_stack.push(Frame {
                return_ip: Some(next_ip),
                memory: crate::vm::FrameSlots::new(),
                on_ret: $on_ret,
            });
            thread.ip = entry;
            return Ok(StepAction::Jump);
        }};
    }
    // A member read that may be an accessor call (CRUSH-277 S4).
    macro_rules! get_member {
        ($target:expr, $name:expr, $strict:expr) => {{
            match crate::cosm_rt::get_member($target, $name, $strict)? {
                crate::cosm_rt::MemberRead::Done(v) => v,
                crate::cosm_rt::MemberRead::Call(call) => {
                    call_accessor!(call, crate::vm::RetValue::Keep)
                }
            }
        }};
    }
    // A member write that may be an accessor call (CRUSH-277 S4). The
    // write op's result is `$leave` (the record written), which the
    // frame leaves on the stack when a setter ran.
    macro_rules! set_member {
        ($target:expr, $name:expr, $val:expr, $leave:expr) => {{
            match crate::cosm_rt::set_member($target, $name, $val)? {
                crate::cosm_rt::MemberWrite::Done => {}
                crate::cosm_rt::MemberWrite::Call(call) => {
                    call_accessor!(call, crate::vm::RetValue::Replace($leave));
                }
            }
        }};
    }
    macro_rules! const_str {
        () => {{
            let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            program
                .consts
                .get(idx)
                .ok_or(VmError::ConstOutOfRange(idx))?
                .clone()
        }};
    }

    let opcode = code[ip];

    match opcode {
        NOP => {}
        PUSH => {
            let v = i64::from_be_bytes(code[ip + 1..ip + 9].try_into().unwrap());
            push!(Value::Int(v));
        }
        PUSH_F64 => {
            let v = f64::from_be_bytes(code[ip + 1..ip + 9].try_into().unwrap());
            push!(Value::Float(v));
        }
        PUSH_BOOL => {
            let v = i64::from_be_bytes(code[ip + 1..ip + 9].try_into().unwrap());
            push!(Value::Bool(v != 0));
        }
        PUSH_NULL => {
            push!(Value::Null);
        }
        PUSH_STR => {
            let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let s = program
                .consts
                .get(idx)
                .ok_or(VmError::ConstOutOfRange(idx))?;
            push!(Value::Str(s.clone()));
        }
        POP => {
            pop!();
        }
        DUP => {
            let v = pop!();
            push!(v.clone());
            push!(v);
        }
        SWAP => {
            let a = pop!();
            let b = pop!();
            push!(a);
            push!(b);
        }
        ROT => {
            let a = pop!();
            let b = pop!();
            let c = pop!();
            push!(b);
            push!(c);
            push!(a);
        }
        PICK => {
            let n = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let len = stack.len();
            if n >= len {
                return Err(VmError::StackUnderflow);
            }
            push!(stack[len - 1 - n].clone());
        }
        ROLL => {
            let n = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let len = stack.len();
            if n >= len {
                return Err(VmError::StackUnderflow);
            }
            let idx = len - 1 - n;
            let v = stack.remove(idx);
            push!(v);
        }

        EQ => {
            let b = pop!();
            let a = pop!();
            push!(Value::Bool(a == b));
        }
        NE => {
            let b = pop!();
            let a = pop!();
            push!(Value::Bool(a != b));
        }
        // `+` is overloaded: numeric addition, and string concatenation when EITHER side is a
        // string. `io.print("Python says 5^3 is: " + result)` — mixing a string with a number —
        // is the single most common thing anyone writes, and it was a hard type error.
        // (`"a" + "b"` already worked; only the MIXED case failed.)
        ADD if matches!(stack.last(), Some(Value::Str(_)))
            || matches!(
                stack.len().checked_sub(2).and_then(|k| stack.get(k)),
                Some(Value::Str(_))
            ) =>
        {
            let b = pop!();
            let a = pop!();
            // No size check here: `max_output` bounds what is *printed*, not what is built
            // (CRUSH-186), and `str.concat` has no limit either. A memory quota is CRUSH-181.
            let joined = format!("{}{}", a.as_text(), b.as_text());
            push!(Value::Str(joined));
        }
        ADD | SUB | MUL | DIV | MOD | LT | GT | LE | GE => {
            let b = pop!();
            let a = pop!();
            let result = match opcode {
                ADD => crate::arithmetic::add_values(&a, &b)?,
                SUB => crate::arithmetic::sub_values(&a, &b)?,
                MUL => crate::arithmetic::mul_values(&a, &b)?,
                DIV => crate::arithmetic::div_values(&a, &b)?,
                MOD => crate::arithmetic::mod_values(&a, &b)?,
                LT => crate::arithmetic::compare_values(&a, &b, |x, y| x < y)?,
                GT => crate::arithmetic::compare_values(&a, &b, |x, y| x > y)?,
                LE => crate::arithmetic::compare_values(&a, &b, |x, y| x <= y)?,
                GE => crate::arithmetic::compare_values(&a, &b, |x, y| x >= y)?,
                _ => unreachable!(),
            };
            push!(result);
        }
        NEG => {
            let v = pop!();
            push!(crate::arithmetic::neg_value(&v)?);
        }
        MATH_POW => {
            let exp = need_num!(pop!());
            let base = need_num!(pop!());
            let base_f = match base {
                Value::Int(x) => x as f64,
                Value::Float(x) => x,
                _ => unreachable!(),
            };
            let exp_f = match exp {
                Value::Int(x) => x as f64,
                Value::Float(x) => x,
                _ => unreachable!(),
            };
            push!(Value::Float(base_f.powf(exp_f)));
        }
        MATH_SQRT | MATH_ABS | MATH_ROUND | MATH_FLOOR | MATH_CEIL => {
            let a = need_num!(pop!());
            let af = match a {
                Value::Int(x) => x as f64,
                Value::Float(x) => x,
                _ => unreachable!(),
            };
            let res = match opcode {
                MATH_SQRT => af.sqrt(),
                MATH_ABS => af.abs(),
                MATH_ROUND => af.round(),
                MATH_FLOOR => af.floor(),
                MATH_CEIL => af.ceil(),
                _ => unreachable!(),
            };
            push!(Value::Float(res));
        }
        VEC_ADD => {
            let right = pop!();
            let left = pop!();
            if let (Value::Array(a), Value::Array(b)) = (&left, &right) {
                let a_ref = a.borrow();
                let b_ref = b.borrow();
                let len = a_ref.len().min(b_ref.len());
                let mut res = Vec::with_capacity(len);
                for i in 0..len {
                    let va = match &a_ref[i] {
                        Value::Int(x) => *x as f64,
                        Value::Float(x) => *x,
                        _ => 0.0,
                    };
                    let vb = match &b_ref[i] {
                        Value::Int(x) => *x as f64,
                        Value::Float(x) => *x,
                        _ => 0.0,
                    };
                    res.push(Value::Float(va + vb));
                }
                push!(Value::new_array(res));
            } else {
                return Err(VmError::TypeError {
                    expected: "array",
                    got: "non-array",
                });
            }
        }
        VEC_DOT => {
            let right = pop!();
            let left = pop!();
            if let (Value::Array(a), Value::Array(b)) = (&left, &right) {
                let a_ref = a.borrow();
                let b_ref = b.borrow();
                let len = a_ref.len().min(b_ref.len());
                let mut sum = 0.0;
                for i in 0..len {
                    let va = match &a_ref[i] {
                        Value::Int(x) => *x as f64,
                        Value::Float(x) => *x,
                        _ => 0.0,
                    };
                    let vb = match &b_ref[i] {
                        Value::Int(x) => *x as f64,
                        Value::Float(x) => *x,
                        _ => 0.0,
                    };
                    sum += va * vb;
                }
                push!(Value::Float(sum));
            } else {
                return Err(VmError::TypeError {
                    expected: "array",
                    got: "non-array",
                });
            }
        }
        MAT_MUL => {
            let right = pop!();
            let left = pop!();
            if let (Value::Array(a), Value::Array(b)) = (&left, &right) {
                let a_ref = a.borrow();
                let b_ref = b.borrow();
                let mut res = Vec::new();
                if a_ref.is_empty() || b_ref.is_empty() {
                    push!(Value::new_array(vec![]));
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
                                let va = if let Value::Array(r) = &a_ref[i] {
                                    match &r.borrow()[k] {
                                        Value::Int(x) => *x as f64,
                                        Value::Float(x) => *x,
                                        _ => 0.0,
                                    }
                                } else {
                                    0.0
                                };
                                let vb = if let Value::Array(r) = &b_ref[k] {
                                    match &r.borrow()[j] {
                                        Value::Int(x) => *x as f64,
                                        Value::Float(x) => *x,
                                        _ => 0.0,
                                    }
                                } else {
                                    0.0
                                };
                                sum += va * vb;
                            }
                            row_res.push(Value::Float(sum));
                        }
                        res.push(Value::new_array(row_res));
                    }
                    push!(Value::new_array(res));
                }
            } else {
                return Err(VmError::TypeError {
                    expected: "array",
                    got: "non-array",
                });
            }
        }
        AND | OR => {
            let b = pop!();
            let a = pop!();
            push!(match opcode {
                AND => Value::Bool(a.is_truthy() && b.is_truthy()),
                OR => Value::Bool(a.is_truthy() || b.is_truthy()),
                _ => unreachable!(),
            });
        }
        BITAND | BITOR | BITXOR | SHL | SHR => {
            // Int operands only; shift count 0..=63, checked left shift (#425).
            use crate::arithmetic::BitOp;
            let b = pop!();
            let a = pop!();
            let op = match opcode {
                BITAND => BitOp::And,
                BITOR => BitOp::Or,
                BITXOR => BitOp::Xor,
                SHL => BitOp::Shl,
                _ => BitOp::Shr,
            };
            push!(crate::arithmetic::bitwise_values(op, &a, &b)?);
        }
        BITNOT => {
            let a = pop!();
            push!(crate::arithmetic::bitnot_value(&a)?);
        }
        NOT => {
            let v = pop!();
            push!(Value::Bool(!v.is_truthy()));
        }
        TYPEOF => {
            let v = pop!();
            let name = crate::cosm_rt::type_name(&v).unwrap_or_else(|| v.type_name().to_string());
            push!(Value::Str(name));
        }
        CAST => {
            let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let type_name = program
                .consts
                .get(idx)
                .ok_or(VmError::ConstOutOfRange(idx))?
                .clone();
            let v = pop!();
            match type_name.as_str() {
                "str" | "string" => push!(Value::Str(v.as_text())),
                "int" | "i64" => match v {
                    Value::Int(_) => push!(v),
                    Value::Float(f) => push!(Value::Int(f as i64)),
                    Value::Str(s) => push!(Value::Int(s.parse().unwrap_or(0))),
                    Value::Bool(b) => push!(Value::Int(if b { 1 } else { 0 })),
                    _ => push!(Value::Int(0)),
                },
                "float" | "f64" => match v {
                    Value::Float(_) => push!(v),
                    Value::Int(i) => push!(Value::Float(i as f64)),
                    Value::Str(s) => push!(Value::Float(s.parse().unwrap_or(0.0))),
                    Value::Bool(b) => push!(Value::Float(if b { 1.0 } else { 0.0 })),
                    _ => push!(Value::Float(0.0)),
                },
                "bool" => push!(Value::Bool(v.is_truthy())),
                _ => push!(v),
            }
        }
        NEW_ARRAY => {
            let count = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let mut vals = Vec::with_capacity(count);
            for _ in 0..count {
                vals.push(pop!());
            }
            vals.reverse();
            push!(Value::new_array(vals));
        }
        ARR_GET => {
            let idx_v = pop!();
            let arr_v = pop!();
            match arr_v {
                Value::Map(map_rc) => {
                    let key = crate::map_ops::map_key_string(&idx_v)?;
                    push!(crate::map_ops::map_get(&map_rc.borrow(), &key)?);
                }
                Value::Record(r) => match crate::cosm_rt::index_get(&r, &idx_v)? {
                    crate::cosm_rt::IndexAccess::Done(v) => push!(v),
                    crate::cosm_rt::IndexAccess::Call { call, .. } => {
                        call_accessor!(call, crate::vm::RetValue::Keep)
                    }
                },
                Value::Array(arr_rc) => {
                    let v = array_get(&arr_rc.borrow(), &idx_v)?;
                    push!(v);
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
                    push!(Value::Str(ch));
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
            let val = pop!();
            let idx_v = pop!();
            let arr_v = pop!();
            match arr_v {
                Value::Map(map_rc) => {
                    let key = crate::map_ops::map_key_string(&idx_v)?;
                    map_rc.borrow_mut().insert(key, val);
                    push!(Value::Map(map_rc));
                }
                rec @ Value::Record(_) => {
                    let key = crate::map_ops::map_key_string(&idx_v)?;
                    set_member!(&rec, &key, val, rec.clone());
                    push!(rec);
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
                    push!(Value::Array(arr_rc));
                }
            }
        }
        ARR_LEN => {
            let v = pop!();
            match v {
                Value::Array(arr_rc) => {
                    let len = arr_rc.borrow().len();
                    push!(Value::Int(len as i64));
                }
                // CRUSH-114: len() accepts strings (byte length, shared with
                // str.len and every other backend via crate::str_len).
                Value::Str(s) => {
                    push!(Value::Int(crate::str_len::str_len(&s)));
                }
                other => {
                    return Err(VmError::TypeError {
                        expected: "array or string",
                        got: other.type_name(),
                    });
                }
            }
        }
        ARR_PUSH => {
            let val = pop!();
            let arr_rc = need_array(pop!())?;
            arr_rc.borrow_mut().push(val);
            push!(Value::Array(arr_rc));
        }
        ARR_POP => {
            let arr_rc = need_array(pop!())?;
            let val = arr_rc.borrow_mut().pop().unwrap_or(Value::Null);
            push!(Value::Array(arr_rc.clone()));
            push!(val);
        }
        NEW_TUPLE => {
            let count = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let mut vals = Vec::with_capacity(count);
            for _ in 0..count {
                vals.push(pop!());
            }
            vals.reverse();
            push!(Value::new_tuple(vals));
        }
        TUPLE_PUSH => {
            let val = pop!();
            let mut t = need_tuple(pop!())?;
            t.push(val);
            push!(Value::Tuple(t));
        }
        NEW_LIST => {
            let count = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let mut vals = Vec::with_capacity(count);
            for _ in 0..count {
                vals.push(pop!());
            }
            vals.reverse();
            push!(Value::new_list(vals));
        }
        LIST_PUSH => {
            let val = pop!();
            let l_rc = need_list(pop!())?;
            l_rc.borrow_mut().push_back(val);
            push!(Value::List(l_rc));
        }
        NEW_VECTOR => {
            let count = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let mut vals = Vec::with_capacity(count);
            for _ in 0..count {
                vals.push(pop!());
            }
            vals.reverse();
            push!(Value::new_vector(vals));
        }
        VECTOR_PUSH => {
            let val = pop!();
            let v_rc = need_vector(pop!())?;
            v_rc.borrow_mut().push(val);
            push!(Value::Vector(v_rc));
        }
        NEW_SET => {
            let count = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let mut vals = Vec::with_capacity(count);
            for _ in 0..count {
                vals.push(pop!());
            }
            vals.reverse();
            push!(Value::new_set(vals));
        }
        SET_PUSH => {
            let val = pop!();
            let s_rc = need_set(pop!())?;
            s_rc.borrow_mut().push(val);
            push!(Value::Set(s_rc));
        }
        MAP_KEYS => {
            let val = pop!();
            match val {
                Value::Map(m) => {
                    // Insertion order (MapStore is an IndexMap).
                    let keys: Vec<String> = m.borrow().keys().cloned().collect();
                    let key_vals: Vec<Value> = keys.into_iter().map(Value::Str).collect();
                    push!(Value::new_array(key_vals));
                }
                Value::Record(r) => push!(crate::cosm_rt::keys(&r)),
                // Arrays and strings pass through unchanged
                other => push!(other),
            }
        }
        LOAD => {
            let slot = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap());
            let v = call_stack
                .last()
                .unwrap()
                .memory
                .get(&slot)
                .ok_or(VmError::UninitSlot(slot))?
                .clone();
            push!(v);
        }
        STORE => {
            let slot = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap());
            let v = pop!();
            call_stack.last_mut().unwrap().memory.insert(slot, v);
        }
        JMP | JZ | JNZ => {
            let target = u32::from_be_bytes(code[ip + 1..ip + 5].try_into().unwrap()) as usize;
            if target > n {
                return Err(VmError::BadJump(target));
            }
            let take = match opcode {
                JMP => true,
                JZ => !pop!().is_truthy(),
                JNZ => pop!().is_truthy(),
                _ => unreachable!(),
            };
            if take {
                thread.ip = target;
                return Ok(StepAction::Jump);
            }
        }
        PRINT => {
            let v = pop!();
            let s = render_hooked!(v).unwrap_or(v).as_text();
            *out_len += s.len();
            if *out_len > quotas.max_output {
                return Err(VmError::OutputQuota(quotas.max_output));
            }
            crate::block_capture::emit(captures, out_parts, s);
        }
        CAP_CALL => {
            let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let argc = code[ip + 3] as usize;
            let cap = program
                .consts
                .get(idx)
                .ok_or(VmError::ConstOutOfRange(idx))?
                .clone();
            let mut args = Vec::with_capacity(argc);
            for _ in 0..argc {
                args.push(pop!());
            }
            args.reverse();
            if crate::cosm_rt::is_text_cap(&cap) {
                for a in args.iter_mut() {
                    if let Some(text) = render_hooked!(a) {
                        *a = text;
                    }
                }
            }
            if crate::cosm_rt::is_index_cap(&cap, &args) {
                let access = check_cap_permitted(&cap, declared.contains(cap.as_str()), quotas)
                    .and_then(|()| crate::cosm_rt::index_cap(&cap, &args));
                // CRUSH-165 hook: an index cap's outcome.
                #[cfg(feature = "transcript")]
                crate::transcript::active::cap(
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
                    crate::cosm_rt::IndexAccess::Done(v) => push!(v),
                    crate::cosm_rt::IndexAccess::Call { call, after } => {
                        let on_ret = match after {
                            Some(v) => crate::vm::RetValue::Replace(v),
                            None => crate::vm::RetValue::Keep,
                        };
                        call_accessor!(call, on_ret);
                    }
                }
                return Ok(StepAction::Continue);
            }
            let args = crate::cosm_rt::cap_args(&cap, args)?;
            if cap == "parallel_map" {
                // Needs the program to start workers, so it isn't in dispatch_cap.
                let mapped = check_cap_permitted(&cap, declared.contains(cap.as_str()), quotas)
                    .and_then(|()| parallel_map(program, quotas, &args));
                // CRUSH-165 hook: parallel_map's results (its workers aren't transcribed).
                #[cfg(feature = "transcript")]
                crate::transcript::active::cap(
                    &cap,
                    &args,
                    match &mapped {
                        Ok((_, results)) => crate::transcript::CapOutcome::Value(results),
                        Err(e) => crate::transcript::CapOutcome::Error(e),
                    },
                );
                let (output, results) = mapped?;
                // Items share the main VM's deadline (#422); an item that hit
                // it fails the call, and this also catches a deadline that
                // passed just as the last item finished.
                if crate::wall::remaining().is_some_and(|r| r.is_zero()) {
                    let limit_ms = crate::wall::limit_ms().unwrap_or(quotas.max_wall_time_ms);
                    return Err(crate::wall::expired(limit_ms));
                }
                if !output.is_empty() {
                    *out_len += output.len();
                    if *out_len > quotas.max_output {
                        return Err(VmError::OutputQuota(quotas.max_output));
                    }
                    crate::block_capture::emit(captures, out_parts, output);
                }
                push!(results);
            } else if crate::channel::is_chan_cap(&cap) {
                check_cap_permitted(&cap, declared.contains(cap.as_str()), quotas)?;
                return Ok(StepAction::ChanCall(cap, args));
            } else if crate::xchan::is_xchan_cap(&cap) {
                check_cap_permitted(&cap, declared.contains(cap.as_str()), quotas)?;
                return Ok(StepAction::XChanCall(cap, args));
            } else if crate::worker::is_thread_cap(&cap) {
                check_cap_permitted(&cap, declared.contains(cap.as_str()), quotas)?;
                return Ok(StepAction::ThreadCall(cap, args));
            } else if cap == "task.cancel" {
                check_cap_permitted(&cap, declared.contains(cap.as_str()), quotas)?;
                return Ok(StepAction::TaskCancel(args));
            } else if !capabilities().contains_key(cap.as_str())
                && let Some(handler) = host_caps.and_then(|h| h.get(&cap))
            {
                #[cfg(feature = "transcript")]
                let recorded_args = args.clone();
                let precheck = check_cap_permitted(&cap, declared.contains(cap.as_str()), quotas)
                    .and_then(|()| {
                        let spec = handler.spec();
                        if let Some(expected) = spec.argc
                            && args.len() != expected
                        {
                            return Err(VmError::CapArity {
                                cap: cap.clone(),
                                expected,
                                got: args.len(),
                            });
                        }
                        crate::wall::remaining_ms_checked(quotas.max_wall_time_ms)
                    });
                let deadline_ms = match precheck {
                    Ok(ms) => ms,
                    Err(e) => {
                        #[cfg(feature = "transcript")]
                        crate::transcript::active::cap(
                            &cap,
                            &recorded_args,
                            crate::transcript::CapOutcome::Error(&e),
                        );
                        return Err(e);
                    }
                };
                match handler.start_async(args, deadline_ms) {
                    crate::host::HostCapPoll::Ready(res) => {
                        let mapped = map_host_cap_result(&cap, quotas.max_wall_time_ms, res);
                        #[cfg(feature = "transcript")]
                        crate::transcript::active::cap(
                            &cap,
                            &recorded_args,
                            match &mapped {
                                Ok(v) => crate::transcript::CapOutcome::Value(v),
                                Err(e) => crate::transcript::CapOutcome::Error(e),
                            },
                        );
                        push!(mapped?);
                    }
                    crate::host::HostCapPoll::Pending { op, wake_at } => {
                        return Ok(StepAction::ParkCap {
                            cap_name: cap,
                            #[cfg(feature = "transcript")]
                            recorded_args,
                            op,
                            wake_at,
                        });
                    }
                }
            } else {
                // CRUSH-165: `dispatch_cap` consumes the args; keep a copy to hash.
                #[cfg(feature = "transcript")]
                let recorded_args = args.clone();
                let result = dispatch_cap(
                    &cap,
                    args,
                    declared,
                    quotas,
                    out_parts,
                    out_len,
                    err_parts,
                    host_caps,
                    captures,
                    call_stack.len(),
                );
                // CRUSH-165 hook: every other CAP_CALL (built-in and host caps).
                #[cfg(feature = "transcript")]
                crate::transcript::active::cap(
                    &cap,
                    &recorded_args,
                    crate::transcript::CapOutcome::of(&result),
                );
                if let Some(v) = result? {
                    push!(v);
                }
            }
        }
        CALL => {
            let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let fname = program
                .consts
                .get(idx)
                .ok_or(VmError::ConstOutOfRange(idx))?;
            let entry = func_entry
                .get(fname.as_str())
                .copied()
                .ok_or_else(|| VmError::UnknownFunction(fname.clone()))?;
            if call_stack.len() >= quotas.max_call_depth {
                return Err(VmError::CallDepthQuota(quotas.max_call_depth));
            }
            call_stack.push(Frame {
                return_ip: Some(next_ip),
                memory: crate::vm::FrameSlots::new(),
                on_ret: crate::vm::RetValue::Keep,
            });
            thread.ip = entry;
            return Ok(StepAction::Jump);
        }
        MAKE_CLOSURE => {
            let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let (arity, ncap) = (code[ip + 3], code[ip + 4] as usize);
            let fname = program
                .consts
                .get(idx)
                .ok_or(VmError::ConstOutOfRange(idx))?;
            if !func_entry.contains_key(fname.as_str()) {
                return Err(VmError::UnknownFunction(fname.clone()));
            }
            let mut captured = Vec::with_capacity(ncap);
            for _ in 0..ncap {
                captured.push(pop!());
            }
            captured.reverse();
            push!(Value::Func(std::rc::Rc::new(crate::vm::FuncValue {
                name: fname.clone(),
                arity,
                captured,
            })));
        }
        CELL_NEW => {
            let v = pop!();
            push!(Value::Cell(std::rc::Rc::new(std::cell::RefCell::new(v))));
        }
        CELL_GET => {
            let c = crate::vm::cell(&pop!())?;
            let v = c.borrow().clone();
            push!(v);
        }
        CELL_SET => {
            // Stack: value, then the cell on top.
            let c = crate::vm::cell(&pop!())?;
            *c.borrow_mut() = pop!();
        }
        CALL_VALUE => {
            // Stack: args (pushed last-first, as for CALL), then the callee.
            let argc = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let func = crate::vm::callable(&pop!(), argc)?;
            let entry = func_entry
                .get(func.name.as_str())
                .copied()
                .ok_or_else(|| VmError::UnknownFunction(func.name.clone()))?;
            if call_stack.len() >= quotas.max_call_depth {
                return Err(VmError::CallDepthQuota(quotas.max_call_depth));
            }
            // Captured values are the callee's leading parameters, so they go
            // on top: its first `store` pops the first one.
            for v in func.captured.iter().rev() {
                push!(v.clone());
            }
            call_stack.push(Frame {
                return_ip: Some(next_ip),
                memory: crate::vm::FrameSlots::new(),
                on_ret: crate::vm::RetValue::Keep,
            });
            thread.ip = entry;
            return Ok(StepAction::Jump);
        }
        CALL_VALUE_APPLY => {
            // Stack: callee, then its argument array.
            let args = match pop!() {
                Value::Array(values) => values.borrow().clone(),
                other => return Err(VmError::ApplyArgsType(other.type_name())),
            };
            let func = crate::vm::callable(&pop!(), args.len())?;
            let entry = func_entry
                .get(func.name.as_str())
                .copied()
                .ok_or_else(|| VmError::UnknownFunction(func.name.clone()))?;
            if call_stack.len() >= quotas.max_call_depth {
                return Err(VmError::CallDepthQuota(quotas.max_call_depth));
            }
            for value in args.iter().rev() {
                push!(value.clone());
            }
            for value in func.captured.iter().rev() {
                push!(value.clone());
            }
            call_stack.push(Frame {
                return_ip: Some(next_ip),
                memory: crate::vm::FrameSlots::new(),
                on_ret: crate::vm::RetValue::Keep,
            });
            thread.ip = entry;
            return Ok(StepAction::Jump);
        }
        RET => {
            let frame = call_stack.pop().expect("call stack invariant");
            // A `return` from inside a `try` leaves its handler behind; it must
            // not catch a later throw in the caller.
            try_stack.retain(|h| h.call_depth <= call_stack.len());
            match frame.return_ip {
                None => {
                    return Ok(StepAction::Done(stack.pop()));
                }
                Some(ret) => {
                    // An accessor frame (CRUSH-285 review): its return
                    // value stands where the member op's result belongs,
                    // adjusted per the frame (see `RetValue`).
                    match frame.on_ret {
                        crate::vm::RetValue::Keep => {}
                        crate::vm::RetValue::Drop => {
                            stack.pop();
                        }
                        crate::vm::RetValue::Replace(v) => {
                            stack.pop();
                            stack.push(v);
                        }
                    }
                    thread.ip = ret;
                    return Ok(StepAction::Jump);
                }
            }
        }
        EXEC_LANG => {
            let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let spec_json = program
                .consts
                .get(idx)
                .ok_or(VmError::ConstOutOfRange(idx))?
                .clone();
            let spec: HashMap<String, serde_json::Value> = serde_json::from_str(&spec_json)
                .map_err(|_| VmError::UnknownCap("exec_lang: invalid args JSON".to_string()))?;
            let lang = spec.get("lang").and_then(|v| v.as_str()).unwrap_or("?");
            let code_str = spec.get("code").and_then(|v| v.as_str()).unwrap_or("");
            let crush_line = spec
                .get("crush_line")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32);
            let var_count = spec.get("var_count").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let mut var_names: Vec<String> = Vec::with_capacity(var_count);
            let mut var_values: Vec<Value> = Vec::with_capacity(var_count);
            for i in 0..var_count {
                let key = format!("var_{}", i);
                if let Some(name) = spec.get(&key).and_then(|v| v.as_str()) {
                    var_names.push(name.to_string());
                    var_values.push(pop!());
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
            // Validate the language is registered BEFORE the capability gate below — an unknown
            // language should fail with "no executor registered", not a confusing "missing
            // capability for a language that doesn't exist" (preserves pre-CRUSH-20 error
            // ordering; `run_exec_lang_stdout` re-checks this internally too, cheaply).
            resolve_lang_binary(lang).ok_or_else(|| {
                VmError::UnknownCap(format!("no executor registered for language '{lang}'"))
            })?;
            // CAPABILITY GATE. A polyglot block spawns a real interpreter with the host process's
            // full authority — `@python { import os; os.system(...) }` is arbitrary code exec. In a
            // capability-based language that MUST be granted, exactly like fs.read or net.get.
            // The grant is `polyglot.<lang>` in the host-caps registry (crush-run: --polyglot;
            // exo-light: derived from the CapabilitySet). No grant → refuse, loudly.
            // The gate is a capability like any other: declared in the manifest (the compiler
            // declares it for every block) and inside the embedder's `allowed_caps` (CRUSH-226).
            let gate = polyglot_gate_name(lang);
            check_cap_permitted(&gate, declared.contains(gate.as_str()), quotas)?;
            if host_caps.map(|h| h.get(&gate).is_none()).unwrap_or(true) {
                return Err(VmError::UnknownCap(format!(
                    "@{lang} requires the '{gate}' capability (run with --polyglot to grant it); refusing to spawn"
                )));
            }
            let env_vars: Vec<(String, String)> = var_names
                .iter()
                .zip(var_values.iter())
                .map(|(name, val)| Ok((name.clone(), value_to_polyglot_env(lang, val)?)))
                .collect::<Result<Vec<_>, VmError>>()?;
            // CRUSH-271: the embedder's executor runs the block when it set
            // one (the grant check above has already passed); otherwise the
            // built-in `SubprocessExecutor`. Every green task shares this
            // `host_caps`, so spawned tasks use the same executor.
            let outputs = crate::lang_exec::declared_outputs(&spec);
            let request = crate::lang_exec::PolyglotRequest {
                lang,
                code: code_str,
                vars: &env_vars,
                outputs: &outputs,
                deps: &deps,
                gate: &gate,
                deadline_ms: crate::wall::remaining_ms_checked(quotas.max_wall_time_ms)?,
                crush_line,
            };
            let executor = host_caps
                .and_then(|h| h.polyglot_executor())
                .map(|e| e.as_ref());
            let outcome = crate::lang_exec::run_block(executor, &request);
            // CRUSH-165 hook: the polyglot block, as cap `polyglot.<lang>`.
            #[cfg(feature = "transcript")]
            crate::transcript::record_exec_lang(
                &mut |name, args, outcome| crate::transcript::active::cap(name, args, outcome),
                &gate,
                lang,
                code_str,
                &env_vars,
                outcome
                    .as_ref()
                    .map(|o| (o.visible.as_str(), &o.result_value)),
            );
            let outcome = outcome?;
            *out_len += outcome.visible.len();
            if *out_len > quotas.max_output {
                return Err(VmError::OutputQuota(quotas.max_output));
            }
            crate::block_capture::emit(captures, out_parts, outcome.visible);
            // Push the declared outputs in reverse so the first `store` the
            // compiler emits (for `out_0`) sees the first declared value on
            // top of the stack (CRUSH-270 multi-output protocol).
            let out_values = exec_lang_outputs(&spec, &outcome.result_value, lang)?;
            for value in out_values.into_iter().rev() {
                push!(value);
            }
        }
        AI_QUERY | AI_SYNTHESIZE | AI_AGENT_DELEGATION | AI_SEMANTIC_MATCH | AI_LEARNING_LOOP
        | AI_CONTEXT_AWARE | AI_TOOLCHAIN | AI_GOAL_DECLARATION | AI_PROGRESS_UPDATE
        | AI_KNOWLEDGE_SHARING => {
            // CRUSH-32/156: gate the AI opcodes through `host_caps.get("ai_native.<kind>")`
            // with the compiled payload + stack operands (`crate::ai_args` is
            // the shared contract). Ungranted → `VmError::CapDenied` (CRUSH-234); operands are still
            // consumed before the check.
            let kind = bytecode::ai_native_kind_for_opcode(opcode)
                .expect("AI opcode byte in combined match arm must map to a known kind");
            let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let raw = program
                .consts
                .get(idx)
                .ok_or(VmError::ConstOutOfRange(idx))?;
            let payload = crate::ai_args::parse_payload(raw)?;
            let n = crate::ai_args::stack_argc(&payload);
            if stack.len() < n {
                return Err(VmError::StackUnderflow);
            }
            let operands = stack.split_off(stack.len() - n);
            #[cfg(feature = "transcript")]
            let recorded_args: Vec<Value> = std::iter::once(Value::Str(raw.clone()))
                .chain(operands.iter().cloned())
                .collect();
            let value = crate::ai_args::dispatch(
                kind,
                &payload,
                operands,
                host_caps,
                quotas,
                crate::wall::remaining_ms_checked(quotas.max_wall_time_ms)?,
            );
            // CRUSH-165 hook: an AI opcode, as cap `ai_native.<kind>`.
            #[cfg(feature = "transcript")]
            crate::transcript::active::cap(
                &format!("ai_native.{kind}"),
                &recorded_args,
                crate::transcript::CapOutcome::of_value(&value),
            );
            push!(value?);
        }
        // CRUSH-33 Commit 2: combined DOM arm mirroring the AI arm above.
        // Gates DOM opcodes through `host_caps.get("dom_native.<kind>")` and
        // pushes the `Value::Map({ok, kind, echo})` stub returned by
        // `crush-lang-sdk::dom_native`. Slots are 0x9A-0x9F (CRUD/nav) and
        // 0xB5-0xB8 (parent/attr/text/event) per CRUSH-33 Commit 1; the
        // `dom_native_kind_for_opcode` switch in `crush_vm/src/bytecode.rs`
        // maps slot -> kind, and `dom_native::KINDS` in `crush-lang-sdk`
        // is the single source of truth for both surfaces.
        // GitHub issue #378 (CRUSH-234's AI fix, mirrored): ungranted is a
        // named `VmError::CapDenied` (`crate::dom_args`) — not a silent
        // null — and a granted handler's error propagates. The opcode's
        // string operand is not passed to handlers on any tier today
        // (`dom_args::dispatch` documents the gap).
        DOM_QUERY | DOM_GET | DOM_SET | DOM_CREATE | DOM_REMOVE | DOM_CHILD | DOM_PARENT
        | DOM_ATTR | DOM_TEXT | DOM_EVENT => {
            let kind = bytecode::dom_native_kind_for_opcode(opcode)
                .expect("DOM opcode byte in combined match arm must map to a known kind");
            let value = crate::dom_args::dispatch(
                kind,
                host_caps,
                quotas,
                crate::wall::remaining_ms_checked(quotas.max_wall_time_ms)?,
            );
            // CRUSH-165 hook: a DOM opcode, as cap `dom_native.<kind>`.
            #[cfg(feature = "transcript")]
            crate::transcript::active::cap(
                &format!("dom_native.{kind}"),
                &[],
                crate::transcript::CapOutcome::of_value(&value),
            );
            push!(value?);
        }
        ENTER_TRY => {
            let target = u32::from_be_bytes(code[ip + 1..ip + 5].try_into().unwrap()) as usize;
            if target > n {
                return Err(VmError::BadJump(target));
            }
            try_stack.push(crate::vm::TryHandler {
                handler_ip: target,
                call_depth: call_stack.len(),
                stack_len: stack.len(),
            });
        }
        EXIT_TRY => {
            try_stack.pop();
        }
        THROW => {
            let err_val = pop!();
            // A throw out of an inline-lowered polyglot block fails the block,
            // as a failing EXEC_LANG does: fatal, its output dropped (#312).
            let handler_depth = try_stack.last().map(|h| h.call_depth);
            if let Some(err) =
                crate::block_capture::escaping_throw(captures, handler_depth, &err_val)
            {
                return Err(err);
            }
            if let Some(handler) = try_stack.pop() {
                // Unwind to the frame and stack height that entered the try.
                call_stack.truncate(handler.call_depth);
                stack.truncate(handler.stack_len);
                thread.ip = handler.handler_ip;
                push!(err_val);
                return Ok(StepAction::Jump);
            }
            return Err(VmError::Uncaught(err_val.as_text()));
        }
        STR_CONTAINS | STR_STARTS_WITH | STR_ENDS_WITH => {
            let needle = pop!();
            let haystack = pop!();
            let haystack_str = haystack.as_text();
            let pattern_str = needle.as_text();
            let res = match opcode {
                STR_CONTAINS => haystack_str.contains(&pattern_str),
                STR_STARTS_WITH => haystack_str.starts_with(&pattern_str),
                STR_ENDS_WITH => haystack_str.ends_with(&pattern_str),
                _ => unreachable!(),
            };
            push!(Value::Bool(res));
        }
        STR_TO_UPPER | STR_TO_LOWER | STR_TRIM => {
            let s = pop!();
            let text = s.as_text();
            let res = match opcode {
                STR_TO_UPPER => text.to_uppercase(),
                STR_TO_LOWER => text.to_lowercase(),
                STR_TRIM => text.trim().to_string(),
                _ => unreachable!(),
            };
            push!(Value::Str(res));
        }
        STR_SPLIT => {
            let delim = pop!();
            let s = pop!();
            let text = s.as_text();
            let d = delim.as_text();
            let parts: Vec<Value> = if d.is_empty() {
                text.chars().map(|c| Value::Str(c.to_string())).collect()
            } else {
                text.split(&d).map(|p| Value::Str(p.to_string())).collect()
            };
            push!(Value::new_array(parts));
        }
        STR_REPLACE => {
            let to = pop!();
            let from = pop!();
            let s = pop!();
            push!(Value::Str(
                s.as_text().replace(&from.as_text(), &to.as_text())
            ));
        }
        STR_JOIN => {
            let delim = pop!();
            let arr_v = pop!();
            let d = delim.as_text();
            match arr_v {
                Value::Array(elems) => {
                    let parts: Vec<String> = elems.borrow().iter().map(|v| v.as_text()).collect();
                    push!(Value::Str(parts.join(&d)));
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
            let end_v = pop!();
            let start_v = pop!();
            push!(crate::make_range::make_range_values(&[start_v, end_v])?);
        }
        NEW_OBJ => {
            push!(Value::new_map(std::collections::HashMap::new()));
        }
        SET_FIELD => {
            let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let field = program
                .consts
                .get(idx)
                .ok_or(VmError::ConstOutOfRange(idx))?
                .clone();
            let val = pop!();
            let map_rc = match pop!() {
                Value::Map(m) => m,
                // A struct instance (COSM K1.4): SET_MEMBER.
                rec @ Value::Record(_) => {
                    set_member!(&rec, &field, val, rec.clone());
                    push!(rec);
                    return Ok(StepAction::Continue);
                }
                other => {
                    return Err(VmError::TypeError {
                        expected: "map",
                        got: other.type_name(),
                    });
                }
            };
            map_rc.borrow_mut().insert(field, val);
            push!(Value::Map(map_rc));
        }
        GET_FIELD => {
            let idx = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let field = program
                .consts
                .get(idx)
                .ok_or(VmError::ConstOutOfRange(idx))?
                .clone();
            let map_rc = match pop!() {
                Value::Map(m) => m,
                // A struct instance (COSM K1.4): GET_MEMBER, but a name the
                // instance doesn't have reads `null`, as on a map.
                target @ (Value::Record(_) | Value::Kind(_)) => {
                    push!(get_member!(&target, &field, false));
                    return Ok(StepAction::Continue);
                }
                other => {
                    return Err(VmError::TypeError {
                        expected: "map",
                        got: other.type_name(),
                    });
                }
            };
            let val = map_rc.borrow().get(&field).cloned().unwrap_or(Value::Null);
            push!(val);
        }
        // ── COSM K1.4 (CRUSH-zorro-43): the generic member ops (`cosm_rt`) ──
        GET_MEMBER => {
            let name = const_str!();
            let target = pop!();
            push!(get_member!(&target, &name, true));
        }
        SET_MEMBER => {
            let name = const_str!();
            let val = pop!();
            let target = pop!();
            set_member!(&target, &name, val, target.clone());
            push!(target);
        }
        HAS_MEMBER => {
            let name = const_str!();
            let target = pop!();
            push!(Value::Bool(crate::cosm_rt::has_member(&target, &name)?));
        }
        DEL_MEMBER => {
            let name = const_str!();
            let target = pop!();
            crate::cosm_rt::del_member(&target, &name)?;
            push!(target);
        }
        CALL_MEMBER => {
            let name = const_str!();
            let argc = code[ip + 3] as usize;
            let recv = pop!();
            match crate::cosm_rt::call_member(&recv, &name, argc)? {
                crate::cosm_rt::MemberCall::Call(callee) => call_fn!(callee),
                crate::cosm_rt::MemberCall::Done(v) => push!(v),
                crate::cosm_rt::MemberCall::Builtin => {
                    let mut args = Vec::with_capacity(argc);
                    for _ in 0..argc {
                        args.push(pop!());
                    }
                    push!(crate::receiver_builtins::call_array_member(
                        &recv, &name, &args
                    )?);
                }
            }
        }
        // CRUSH-277 D8: a class name as a value.
        LOAD_KIND => {
            let kind = kinds.get(&const_str!())?.clone();
            push!(Value::Kind(kind));
        }
        CONSTRUCT => {
            let kind = kinds.get(&const_str!())?.clone();
            let argc = code[ip + 3] as usize;
            let base = stack
                .len()
                .checked_sub(argc)
                .ok_or(VmError::StackUnderflow)?;
            // First argument first (they were pushed last-first).
            let args: Vec<Value> = stack[base..].iter().rev().cloned().collect();
            match crate::cosm_rt::construct(&kind, &args)? {
                crate::cosm_rt::Construction::Done(v) => {
                    stack.truncate(base);
                    push!(v);
                }
                crate::cosm_rt::Construction::Call { instance, callee } => {
                    // An initialiser's instance stays below the arguments; the
                    // `POP` after this instruction drops its return value.
                    if let Some(instance) = instance {
                        if stack.len() >= quotas.max_stack {
                            return Err(VmError::StackQuota(quotas.max_stack));
                        }
                        stack.insert(base, instance);
                    }
                    call_fn!(callee)
                }
            }
        }
        NEW_RECORD => {
            let kind = kinds.get(&const_str!())?;
            push!(crate::cosm_rt::new_record(kind));
        }
        GET_SLOT | SET_SLOT => {
            let slot = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let val = if opcode == SET_SLOT {
                Some(pop!())
            } else {
                None
            };
            let target = pop!();
            let Value::Record(r) = &target else {
                return Err(VmError::TypeError {
                    expected: "record",
                    got: target.type_name(),
                });
            };
            match val {
                Some(v) => {
                    r.set_slot(slot, v)?;
                    push!(target);
                }
                None => push!(r.slot(slot)?),
            }
        }
        IS_KIND => {
            let name = const_str!();
            let v = pop!();
            push!(Value::Bool(crate::cosm_rt::is_kind(&v, &name)));
        }
        COPY => {
            let v = pop!();
            push!(crate::cosm_rt::copy_value(&v));
        }
        SPAWN => {
            let argc = u16::from_be_bytes(code[ip + 1..ip + 3].try_into().unwrap()) as usize;
            let callee = pop!();
            let mut args = Vec::with_capacity(argc);
            for _ in 0..argc {
                args.push(pop!());
            }
            args.reverse();
            let fn_name = spawn_target(callee, argc, &mut args)?;
            return Ok(StepAction::Spawn(fn_name, args));
        }
        YIELD => {
            thread.yielded = true;
        }
        AWAIT => {
            let handle = pop!();
            if let Value::Handle(target_id) = handle {
                thread.wait = WaitState::Task(target_id);
                // Scheduler will skip this thread until target finishes
                return Ok(StepAction::Continue);
            }
            // Not a handle: `await v` returns `v` itself (JS semantics, issue
            // #251) — pop it and push it straight back, unchanged.
            push!(handle);
        }
        HALT => {
            return Ok(StepAction::Finish(VmResult {
                output: out_parts.concat(),
                stderr: err_parts.concat(),
                steps: thread.steps,
                halted: true,
                stack: stack.clone(),
                return_value: None,
            }));
        }
        _ => return Err(VmError::UnknownOpcode(opcode, ip)),
    }

    Ok(StepAction::Continue)
}

// ---- helper functions (inlined from vm.rs for independence) ----


pub(crate) fn need_array(v: Value) -> Result<std::rc::Rc<std::cell::RefCell<Vec<Value>>>, VmError> {
    match v {
        Value::Array(a) => Ok(a),
        other => Err(VmError::TypeError {
            expected: "array",
            got: other.type_name(),
        }),
    }
}

pub(crate) fn need_tuple(v: Value) -> Result<Vec<Value>, VmError> {
    match v {
        Value::Tuple(t) => Ok(t),
        other => Err(VmError::TypeError {
            expected: "tuple",
            got: other.type_name(),
        }),
    }
}

pub(crate) fn need_list(
    v: Value,
) -> Result<std::rc::Rc<std::cell::RefCell<std::collections::LinkedList<Value>>>, VmError> {
    match v {
        Value::List(l) => Ok(l),
        other => Err(VmError::TypeError {
            expected: "list",
            got: other.type_name(),
        }),
    }
}

pub(crate) fn need_vector(
    v: Value,
) -> Result<std::rc::Rc<std::cell::RefCell<Vec<Value>>>, VmError> {
    match v {
        Value::Vector(v_rc) => Ok(v_rc),
        other => Err(VmError::TypeError {
            expected: "vector",
            got: other.type_name(),
        }),
    }
}

pub(crate) fn need_set(v: Value) -> Result<std::rc::Rc<std::cell::RefCell<Vec<Value>>>, VmError> {
    match v {
        Value::Set(s) => Ok(s),
        other => Err(VmError::TypeError {
            expected: "set",
            got: other.type_name(),
        }),
    }
}

pub(crate) fn need_array_index(v: &Value) -> Result<i64, VmError> {
    match v {
        Value::Int(i) => Ok(*i),
        other => Err(VmError::BadIndex(other.type_name())),
    }
}

/// `arr[idx_v]` with the `index` op's contract: a negative index counts from
/// the end, out of range is `ArrayBounds`, a non-Int index is `BadIndex`.
/// Shared by `ARR_GET` and the `arr_get` capability on both CVM1 engines
/// (#446: the capability used to read slot 0 for a non-Int index and `null`
/// for a negative or out-of-range one).
pub(crate) fn array_get(arr: &[Value], idx_v: &Value) -> Result<Value, VmError> {
    let idx = need_array_index(idx_v)?;
    Ok(arr[wrap_index(idx, arr.len())?].clone())
}

pub(crate) fn wrap_index(idx: i64, len: usize) -> Result<usize, VmError> {
    let ilen = len as i64;
    if idx >= -ilen && idx < ilen {
        Ok(if idx < 0 {
            (ilen + idx) as usize
        } else {
            idx as usize
        })
    } else {
        Err(VmError::ArrayBounds { index: idx, len })
    }
}

/// What SPAWN starts (CRUSH-251 step 5): a function named by a string, or a
/// function value — whose captured values become the task's leading
/// parameters (on top of `args`, which are bottom → top). Green tasks share
/// this VM, so captured cells are shared with the task as they are.
pub(crate) fn spawn_target(
    callee: Value,
    argc: usize,
    args: &mut Vec<Value>,
) -> Result<String, VmError> {
    match callee {
        Value::Str(name) => Ok(name),
        func @ Value::Func(_) => {
            let func = crate::vm::callable(&func, argc)?;
            args.extend(func.captured.iter().rev().cloned());
            Ok(func.name.clone())
        }
        other => Err(VmError::NotCallable(other.type_name())),
    }
}

/// One parallel_map item in a fresh VM (no host capabilities), with the
/// worker thread's captured values.
fn run_item(
    program: &crate::bytecode::Program,
    quotas: &Quotas,
    worker: &mut crate::parallel::Worker,
    function: &str,
    i: usize,
) -> crate::parallel::ItemResult {
    // A worker is share-nothing: its instructions are not part of the
    // caller's transcript, only the `parallel_map` cap event is (CRUSH-165).
    // This matters on the sequential (same-thread) path.
    #[cfg(feature = "transcript")]
    let paused = crate::transcript::active::Scope::enter(None);
    let result = run_from(
        program,
        quotas,
        None,
        None,
        None,
        Some((function, worker.stack(i))),
    );
    #[cfg(feature = "transcript")]
    drop(paused);
    worker.check()?;
    let result = result?;
    let value = result.return_value.unwrap_or(Value::Null);
    Ok((result.output, crate::parallel::move_out(&value)?))
}

/// `parallel_map(items, f)` (#175): each item in its own VM, on threads.
/// Sequential — with identical results — inside a worker (no nested pools),
/// for a single item, and where there are no threads (wasm).
pub(crate) fn parallel_map(
    program: &crate::bytecode::Program,
    quotas: &Quotas,
    args: &[Value],
) -> Result<(String, Value), VmError> {
    parallel_map_counted(program, quotas, args).map(|(output, results, _)| (output, results))
}

/// [`parallel_map`], also returning how many times the captured values were
/// rebuilt in total (at most once per worker thread unless an item failed —
/// the scaling contract the tests pin).
pub(crate) fn parallel_map_counted(
    program: &crate::bytecode::Program,
    quotas: &Quotas,
    args: &[Value],
) -> Result<(String, Value, usize), VmError> {
    use crate::parallel::{IN_WORKER, ItemResult, Worker, collect, jobs, worker_program};
    let jobs = jobs(args)?;
    let n = jobs.items.len();
    let program = worker_program(program);
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(n);
    let sequential = IN_WORKER.with(|w| w.get()) || threads < 2 || cfg!(target_arch = "wasm32");
    let (results, rebuilds): (Vec<ItemResult>, usize) = if sequential {
        let was = IN_WORKER.with(|w| w.replace(true));
        let mut worker = Worker::new(&jobs);
        let results = (0..n)
            .map(|i| run_item(&program, quotas, &mut worker, &jobs.function, i))
            .collect();
        IN_WORKER.with(|w| w.set(was));
        (results, worker.rebuilds)
    } else {
        let next = std::sync::atomic::AtomicUsize::new(0);
        let rebuilds = std::sync::atomic::AtomicUsize::new(0);
        let slots: Vec<std::sync::Mutex<Option<ItemResult>>> =
            (0..n).map(|_| std::sync::Mutex::new(None)).collect();
        // Workers share the caller's deadline (#422): each thread installs it
        // before running items, so an item can't outlive the main VM's budget.
        let parent_deadline = crate::wall::current();
        std::thread::scope(|scope| {
            for _ in 0..threads {
                scope.spawn(|| {
                    IN_WORKER.with(|w| w.set(true));
                    let _wall_guard = parent_deadline.map(|(d, l)| crate::wall::enter(d, l));
                    // Built on this thread's first item: values aren't Send.
                    let mut worker: Option<Worker> = None;
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= n {
                            break;
                        }
                        let worker = worker.get_or_insert_with(|| Worker::new(&jobs));
                        let result = run_item(&program, quotas, worker, &jobs.function, i);
                        *slots[i].lock().expect("slot") = Some(result);
                    }
                    if let Some(w) = worker {
                        rebuilds.fetch_add(w.rebuilds, std::sync::atomic::Ordering::Relaxed);
                    }
                });
            }
        });
        let results = slots
            .into_iter()
            .map(|slot| {
                slot.into_inner().expect("slot").unwrap_or_else(|| {
                    Err(VmError::Parallel("a worker thread panicked".to_string()))
                })
            })
            .collect();
        (results, rebuilds.into_inner())
    };
    let (output, results) = collect(results)?;
    Ok((output, results, rebuilds))
}

#[allow(clippy::too_many_arguments)]
fn dispatch_cap(
    cap: &str,
    args: Vec<Value>,
    declared: &std::collections::HashSet<&str>,
    quotas: &Quotas,
    out_parts: &mut Vec<String>,
    out_len: &mut usize,
    err_parts: &mut Vec<String>,
    host_caps: Option<&HostCaps>,
    captures: &mut Vec<crate::block_capture::OutputCapture>,
    call_depth: usize,
) -> Result<Option<Value>, VmError> {
    check_cap_permitted(cap, declared.contains(cap), quotas)?;

    if let Some(spec) = capabilities().get(cap) {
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
                let parts: Vec<String> = args.iter().map(|a| a.as_text()).collect();
                let line = crate::io_print::format_io_print_line(&parts);
                *out_len += line.len();
                if *out_len > quotas.max_output {
                    return Err(VmError::OutputQuota(quotas.max_output));
                }
                crate::block_capture::emit(captures, out_parts, line);
                Ok(None)
            }
            // stdout's twin on stderr (CRUSH-241): same line shape, own buffer.
            // Counts against the same output quota.
            "io.eprint" => {
                let parts: Vec<String> = args.iter().map(|a| a.as_text()).collect();
                let line = crate::io_print::format_io_print_line(&parts);
                *out_len += line.len();
                if *out_len > quotas.max_output {
                    return Err(VmError::OutputQuota(quotas.max_output));
                }
                err_parts.push(line);
                Ok(None)
            }
            // Like io.print but without the newline (C printf, Rust print!).
            "io.write" => {
                let text: String = args.iter().map(|a| a.as_text()).collect();
                *out_len += text.len();
                if *out_len > quotas.max_output {
                    return Err(VmError::OutputQuota(quotas.max_output));
                }
                crate::block_capture::emit(captures, out_parts, text);
                Ok(None)
            }
            "py.print_sep_end" => {
                crate::vm::reject_func_print(&args)?;
                let line = crate::io_print::format_py_print_sep_end(&args);
                *out_len += line.len();
                if *out_len > quotas.max_output {
                    return Err(VmError::OutputQuota(quotas.max_output));
                }
                crate::block_capture::emit(captures, out_parts, line);
                Ok(None)
            }
            "py.print" => {
                crate::vm::reject_func_print(&args)?;
                let parts: Vec<String> =
                    args.iter().map(crate::io_print::py_value_to_text).collect();
                let line = crate::io_print::format_py_print_line(&parts);
                *out_len += line.len();
                if *out_len > quotas.max_output {
                    return Err(VmError::OutputQuota(quotas.max_output));
                }
                crate::block_capture::emit(captures, out_parts, line);
                Ok(None)
            }
            "math.truediv" => crate::arithmetic::true_div_values(&args[0], &args[1]).map(Some),
            "js.div" => crate::arithmetic::js_div_values(&args[0], &args[1]).map(Some),
            "js.add" => crate::js_ops::add(&args[0], &args[1]).map(Some),
            "js.truthy" => Ok(Some(crate::js_ops::truthy(&args[0]))),
            "js.loose_eq" => crate::js_ops::loose_eq(&args[0], &args[1]).map(Some),
            "js.strict_eq" => crate::js_ops::strict_eq(&args[0], &args[1]).map(Some),
            "js.format" => crate::js_ops::format(&args).map(Some),
            "conv.text" => crate::num_text::text_as(&args[0], &args[1]).map(Some),
            "lang.marshal" => crate::marshal::marshal_cap(&args),
            "lang.capture_begin" => crate::block_capture::begin(captures, &args, call_depth),
            "lang.capture_end" => crate::block_capture::end(captures, out_parts),
            "seq.slice" => {
                crate::seq::slice_values(&args[0], &args[1], &args[2], &args[3]).map(Some)
            }
            "math.power" => crate::arithmetic::power_values(&args[0], &args[1]).map(Some),
            "math.floordiv" => crate::arithmetic::floor_div_values(&args[0], &args[1]).map(Some),
            "math.floormod" => crate::arithmetic::floor_mod_values(&args[0], &args[1]).map(Some),
            "io.read" => crate::io_read::read_io_line()
                .map(|line| Some(Value::Str(line)))
                .map_err(|error| VmError::Io(error.to_string())),
            "io.read_line" => crate::io_read::read_io_line_opt()
                .map(|line| Some(line.map_or(Value::Null, Value::Str)))
                .map_err(|error| VmError::Io(error.to_string())),
            "str.concat" => {
                let s: String = args
                    .iter()
                    .map(|a| a.as_text())
                    .collect::<Vec<_>>()
                    .concat();
                Ok(Some(Value::Str(s)))
            }
            "str.len" => {
                let s = args[0].as_text();
                Ok(Some(Value::Int(crate::str_len::str_len(&s))))
            }
            "str.contains" => {
                let haystack = args[0].as_text();
                let needle = args[1].as_text();
                Ok(Some(Value::Bool(haystack.contains(&needle))))
            }
            "str.split" => {
                let s = args[0].as_text();
                let delim = args[1].as_text();
                let parts: Vec<Value> = if delim.is_empty() {
                    s.chars().map(|c| Value::Str(c.to_string())).collect()
                } else {
                    s.split(&delim).map(|p| Value::Str(p.to_string())).collect()
                };
                Ok(Some(Value::new_array(parts)))
            }
            "str.replace" => {
                let s = args[0].as_text();
                let from = args[1].as_text();
                let to = args[2].as_text();
                Ok(Some(Value::Str(s.replace(&from, &to))))
            }
            "str.join" => {
                let delim = args[1].as_text();
                match &args[0] {
                    Value::Array(elems) => {
                        let parts: Vec<String> =
                            elems.borrow().iter().map(|v| v.as_text()).collect();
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
            "arr_slice" | "append" | "push" | "pop" | "arr_set" | "arr_get" => {
                crate::receiver_builtins::call_cap(cap, &args).map(Some)
            }
            _ => Err(VmError::UnknownCap(cap.to_string())),
        };
    }

    if let Some(host) = host_caps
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
        let res = handler.call_with_deadline(
            args,
            crate::wall::remaining_ms_checked(quotas.max_wall_time_ms)?,
        );
        return map_host_cap_result(cap, quotas.max_wall_time_ms, res).map(Some);
    }

    Err(VmError::UnknownCap(cap.to_string()))
}

/// Map a `HostCap` result into the VM's stack value or error (shared by sync
/// `dispatch_cap` and async `WaitState::Cap` completion).
pub(crate) fn map_host_cap_result(
    cap: &str,
    max_wall_time_ms: u64,
    res: Result<Option<Value>, crate::host::HostCapError>,
) -> Result<Value, VmError> {
    match res {
        // A host cap that returns nothing (`fs.write`, `akg.write`, …) still
        // leaves Null: the compiler only knows the built-ins' arity, so it pops
        // the result of every host call, and `let x = fs.write(..)` stores one
        // (CRUSH-183: these used to end every program with `stack underflow`).
        Ok(v) => Ok(v.unwrap_or(Value::Null)),
        Err(crate::host::HostCapError::Timeout) => Err(VmError::CapTimeout {
            cap: cap.to_string(),
            limit_ms: max_wall_time_ms,
        }),
        Err(crate::host::HostCapError::Message(msg)) => Err(VmError::cap_failed(cap, msg)),
        Err(crate::host::HostCapError::TimedOut {
            timeout_ms,
            message,
        }) => Err(VmError::cap_timed_out(cap, timeout_ms, message)),
        Err(crate::host::HostCapError::Exit(code)) => Err(VmError::Exit(code)),
    }
}

#[cfg(test)]
mod polyglot_env_tests {
    use super::*;

    /// CRUSH-68: Python/JS guests get a rewrite that `json.loads` /
    /// `JSON.parse`es every input, so the env value must be JSON.
    #[test]
    fn rewritten_langs_get_json() {
        let s = Value::Str("hello".to_string());
        assert_eq!(value_to_polyglot_env("python", &s).unwrap(), "\"hello\"");
        assert_eq!(value_to_polyglot_env("py", &s).unwrap(), "\"hello\"");
        assert_eq!(value_to_polyglot_env("node", &s).unwrap(), "\"hello\"");

        let arr = Value::new_array(vec![Value::Int(1), Value::Int(2)]);
        assert_eq!(value_to_polyglot_env("javascript", &arr).unwrap(), "[1,2]");
    }

    /// The other half of the same rule: bash has no rewrite and reads `$FOO`
    /// raw, so JSON-quoting would change what every existing bash block sees.
    #[test]
    fn unrewritten_langs_keep_display_text() {
        let s = Value::Str("hello".to_string());
        assert_eq!(value_to_polyglot_env("bash", &s).unwrap(), "hello");
        assert_eq!(value_to_polyglot_env("sh", &s).unwrap(), "hello");
    }

    #[test]
    fn ints_agree_across_both_encodings() {
        let n = Value::Int(42);
        assert_eq!(value_to_polyglot_env("python", &n).unwrap(), "42");
        assert_eq!(value_to_polyglot_env("bash", &n).unwrap(), "42");
    }
}

#[cfg(test)]
mod wall_clock_limit_tests {
    use super::*;

    /// CRUSH-19 regression fixture: a `HostCap` that self-enforces a
    /// wall-clock deadline via `call_with_deadline` — it genuinely blocks
    /// (polls in a sleep loop) past the deadline it's given, then returns
    /// `HostCapError::Timeout` rather than completing. This is the shape a
    /// blocking `HostCap` (network, cold provisioning) is expected to use
    /// per CRUSH-19's chosen design (cooperative timeout, not generic
    /// `CAP_CALL` preemption — `Value` isn't `Send`).
    struct SelfEnforcingBlockingCap;

    impl crate::host::HostCap for SelfEnforcingBlockingCap {
        fn spec(&self) -> crate::host::HostCapSpec {
            crate::host::HostCapSpec {
                name: "test.slow_blocking_cap".to_string(),
                argc: Some(0),
                returns: true,
            }
        }

        fn call(&self, _args: Vec<Value>) -> Result<Option<Value>, String> {
            // A HostCap that never overrides call_with_deadline would land
            // here with no bound at all — this impl deliberately overrides
            // call_with_deadline below instead, so this arm should never
            // execute in the regression test.
            std::thread::sleep(std::time::Duration::from_secs(30));
            Ok(Some(Value::Null))
        }

        fn call_with_deadline(
            &self,
            _args: Vec<Value>,
            deadline_ms: u64,
        ) -> Result<Option<Value>, crate::host::HostCapError> {
            let deadline =
                std::time::Instant::now() + std::time::Duration::from_millis(deadline_ms);
            loop {
                if std::time::Instant::now() >= deadline {
                    return Err(crate::host::HostCapError::Timeout);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn cap_call_returns_a_named_timeout_error_instead_of_hanging() {
        use crate::assembler::assemble;
        use crate::host::HostCaps;
        use crate::vm::{Quotas, VmError, run_with_caps};

        let mut host_caps = HostCaps::new();
        host_caps.register(Box::new(SelfEnforcingBlockingCap));

        let prog = assemble(
            "CAP_CALL \"test.slow_blocking_cap\" 0\nHALT",
            Some(&["test.slow_blocking_cap"]),
            None,
        )
        .unwrap();

        let quotas = Quotas {
            max_wall_time_ms: 100,
            ..Default::default()
        };

        let start = std::time::Instant::now();
        let result = run_with_caps(&prog, &quotas, Some(&host_caps));
        let elapsed = start.elapsed();

        match result {
            Err(VmError::CapTimeout { cap, limit_ms }) => {
                assert_eq!(cap, "test.slow_blocking_cap");
                assert_eq!(limit_ms, 100);
            }
            other => panic!("expected VmError::CapTimeout, got {other:?}"),
        }
        // The real proof: this returned near the 100ms deadline, not after
        // the cap's own 30s `call()` sleep (which call_with_deadline's
        // override preempts before ever reaching).
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "should return promptly at the deadline, took {elapsed:?}"
        );
    }

    #[test]
    fn fast_command_returns_its_real_output_within_the_limit() {
        let mut cmd = std::process::Command::new("bash");
        cmd.arg("-c").arg("echo hi");
        match run_with_wall_clock_limit(cmd, 5_000).expect("spawn should succeed") {
            CommandOutcome::Output(output) => {
                assert!(output.status.success());
                assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "hi");
            }
            CommandOutcome::TimedOut => panic!("a fast command must not time out"),
        }
    }

    #[test]
    fn slow_command_is_killed_at_the_deadline_not_waited_out() {
        let mut cmd = std::process::Command::new("bash");
        cmd.arg("-c").arg("sleep 30");
        let start = std::time::Instant::now();
        let outcome = run_with_wall_clock_limit(cmd, 150).expect("spawn should succeed");
        let elapsed = start.elapsed();
        assert!(
            matches!(outcome, CommandOutcome::TimedOut),
            "a 30s sleep against a 150ms limit must time out"
        );
        // The real proof: this returned near the 150ms deadline, not after
        // the process's own 30s sleep completed on its own.
        assert!(
            elapsed < std::time::Duration::from_secs(5),
            "should return promptly after killing, took {elapsed:?}"
        );
    }

    #[test]
    fn failing_command_still_reports_its_real_exit_status_and_stderr() {
        let mut cmd = std::process::Command::new("bash");
        cmd.arg("-c").arg("echo oops >&2; exit 1");
        match run_with_wall_clock_limit(cmd, 5_000).expect("spawn should succeed") {
            CommandOutcome::Output(output) => {
                assert!(!output.status.success());
                assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), "oops");
            }
            CommandOutcome::TimedOut => panic!("a fast-failing command must not time out"),
        }
    }

    #[test]
    fn a_chatty_process_does_not_deadlock_while_polling() {
        // Regression guard for the exact bug this function was designed to
        // avoid: if stdout weren't drained on its own thread while the main
        // thread polls `try_wait`, a process writing enough output to fill
        // the OS pipe buffer (~64KiB on Linux) would block on its own
        // write() and never reach exit, hanging forever regardless of the
        // wall-clock limit.
        let mut cmd = std::process::Command::new("bash");
        cmd.arg("-c")
            .arg("head -c 1000000 /dev/zero | tr '\\0' 'a'");
        let start = std::time::Instant::now();
        match run_with_wall_clock_limit(cmd, 5_000).expect("spawn should succeed") {
            CommandOutcome::Output(output) => {
                assert!(output.status.success());
                assert_eq!(output.stdout.len(), 1_000_000);
            }
            CommandOutcome::TimedOut => {
                panic!("a 1MB write should complete well within 5s if pipes are drained correctly")
            }
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(5));
    }

    // CRUSH-18 regression (green-thread scheduler side — see
    // portable_vm.rs's parallel test for the other backend, both sharing
    // `lang_runtime_error` so they can't drift on this classification).
    // Before this fix, a guest program's own non-zero exit was folded into
    // `VmError::UnknownCap`, the same variant used for "the capability
    // doesn't exist"/"wasn't granted" — a category error.
    #[test]
    fn exec_lang_guest_failure_maps_to_lang_runtime_error_not_unknown_cap() {
        use crate::assembler::assemble;
        use crate::host::HostCaps;
        use crate::vm::run_with_caps;

        let spec = serde_json::json!({
            "lang": "bash",
            "code": "echo -n 'boom' >&2; exit 1",
            "var_count": 0,
            "crush_line": 7,
        });
        // CASM's own string-literal escapes are a narrower set than JSON's
        // (only \n \t \" \\ ; anything else silently drops the backslash —
        // see `assembler::parse_string`). A JSON string containing a real
        // backslash round-trips through CASM's parser corrupted unless the
        // backslashes are escaped for CASM FIRST, then the quotes — doing
        // only the quotes works when the JSON has no backslashes (as in the
        // simpler tests above) but silently mangles ones that do.
        let src = format!(
            "EXEC_LANG \"{}\"\nHALT",
            spec.to_string().replace('\\', "\\\\").replace('"', "\\\"")
        );
        let prog = assemble(&src, Some(&["polyglot.bash"]), None).unwrap();

        let mut host_caps = HostCaps::new();
        host_caps.grant_polyglot(&["bash"]);

        match run_with_caps(&prog, &Quotas::default(), Some(&host_caps)) {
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

    // CRUSH-20 live end-to-end proof: an `@bash` polyglot block actually
    // runs through `buckets`-provisioned, bwrap-sandboxed `bash`, not the
    // host's own `bash` — same evidentiary bar as CRUSHAST-BUCKETSPIKE-1/2's
    // `SPIKE_RESULTS.md`/`SPIKE_RESULTS_2.md`. Feature-gated (needs the real
    // `buckets` crate + network egress to fetch bash's bottle on a cold
    // cache) and marked `#[ignore]` so it doesn't run in an offline default
    // `cargo test` — run explicitly with `--features sandboxed-polyglot
    // --ignored`. A fresh, unique `BUCKETS_CACHE_DIR` forces a genuine cold
    // provision (not a cache hit from some other test/session), matching
    // the spike's own "fresh cache dir per run" methodology.
    #[cfg(feature = "sandboxed-polyglot")]
    #[test]
    #[ignore = "needs network egress to dist.pkgx.dev + real bwrap; run explicitly"]
    fn exec_lang_runs_through_a_real_buckets_sandbox_not_the_host_bash() {
        use crate::assembler::assemble;
        use crate::host::HostCaps;
        use crate::vm::{Value, run_with_caps};

        let cache_dir = std::env::temp_dir().join(format!(
            "crush20-live-verify-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&cache_dir).unwrap();
        // SAFETY: this test is single-threaded w.r.t. this env var (no other
        // test in this crate reads/writes BUCKETS_CACHE_DIR), and buckets'
        // own `Config::new()` reads it fresh inside `resolve_with_deadline`'s
        // spawned thread for every call — see `bucket_exec.rs`'s doc comment
        // on why the spike originally got this wrong.
        unsafe {
            std::env::set_var("BUCKETS_CACHE_DIR", &cache_dir);
        }

        let spec = serde_json::json!({
            "lang": "bash",
            "code": "echo -n 'hello from a live CRUSH-20 sandbox'",
            "var_count": 0,
        });
        // CASM's own string-literal escapes are a narrower set than JSON's
        // (only \n \t \" \\ ; anything else silently drops the backslash —
        // see `assembler::parse_string`). A JSON string containing a real
        // backslash round-trips through CASM's parser corrupted unless the
        // backslashes are escaped for CASM FIRST, then the quotes — doing
        // only the quotes works when the JSON has no backslashes (as in the
        // simpler tests above) but silently mangles ones that do.
        let src = format!(
            "EXEC_LANG \"{}\"\nHALT",
            spec.to_string().replace('\\', "\\\\").replace('"', "\\\"")
        );
        let prog = assemble(&src, Some(&["polyglot.bash"]), None).unwrap();

        let mut host_caps = HostCaps::new();
        host_caps.grant_polyglot(&["bash"]);
        // Cold provisioning measured up to ~380ms for bash in the spike;
        // give real headroom for CI/box variance without masking a genuine
        // hang.
        let quotas = Quotas {
            max_wall_time_ms: 30_000,
            ..Default::default()
        };

        let result = run_with_caps(&prog, &quotas, Some(&host_caps));
        // The real proof this went through buckets, not a bare host
        // `Command::new("bash")`: the resolved installation path buckets
        // just populated must exist under OUR fresh, unique cache dir.
        let populated = std::fs::read_dir(&cache_dir)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false);
        assert!(
            populated,
            "buckets should have installed bash's bottle under the fresh \
             BUCKETS_CACHE_DIR ({cache_dir:?}) — an empty cache dir would mean \
             this ran the host's bash directly, not a buckets-provisioned one"
        );

        // Matches what today's (unsandboxed) EXEC_LANG success path already
        // does — pushes raw stdout as `Value::Str`, no sentinel/typed-value
        // marshaling. The buckets spike proved that marshaling protocol
        // survives the sandbox boundary intact (SPIKE_RESULTS.md), but it
        // was never wired into scheduler.rs's actual stdout handling for
        // either the sandboxed or unsandboxed path — out of this ticket's
        // scope (swap the spawn path, not add typed marshaling). Assert
        // against what the feature actually does today.
        match result {
            Ok(vm_result) => match vm_result.stack.last() {
                Some(Value::Str(s)) => assert!(
                    s.contains("hello from a live CRUSH-20 sandbox"),
                    "unexpected sandboxed stdout: {s:?}"
                ),
                other => panic!("expected Value::Str with sandboxed stdout, got {other:?}"),
            },
            other => panic!("expected the sandboxed bash block to succeed, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    /// CRUSH-66 live end-to-end proof: a `pypi:` registry dep is resolved
    /// HOST-side by buckets and reaches a NETWORK-ISOLATED python sandbox via
    /// RO-bind + `PYTHONPATH` — `import six` succeeds with `allow_network:
    /// false`. Same evidentiary bar as the CRUSH-20 bash live test above.
    /// Feature-gated + `#[ignore]` (needs network to pypi.org + real bwrap on
    /// a cold cache); run explicitly with `--features sandboxed-polyglot
    /// --ignored`.
    #[cfg(feature = "sandboxed-polyglot")]
    #[test]
    #[ignore = "needs network egress to pypi.org + real bwrap; run explicitly"]
    fn exec_lang_provisions_a_pypi_dep_into_a_network_isolated_sandbox() {
        use crate::assembler::assemble;
        use crate::host::HostCaps;
        use crate::vm::{Value, run_with_caps};

        let cache_dir = std::env::temp_dir().join(format!(
            "crush66-pypi-live-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&cache_dir).unwrap();
        // SAFETY: single-threaded w.r.t. this env var; buckets reads it fresh
        // inside `resolve_with_deadline`'s spawned thread per call.
        unsafe {
            std::env::set_var("BUCKETS_CACHE_DIR", &cache_dir);
        }

        let spec = serde_json::json!({
            "lang": "python",
            "code": "import six; print(six.__version__, end='')",
            "deps": ["pypi:six"],
            "var_count": 0,
        });
        let src = format!(
            "EXEC_LANG \"{}\"\nHALT",
            spec.to_string().replace('\\', "\\\\").replace('"', "\\\"")
        );
        let prog = assemble(&src, Some(&["polyglot.python"]), None).unwrap();

        let mut host_caps = HostCaps::new();
        host_caps.grant_polyglot(&["python"]);
        // Cold pypi resolve+install can be slow; generous headroom without
        // masking a genuine hang.
        let quotas = Quotas {
            max_wall_time_ms: 90_000,
            ..Default::default()
        };

        let result = run_with_caps(&prog, &quotas, Some(&host_caps));

        // Proof it went through buckets: something was installed under OUR
        // fresh cache dir (a host `python3 -c` would leave it empty).
        let populated = std::fs::read_dir(&cache_dir)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false);
        assert!(
            populated,
            "buckets should have installed python + pypi:six under the fresh \
             BUCKETS_CACHE_DIR ({cache_dir:?})"
        );

        match result {
            Ok(vm_result) => match vm_result.stack.last() {
                Some(Value::Str(s)) => {
                    // six.__version__ is a dotted semver-ish string; assert the
                    // shape rather than a pinned version.
                    assert!(
                        s.contains('.'),
                        "expected six.__version__ on stdout, got {s:?}"
                    );
                    assert!(
                        s.chars()
                            .next()
                            .map(|c| c.is_ascii_digit())
                            .unwrap_or(false),
                        "expected a version number, got {s:?}"
                    );
                }
                other => panic!("expected Value::Str with sandboxed stdout, got {other:?}"),
            },
            other => {
                panic!("expected the sandboxed python+pypi:six block to succeed, got {other:?}")
            }
        }

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    /// CRUSH-66 live smoke: an `npm:` registry dep (`npm:is-number@7`) is
    /// resolved host-side and importable from a network-isolated node sandbox
    /// via `NODE_PATH`. Feature-gated + `#[ignore]` like the pypi test.
    #[cfg(feature = "sandboxed-polyglot")]
    #[test]
    #[ignore = "needs network egress to registry.npmjs.org + real bwrap; run explicitly"]
    fn exec_lang_provisions_an_npm_dep_into_a_network_isolated_sandbox() {
        use crate::assembler::assemble;
        use crate::host::HostCaps;
        use crate::vm::{Value, run_with_caps};

        let cache_dir = std::env::temp_dir().join(format!(
            "crush66-npm-live-cache-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&cache_dir).unwrap();
        unsafe {
            std::env::set_var("BUCKETS_CACHE_DIR", &cache_dir);
        }

        let spec = serde_json::json!({
            "lang": "javascript",
            "code": "const isNumber = require('is-number'); process.stdout.write(String(isNumber(5)))",
            "deps": ["npm:is-number@7"],
            "var_count": 0,
        });
        let src = format!(
            "EXEC_LANG \"{}\"\nHALT",
            spec.to_string().replace('\\', "\\\\").replace('"', "\\\"")
        );
        let prog = assemble(&src, Some(&["polyglot.javascript"]), None).unwrap();

        let mut host_caps = HostCaps::new();
        host_caps.grant_polyglot(&["javascript"]);
        let quotas = Quotas {
            max_wall_time_ms: 90_000,
            ..Default::default()
        };

        let result = run_with_caps(&prog, &quotas, Some(&host_caps));

        let populated = std::fs::read_dir(&cache_dir)
            .map(|mut entries| entries.next().is_some())
            .unwrap_or(false);
        assert!(
            populated,
            "buckets should have installed node + npm:is-number under the fresh \
             BUCKETS_CACHE_DIR ({cache_dir:?})"
        );

        match result {
            Ok(vm_result) => match vm_result.stack.last() {
                Some(Value::Str(s)) => assert!(
                    s.contains("true"),
                    "is-number(5) should print 'true', got {s:?}"
                ),
                other => panic!("expected Value::Str with sandboxed stdout, got {other:?}"),
            },
            other => panic!("expected the sandboxed node+npm block to succeed, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    /// CRUSH-66 (fast, no network): a scoped npm dep is rejected up front by
    /// `bucket_exec::validate_deps` and surfaces as a `SandboxSetup`-phase
    /// `LangRuntimeError` naming the limitation — NOT a guest exception, NOT
    /// an `UnknownCap`. Runs under the feature without bwrap/network because
    /// validation happens before any resolve.
    #[cfg(feature = "sandboxed-polyglot")]
    #[test]
    fn exec_lang_rejects_scoped_npm_with_a_sandbox_setup_error() {
        use crate::assembler::assemble;
        use crate::host::HostCaps;
        use crate::vm::run_with_caps;

        let spec = serde_json::json!({
            "lang": "javascript",
            "code": "process.stdout.write('x')",
            "deps": ["npm:@types/node"],
            "var_count": 0,
        });
        let src = format!(
            "EXEC_LANG \"{}\"\nHALT",
            spec.to_string().replace('\\', "\\\\").replace('"', "\\\"")
        );
        let prog = assemble(&src, Some(&["polyglot.javascript"]), None).unwrap();

        let mut host_caps = HostCaps::new();
        host_caps.grant_polyglot(&["javascript"]);

        match run_with_caps(&prog, &Quotas::default(), Some(&host_caps)) {
            Err(VmError::LangRuntimeError {
                lang,
                message,
                phase,
                ..
            }) => {
                assert_eq!(lang, "javascript");
                assert_eq!(phase, LangFailurePhase::SandboxSetup);
                assert!(
                    message.contains("scoped npm"),
                    "message should name the scoped-npm limitation, got: {message}"
                );
            }
            other => panic!("expected a SandboxSetup LangRuntimeError, got {other:?}"),
        }
    }

    /// CRUSH-66 (fast, no network): an empty dep entry is rejected up front
    /// with a `SandboxSetup` error rather than passed to buckets.
    #[cfg(feature = "sandboxed-polyglot")]
    #[test]
    fn exec_lang_rejects_an_empty_dep_with_a_sandbox_setup_error() {
        use crate::assembler::assemble;
        use crate::host::HostCaps;
        use crate::vm::run_with_caps;

        let spec = serde_json::json!({
            "lang": "python",
            "code": "print('x', end='')",
            "deps": [""],
            "var_count": 0,
        });
        let src = format!(
            "EXEC_LANG \"{}\"\nHALT",
            spec.to_string().replace('\\', "\\\\").replace('"', "\\\"")
        );
        let prog = assemble(&src, Some(&["polyglot.python"]), None).unwrap();

        let mut host_caps = HostCaps::new();
        host_caps.grant_polyglot(&["python"]);

        match run_with_caps(&prog, &Quotas::default(), Some(&host_caps)) {
            Err(VmError::LangRuntimeError { phase, message, .. }) => {
                assert_eq!(phase, LangFailurePhase::SandboxSetup);
                assert!(
                    message.contains("empty dependency"),
                    "message should name the empty-dep rejection, got: {message}"
                );
            }
            other => panic!("expected a SandboxSetup LangRuntimeError, got {other:?}"),
        }
    }
}

/// CRUSH-226: `EXEC_LANG` passes the same declared-caps and `allowed_caps`
/// checks as every `CAP_CALL`, before the polyglot gate is even consulted.
#[cfg(test)]
mod exec_lang_permission_tests {
    use super::*;
    use crate::assembler::assemble;
    use crate::host::HostCaps;
    use crate::vm::run_with_caps;

    /// A `@python` block as the compiler emits it. The denial happens before
    /// any spawn, so no interpreter is needed on the test host.
    fn python_block(declared: &[&str]) -> Program {
        let spec = serde_json::json!({"lang": "python", "code": "print(1)", "var_count": 0});
        let src = format!(
            "EXEC_LANG \"{}\"\nHALT",
            spec.to_string().replace('"', "\\\"")
        );
        assemble(&src, Some(declared), None).unwrap()
    }

    fn granted() -> HostCaps {
        let mut caps = HostCaps::new();
        caps.grant_polyglot(&["python"]);
        caps
    }

    #[test]
    fn allowed_caps_without_the_gate_denies_the_block() {
        let quotas = Quotas {
            allowed_caps: Some(vec!["io.print".into()]),
            ..Quotas::default()
        };
        let prog = python_block(&["polyglot.python"]);
        match run_with_caps(&prog, &quotas, Some(&granted())) {
            Err(VmError::CapDenied(cap)) => assert_eq!(cap, "polyglot.python"),
            other => panic!("expected CapDenied(polyglot.python), got {other:?}"),
        }
    }

    #[test]
    fn undeclared_gate_is_refused_even_when_granted() {
        let prog = python_block(&[]);
        match run_with_caps(&prog, &Quotas::default(), Some(&granted())) {
            Err(VmError::CapNotDeclared(cap)) => assert_eq!(cap, "polyglot.python"),
            other => panic!("expected CapNotDeclared(polyglot.python), got {other:?}"),
        }
    }

    #[test]
    fn alias_tags_check_the_canonical_gate() {
        // `@py` needs `polyglot.python`, the name the compiler declares.
        let spec = serde_json::json!({"lang": "py", "code": "print(1)", "var_count": 0});
        let src = format!(
            "EXEC_LANG \"{}\"\nHALT",
            spec.to_string().replace('"', "\\\"")
        );
        let prog = assemble(&src, Some(&["polyglot.python"]), None).unwrap();
        let quotas = Quotas {
            allowed_caps: Some(vec![]),
            ..Quotas::default()
        };
        match run_with_caps(&prog, &quotas, Some(&granted())) {
            Err(VmError::CapDenied(cap)) => assert_eq!(cap, "polyglot.python"),
            other => panic!("expected CapDenied(polyglot.python), got {other:?}"),
        }
    }
}
