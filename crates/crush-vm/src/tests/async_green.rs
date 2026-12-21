//! Tests for the async green threads (spawn / await / yield) domain.
//!
//! Auto-extracted from `tests.rs` as part of CRUSHTESTSSPLIT-1 (v2).
//!
//! Each fn preserves its original body verbatim; only the
//! section-banner organizer moved into a sub-file. Multi-line
//! banners are merged into a single classification.

use super::*;
use crate::assembler::assemble;
use crate::vm::{Quotas, Value, run};

// ── async / green threads ─────────────────────────────────────────────────────

#[test]
fn spawn_creates_handle() {
    // SPAWN with a function name should push a Handle, not null
    let src = "\
.func main
    PUSH_STR \"other\"
    SPAWN 0
    HALT
.func other
    HALT";
    let r = run_src(src);
    let top = r.stack.last().expect("should have a value");
    assert!(
        matches!(top, Value::Handle(_)),
        "expected Handle, got {top:?}"
    );
}

#[test]
fn spawn_await_roundtrip() {
    // SPAWN a function, AWAIT it, check result. The worker's HALT ends only
    // the worker (it used to end the whole program with the worker's stack,
    // which is why this passed before AWAIT delivered anything).
    let src = "\
.func main
    PUSH_STR \"worker\"
    SPAWN 0
    AWAIT
    HALT
.func worker
    PUSH 42
    HALT";
    let r = run_src(src);
    assert_eq!(r.stack, vec![Value::Int(42)]);
}

#[test]
fn yield_does_not_crash() {
    let r = run_src("PUSH 1\nYIELD\nPUSH 2\nHALT");
    assert_eq!(r.stack, vec![Value::Int(1), Value::Int(2)]);
}

#[test]
fn spawn_with_args() {
    // SPAWN a function with 1 arg, AWAIT it, check result
    // The arg is on the spawned thread's stack. PUSH 2 * POP = MUL
    let src = "\
.func main
    PUSH 99
    PUSH_STR \"double\"
    SPAWN 1
    AWAIT
    HALT
.func double
    PUSH 2
    MUL
    HALT";
    let r = run_src(src);
    assert_eq!(
        r.stack,
        vec![Value::Int(198)],
        "expected 99*2=198, got {:?}",
        r.stack
    );
}

#[test]
fn spawn_with_multiple_args() {
    // SPAWN a function with 2 args, AWAIT it, check result
    let src = "\
.func main
    PUSH 3
    PUSH 7
    PUSH_STR \"add\"
    SPAWN 2
    AWAIT
    HALT
.func add
    ADD
    HALT";
    let r = run_src(src);
    assert_eq!(
        r.stack,
        vec![Value::Int(10)],
        "expected 3+7=10, got {:?}",
        r.stack
    );
}

// ── #177 regressions: spawned-task output and exit semantics ──────────────────
//
// #177 fixed two scheduler bugs: spawned threads' output was dropped (each
// thread printed into its own buffer and only main's was returned), and its
// first version then appended a thread's output only when that thread
// finished — so interleaved prints came out of order. The fix shares one
// output buffer across threads and keeps Go-style exit: main returning ends
// the program. These pin all of that down.
//
// Functions end with RET, as compiled Crush does (the compiler never emits
// HALT at a function end). HALT in any thread ends the whole program.

/// main and a worker alternate via YIELD; prints must appear in execution order.
const INTERLEAVED: &str = "\
.func main
    PUSH_STR \"worker\"
    SPAWN 0
    POP
    YIELD
    PUSH_STR \"m1\"
    CAP_CALL \"io.print\" 1
    YIELD
    PUSH_STR \"m2\"
    CAP_CALL \"io.print\" 1
    RET
.func worker
    PUSH_STR \"w1\"
    CAP_CALL \"io.print\" 1
    YIELD
    PUSH_STR \"w2\"
    CAP_CALL \"io.print\" 1
    RET";

#[test]
fn spawned_output_keeps_execution_order() {
    let r = run_src_with_perms(INTERLEAVED, &["io.print"]);
    assert_eq!(r.output, "w1\nm1\nw2\nm2\n");
}

#[test]
fn spawned_output_streams_in_execution_order() {
    let prog = assemble(INTERLEAVED, Some(&["io.print"]), None).expect("assembly");
    let mut chunks: Vec<String> = Vec::new();
    let r = crate::vm::run_with_caps_streaming(&prog, &Quotas::default(), None, &mut |s| {
        chunks.push(s.to_string())
    })
    .expect("vm run");
    assert_eq!(
        chunks.concat(),
        "w1\nm1\nw2\nm2\n",
        "streamed chunks: {chunks:?}"
    );
    assert_eq!(r.output, chunks.concat());
}

#[test]
fn main_returning_ends_program_with_a_never_ending_task() {
    // Go-style: a background loop must not keep the program alive (or turn a
    // clean exit into an instruction-quota error).
    let src = "\
.func main
    PUSH_STR \"spin\"
    SPAWN 0
    POP
    YIELD
    PUSH_STR \"main done\"
    CAP_CALL \"io.print\" 1
    RET
.func spin
loop:
    YIELD
    JMP loop";
    let prog = assemble(src, Some(&["io.print"]), None).expect("assembly");
    let quotas = Quotas {
        max_steps: 10_000,
        ..Quotas::default()
    };
    let r = run(&prog, &quotas).expect("main returning must end the program cleanly");
    assert_eq!(r.output, "main done\n");
}

#[test]
fn awaited_worker_output_precedes_its_result() {
    let src = "\
.func main
    PUSH_STR \"worker\"
    SPAWN 0
    AWAIT
    CAP_CALL \"io.print\" 1
    RET
.func worker
    PUSH_STR \"working\"
    CAP_CALL \"io.print\" 1
    PUSH 42
    RET";
    let r = run_src_with_perms(src, &["io.print"]);
    assert_eq!(r.output, "working\n42\n");
}

#[test]
fn worker_output_is_kept_when_it_finishes_after_main_yields() {
    // Before #177 the worker's print was lost: only main's buffer was returned.
    let src = "\
.func main
    PUSH_STR \"worker\"
    SPAWN 0
    POP
    YIELD
    PUSH_STR \"main\"
    CAP_CALL \"io.print\" 1
    RET
.func worker
    PUSH_STR \"from worker\"
    CAP_CALL \"io.print\" 1
    RET";
    let r = run_src_with_perms(src, &["io.print"]);
    assert_eq!(r.output, "from worker\nmain\n");
}

// ── #161: the portable VM (crush-web) runs green tasks like the scheduler ─────
//
// The portable VM used to record a spawn and run it only when awaited; YIELD
// was a no-op. Each program here runs on both engines and must print the
// same thing (and the expected text).

fn run_both(src: &str) -> String {
    let prog = assemble(src, Some(&["io.print"]), None).expect("assembly");
    let native = run(&prog, &Quotas::default())
        .expect("scheduler run")
        .output;
    let mut pvm = crate::portable_vm::PortableVm::new(prog);
    let portable = pvm.run().expect("portable run").output;
    assert_eq!(portable, native, "portable VM and scheduler disagree");
    native
}

#[test]
fn engines_agree_yield_runs_spawned_worker() {
    // The program from #161: `spawn worker(); yield; print("m")`.
    let src = "\
.func main
    PUSH_STR \"worker\"
    SPAWN 0
    POP
    YIELD
    PUSH_STR \"m\"
    CAP_CALL \"io.print\" 1
    RET
.func worker
    PUSH_STR \"w\"
    CAP_CALL \"io.print\" 1
    RET";
    assert_eq!(run_both(src), "w\nm\n");
}

#[test]
fn engines_agree_interleaved_output_order() {
    assert_eq!(run_both(INTERLEAVED), "w1\nm1\nw2\nm2\n");
}

#[test]
fn engines_agree_main_returning_ends_program() {
    let src = "\
.func main
    PUSH_STR \"spin\"
    SPAWN 0
    POP
    YIELD
    PUSH_STR \"main done\"
    CAP_CALL \"io.print\" 1
    RET
.func spin
loop:
    YIELD
    JMP loop";
    assert_eq!(run_both(src), "main done\n");
}

#[test]
fn engines_agree_await_after_task_already_finished() {
    // The worker finishes during the YIELD; awaiting it afterwards must still
    // deliver 42 and continue (the scheduler used to block forever here and
    // end the program silently).
    let src = "\
.func main
    PUSH_STR \"work\"
    SPAWN 0
    YIELD
    AWAIT
    CAP_CALL \"io.print\" 1
    PUSH_STR \"after\"
    CAP_CALL \"io.print\" 1
    RET
.func work
    PUSH 42
    RET";
    assert_eq!(run_both(src), "42\nafter\n");
}

#[test]
fn engines_agree_spawn_args_and_await() {
    let src = "\
.func main
    PUSH 20
    PUSH 22
    PUSH_STR \"add\"
    SPAWN 2
    AWAIT
    CAP_CALL \"io.print\" 1
    RET
.func add
    ADD
    RET";
    assert_eq!(run_both(src), "42\n");
}

#[test]
fn engines_agree_time_slice_preempts_without_yield() {
    // No YIELD anywhere: main counts to 200 then prints; the worker must get a
    // turn when main's 50-instruction slice runs out, on both engines.
    let src = "\
.func main
    PUSH_STR \"worker\"
    SPAWN 0
    POP
    PUSH 0
    STORE 0
loop:
    LOAD 0
    PUSH 1
    ADD
    STORE 0
    LOAD 0
    PUSH 200
    LT
    JNZ loop
    PUSH_STR \"main\"
    CAP_CALL \"io.print\" 1
    RET
.func worker
    PUSH_STR \"worker\"
    CAP_CALL \"io.print\" 1
    RET";
    assert_eq!(run_both(src), "worker\nmain\n");
}

// Spawning an unknown function used to hand back null, and `await` turned
// that into a null result (`spawn w(21)` after #192 printed `null`, not `42`).
#[test]
fn engines_agree_spawn_of_unknown_function_is_an_error() {
    let prog = assemble(
        ".func main\n    PUSH_STR \"nope\"\n    SPAWN 0\n    RET",
        None,
        None,
    )
    .expect("assembly");
    let native = run(&prog, &Quotas::default())
        .map(|r| r.output)
        .map_err(|e| e.to_string());
    let portable = crate::portable_vm::PortableVm::new(prog)
        .run()
        .map(|r| r.output)
        .map_err(|e| e.to_string());
    assert_eq!(portable, native, "portable VM and scheduler disagree");
    assert_eq!(native, Err("call to unknown function: nope".to_string()));
}

#[test]
fn engines_agree_halt_in_a_task_ends_only_that_task() {
    // The worker HALTs with 42 on its stack: main keeps running, AWAIT gets
    // 42, and main's own prints after it still happen.
    let src = "\
.func main
    PUSH_STR \"worker\"
    SPAWN 0
    AWAIT
    CAP_CALL \"io.print\" 1
    PUSH_STR \"main continues\"
    CAP_CALL \"io.print\" 1
    RET
.func worker
    PUSH_STR \"worker\"
    CAP_CALL \"io.print\" 1
    PUSH 42
    HALT";
    assert_eq!(run_both(src), "worker\n42\nmain continues\n");
}

#[test]
fn halt_in_main_still_ends_the_program_with_tasks_alive() {
    let src = "\
.func main
    PUSH_STR \"spin\"
    SPAWN 0
    POP
    YIELD
    PUSH_STR \"bye\"
    CAP_CALL \"io.print\" 1
    HALT
.func spin
loop:
    YIELD
    JMP loop";
    assert_eq!(run_both(src), "bye\n");
}

// ── Track A: non-blocking HostCap::start_async & WaitState::Cap ──────────────

struct CountdownOp {
    remaining_polls: usize,
    outcome: Option<Result<Option<Value>, crate::host::HostCapError>>,
}

impl crate::PendingCapOp for CountdownOp {
    fn poll(&mut self) -> crate::PendingPoll {
        if self.remaining_polls > 0 {
            self.remaining_polls -= 1;
            crate::PendingPoll::Pending { wake_at: None }
        } else {
            crate::PendingPoll::Ready(self.outcome.take().expect("polled after ready"))
        }
    }
}

struct MockAsyncCap {
    name: &'static str,
    polls_before_ready: usize,
    fail: bool,
}

impl crate::HostCap for MockAsyncCap {
    fn spec(&self) -> crate::HostCapSpec {
        crate::HostCapSpec {
            name: self.name.to_string(),
            argc: Some(1),
            returns: true,
        }
    }

    fn call(&self, args: Vec<Value>) -> Result<Option<Value>, String> {
        if self.fail {
            Err("mock async failure".into())
        } else {
            Ok(Some(args.into_iter().next().unwrap_or(Value::Null)))
        }
    }

    fn start_async(&self, args: Vec<Value>, _deadline_ms: u64) -> crate::HostCapPoll {
        let val = args.into_iter().next().unwrap_or(Value::Null);
        let outcome = if self.fail {
            Err(crate::host::HostCapError::TimedOut {
                timeout_ms: 5,
                message: "mock async timeout".into(),
            })
        } else {
            Ok(Some(val))
        };
        if self.polls_before_ready == 0 {
            crate::HostCapPoll::Ready(outcome)
        } else {
            crate::HostCapPoll::Pending {
                op: Box::new(CountdownOp {
                    remaining_polls: self.polls_before_ready,
                    outcome: Some(outcome),
                }),
                wake_at: None,
            }
        }
    }
}

#[test]
fn start_async_parks_and_interleaves_green_threads() {
    let src = "\
.func main
    PUSH_STR \"worker\"
    SPAWN 0
    STORE 0
    PUSH_STR \"main-start\"
    CAP_CALL \"io.print\" 1
    PUSH_STR \"main-done\"
    CAP_CALL \"mock.slow\" 1
    CAP_CALL \"io.print\" 1
    LOAD 0
    AWAIT
    CAP_CALL \"io.print\" 1
    HALT
.func worker
    PUSH_STR \"worker-start\"
    CAP_CALL \"io.print\" 1
    PUSH_STR \"worker-done\"
    CAP_CALL \"mock.fast\" 1
    RET";
    let prog = assemble(src, Some(&["io.print", "mock.slow", "mock.fast"]), None).unwrap();
    let mut caps = crate::HostCaps::new();
    caps.register(Box::new(MockAsyncCap {
        name: "mock.slow",
        polls_before_ready: 3,
        fail: false,
    }));
    caps.register(Box::new(MockAsyncCap {
        name: "mock.fast",
        polls_before_ready: 1,
        fail: false,
    }));
    let res = crate::run_with_caps(&prog, &Quotas::default(), Some(&caps)).unwrap();
    assert_eq!(
        res.output,
        "main-start\nworker-start\nmain-done\nworker-done\n"
    );
}

#[test]
fn start_async_error_is_catchable_by_try_catch() {
    let src = "\
.func main
    ENTER_TRY catch_lbl
    PUSH_STR \"boom\"
    CAP_CALL \"mock.fail\" 1
    EXIT_TRY
    PUSH_STR \"unreachable\"
    CAP_CALL \"io.print\" 1
    HALT
catch_lbl:
    CAP_CALL \"io.print\" 1
    HALT";
    let prog = assemble(src, Some(&["io.print", "mock.fail"]), None).unwrap();
    let mut caps = crate::HostCaps::new();
    caps.register(Box::new(MockAsyncCap {
        name: "mock.fail",
        polls_before_ready: 2,
        fail: true,
    }));
    let res = crate::run_with_caps(&prog, &Quotas::default(), Some(&caps)).unwrap();
    assert!(
        res.output.contains("mock async timeout"),
        "expected caught timeout error, got: {:?}",
        res.output
    );
}

#[test]
fn portable_vm_falls_back_to_sync_call_with_deadline() {
    let src = "\
.func main
    PUSH_STR \"hello\"
    CAP_CALL \"mock.async\" 1
    CAP_CALL \"io.print\" 1
    HALT";
    let prog = assemble(src, Some(&["io.print", "mock.async"]), None).unwrap();
    let mut caps = crate::HostCaps::new();
    caps.register(Box::new(MockAsyncCap {
        name: "mock.async",
        polls_before_ready: 2,
        fail: false,
    }));
    let sched = crate::run_with_caps(&prog, &Quotas::default(), Some(&caps)).unwrap();
    let mut pvm = crate::PortableVm::new(prog);
    pvm.set_host_caps(caps);
    let portable = pvm.run().unwrap();
    assert_eq!(sched.output, "hello\n");
    assert_eq!(portable.output, sched.output);
}

#[cfg(feature = "transcript")]
#[test]
fn start_async_single_task_transcript_is_deterministic() {
    let src = "\
.func main
    PUSH_STR \"fast\"
    CAP_CALL \"mock.ready\" 1
    CAP_CALL \"io.print\" 1
    PUSH_STR \"parked\"
    CAP_CALL \"mock.pending\" 1
    CAP_CALL \"io.print\" 1
    HALT";
    let prog = assemble(src, Some(&["io.print", "mock.ready", "mock.pending"]), None).unwrap();
    let mut caps = crate::HostCaps::new();
    caps.register(Box::new(MockAsyncCap {
        name: "mock.ready",
        polls_before_ready: 0,
        fail: false,
    }));
    caps.register(Box::new(MockAsyncCap {
        name: "mock.pending",
        polls_before_ready: 2,
        fail: false,
    }));

    let (res1, d1) =
        crate::run_scheduled_with_transcript(&prog, &Quotas::default(), Some(&caps), None);
    let (res2, d2) =
        crate::run_scheduled_with_transcript(&prog, &Quotas::default(), Some(&caps), None);
    let res1 = res1.unwrap();
    let res2 = res2.unwrap();

    assert_eq!(res1.output, "fast\nparked\n");
    assert_eq!(res2.output, res1.output);
    assert_eq!(
        d1, d2,
        "single-task start_async transcript must be deterministic across runs"
    );

    // Ready vs Pending paths for the same cap call must produce the identical
    // single-task transcript digest (proving Pending completion records the
    // exact same cap event as Ready).
    let mut sync_caps = crate::HostCaps::new();
    sync_caps.register(Box::new(MockAsyncCap {
        name: "mock.ready",
        polls_before_ready: 0,
        fail: false,
    }));
    sync_caps.register(Box::new(MockAsyncCap {
        name: "mock.pending",
        polls_before_ready: 0,
        fail: false,
    }));
    let (res_sync, d_sync) =
        crate::run_scheduled_with_transcript(&prog, &Quotas::default(), Some(&sync_caps), None);
    assert_eq!(res_sync.unwrap().output, "fast\nparked\n");
    assert_eq!(
        d1, d_sync,
        "Pending start_async completion must record the same transcript event as Ready"
    );
}
