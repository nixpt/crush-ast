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

// ── Track A: green-thread channels & non-blocking HostCap::start_async ────────

fn run_both_with_perms(src: &str, perms: &[&str]) -> String {
    let prog = assemble(src, Some(perms), None).expect("assemble");
    let sched = run(&prog, &Quotas::default()).expect("scheduler");
    let mut pvm = crate::portable_vm::PortableVm::new(prog);
    let port = pvm.run().expect("portable_vm");
    assert_eq!(
        sched.output, port.output,
        "scheduler vs portable_vm output mismatch"
    );
    sched.output
}

#[test]
fn chan_unbuffered_rendezvous_runs_identically_on_both_vms() {
    let src = "\
.func main
    CAP_CALL \"chan.new\" 0
    STORE 0
    LOAD 0
    PUSH_STR \"producer\"
    SPAWN 1
    STORE 1
    LOAD 0
    CAP_CALL \"chan.recv\" 1
    CAP_CALL \"io.print\" 1
    LOAD 0
    CAP_CALL \"chan.recv\" 1
    CAP_CALL \"io.print\" 1
    LOAD 1
    AWAIT
    POP
    HALT
.func producer
    STORE 0
    LOAD 0
    PUSH_STR \"first\"
    CAP_CALL \"chan.send\" 2
    POP
    LOAD 0
    PUSH_STR \"second\"
    CAP_CALL \"chan.send\" 2
    POP
    RET";
    let out = run_both_with_perms(src, &["chan.new", "chan.send", "chan.recv", "io.print"]);
    assert_eq!(out, "first\nsecond\n");
}

#[test]
fn chan_bounded_backpressure_and_close_on_both_vms() {
    let src = "\
.func main
    PUSH 2
    CAP_CALL \"chan.new\" 1
    STORE 0
    LOAD 0
    PUSH_STR \"sender\"
    SPAWN 1
    STORE 1
    LOAD 0
    CAP_CALL \"chan.recv\" 1
    CAP_CALL \"io.print\" 1
    LOAD 0
    CAP_CALL \"chan.recv\" 1
    CAP_CALL \"io.print\" 1
    LOAD 0
    CAP_CALL \"chan.recv\" 1
    CAP_CALL \"io.print\" 1
    LOAD 0
    CAP_CALL \"chan.recv\" 1
    CAP_CALL \"io.print\" 1
    LOAD 1
    AWAIT
    POP
    HALT
.func sender
    STORE 0
    LOAD 0
    PUSH 10
    CAP_CALL \"chan.send\" 2
    POP
    LOAD 0
    PUSH 20
    CAP_CALL \"chan.send\" 2
    POP
    LOAD 0
    PUSH 30
    CAP_CALL \"chan.send\" 2
    POP
    LOAD 0
    CAP_CALL \"chan.close\" 1
    POP
    RET";
    let out = run_both_with_perms(
        src,
        &["chan.new", "chan.send", "chan.recv", "chan.close", "io.print"],
    );
    assert_eq!(out, "10\n20\n30\nnull\n");
}

#[test]
fn chan_try_recv_reports_empty_value_and_closed_on_both_vms() {
    let src = "\
.func main
    PUSH 1
    CAP_CALL \"chan.new\" 1
    STORE 0
    LOAD 0
    CAP_CALL \"chan.try_recv\" 1
    DUP
    GET_FIELD \"ok\"
    CAP_CALL \"io.print\" 1
    GET_FIELD \"closed\"
    CAP_CALL \"io.print\" 1
    LOAD 0
    PUSH 99
    CAP_CALL \"chan.send\" 2
    POP
    LOAD 0
    CAP_CALL \"chan.try_recv\" 1
    DUP
    GET_FIELD \"ok\"
    CAP_CALL \"io.print\" 1
    GET_FIELD \"value\"
    CAP_CALL \"io.print\" 1
    LOAD 0
    CAP_CALL \"chan.close\" 1
    POP
    LOAD 0
    CAP_CALL \"chan.try_recv\" 1
    GET_FIELD \"closed\"
    CAP_CALL \"io.print\" 1
    HALT";
    let out = run_both_with_perms(
        src,
        &[
            "chan.new",
            "chan.send",
            "chan.try_recv",
            "chan.close",
            "io.print",
        ],
    );
    assert_eq!(out, "false\nfalse\ntrue\n99\ntrue\n");
}

#[test]
fn nonblocking_host_cap_overlaps_two_green_threads() {
    struct TestTimerCap;
    struct TestTimerOp {
        wake_at: std::time::Instant,
        tag: String,
    }
    impl crate::PendingCapOp for TestTimerOp {
        fn poll(&mut self) -> crate::PendingPoll {
            if std::time::Instant::now() >= self.wake_at {
                crate::PendingPoll::Ready(Ok(Some(Value::Str(self.tag.clone()))))
            } else {
                crate::PendingPoll::Pending {
                    wake_at: Some(self.wake_at),
                }
            }
        }
    }
    impl crate::HostCap for TestTimerCap {
        fn spec(&self) -> crate::HostCapSpec {
            crate::HostCapSpec {
                name: "test.delay".into(),
                argc: Some(2),
                returns: true,
            }
        }
        fn call(&self, _args: Vec<Value>) -> Result<Option<Value>, String> {
            unreachable!("scheduler uses start_async")
        }
        fn start_async(&self, args: Vec<Value>, _deadline_ms: u64) -> crate::HostCapPoll {
            let Value::Int(ms) = args[0] else {
                return crate::HostCapPoll::Ready(Err("expected int".to_string().into()));
            };
            let tag = args[1].to_string();
            let wake_at =
                std::time::Instant::now() + std::time::Duration::from_millis(ms as u64);
            crate::HostCapPoll::Pending {
                op: Box::new(TestTimerOp { wake_at, tag }),
                wake_at: Some(wake_at),
            }
        }
    }

    let src = "\
.func main
    PUSH_STR \"t1\"
    PUSH_STR \"worker\"
    SPAWN 1
    STORE 0
    PUSH_STR \"t2\"
    PUSH_STR \"worker\"
    SPAWN 1
    STORE 1
    LOAD 0
    AWAIT
    CAP_CALL \"io.print\" 1
    LOAD 1
    AWAIT
    CAP_CALL \"io.print\" 1
    HALT
.func worker
    STORE 0
    PUSH 70
    LOAD 0
    CAP_CALL \"test.delay\" 2
    RET";
    let prog = assemble(src, Some(&["test.delay", "io.print"]), None).expect("assemble");
    let mut caps = crate::HostCaps::new();
    caps.register(Box::new(TestTimerCap));
    let start = std::time::Instant::now();
    let res = crate::run_with_caps(&prog, &Quotas::default(), Some(&caps)).expect("run");
    let elapsed = start.elapsed();
    assert_eq!(res.output, "t1\nt2\n");
    assert!(
        elapsed < std::time::Duration::from_millis(130),
        "two 70ms non-blocking sleeps should overlap (<130ms), took {elapsed:?}"
    );
}

// ── Track B & C: OS worker threads, attenuated HostCaps, and xchan.* ─────────

#[test]
fn thread_spawn_and_join_runs_on_os_threads_with_captures_and_args() {
    let src = "\
.func main
    PUSH 10
    MAKE_CLOSURE add_captured 1 1
    STORE 0
    LOAD 0
    PUSH 5
    NEW_ARRAY 1
    CAP_CALL \"thread.spawn\" 2
    STORE 1
    LOAD 0
    PUSH 32
    NEW_ARRAY 1
    CAP_CALL \"thread.spawn\" 2
    STORE 2
    LOAD 1
    CAP_CALL \"thread.join\" 1
    CAP_CALL \"io.print\" 1
    LOAD 2
    CAP_CALL \"thread.join\" 1
    CAP_CALL \"io.print\" 1
    HALT
.func add_captured
    STORE 0
    STORE 1
    LOAD 0
    LOAD 1
    ADD
    RET";
    let prog = assemble(
        src,
        Some(&["thread.spawn", "thread.join", "io.print"]),
        None,
    )
    .expect("assemble");
    let res = run(&prog, &Quotas::default()).expect("run");
    assert_eq!(res.output, "15\n42\n");
}

#[test]
fn xchan_bounded_backpressure_across_os_worker_and_main() {
    let src = "\
.func main
    PUSH 2
    CAP_CALL \"xchan.new\" 1
    STORE 0
    MAKE_CLOSURE producer 1 0
    LOAD 0
    NEW_ARRAY 1
    CAP_CALL \"thread.spawn\" 2
    STORE 1
    LOAD 0
    CAP_CALL \"xchan.recv\" 1
    CAP_CALL \"io.print\" 1
    LOAD 0
    CAP_CALL \"xchan.recv\" 1
    CAP_CALL \"io.print\" 1
    LOAD 0
    CAP_CALL \"xchan.recv\" 1
    CAP_CALL \"io.print\" 1
    LOAD 0
    CAP_CALL \"xchan.recv\" 1
    CAP_CALL \"io.print\" 1
    LOAD 0
    CAP_CALL \"xchan.recv\" 1
    CAP_CALL \"io.print\" 1
    LOAD 1
    CAP_CALL \"thread.join\" 1
    POP
    HALT
.func producer
    STORE 0
    LOAD 0
    PUSH 1
    CAP_CALL \"xchan.send\" 2
    POP
    LOAD 0
    PUSH 2
    CAP_CALL \"xchan.send\" 2
    POP
    LOAD 0
    PUSH 3
    CAP_CALL \"xchan.send\" 2
    POP
    LOAD 0
    PUSH 4
    CAP_CALL \"xchan.send\" 2
    POP
    LOAD 0
    CAP_CALL \"xchan.close\" 1
    POP
    RET";
    let prog = assemble(
        src,
        Some(&[
            "xchan.new",
            "xchan.send",
            "xchan.recv",
            "xchan.close",
            "thread.spawn",
            "thread.join",
            "io.print",
        ]),
        None,
    )
    .expect("assemble");
    let res = run(&prog, &Quotas::default()).expect("run");
    assert_eq!(res.output, "1\n2\n3\n4\nnull\n");
}

#[test]
fn thread_spawn_attenuates_host_caps_strictly() {
    struct SecretCap;
    impl crate::HostCap for SecretCap {
        fn spec(&self) -> crate::HostCapSpec {
            crate::HostCapSpec {
                name: "test.secret".into(),
                argc: Some(0),
                returns: true,
            }
        }
        fn call(&self, _args: Vec<Value>) -> Result<Option<Value>, String> {
            Ok(Some(Value::Str("ok-secret".into())))
        }
    }

    // Without opts.caps: worker cannot access host cap `test.secret`.
    let denied_src = "\
.func main
    MAKE_CLOSURE worker 0 0
    CAP_CALL \"thread.spawn\" 1
    CAP_CALL \"thread.join\" 1
    HALT
.func worker
    CAP_CALL \"test.secret\" 0
    RET";
    let prog = assemble(
        denied_src,
        Some(&["thread.spawn", "thread.join", "test.secret"]),
        None,
    )
    .expect("assemble");
    let mut caps = crate::HostCaps::new();
    caps.register(Box::new(SecretCap));
    let err = crate::run_with_caps(&prog, &Quotas::default(), Some(&caps)).unwrap_err();
    assert!(
        err.to_string().contains("unknown capability: test.secret"),
        "expected denied/unknown host cap in unprivileged worker, got: {err}"
    );

    // With opts.caps: ["test.secret"]: worker receives only that attenuated cap.
    let allowed_src = "\
.func main
    MAKE_CLOSURE worker 0 0
    NEW_ARRAY 0
    NEW_OBJ
    PUSH_STR \"test.secret\"
    NEW_ARRAY 1
    SET_FIELD \"caps\"
    CAP_CALL \"thread.spawn\" 3
    CAP_CALL \"thread.join\" 1
    CAP_CALL \"io.print\" 1
    HALT
.func worker
    CAP_CALL \"test.secret\" 0
    RET";
    let prog = assemble(
        allowed_src,
        Some(&["thread.spawn", "thread.join", "test.secret", "io.print"]),
        None,
    )
    .expect("assemble");
    let res = crate::run_with_caps(&prog, &Quotas::default(), Some(&caps)).expect("run");
    assert_eq!(res.output, "ok-secret\n");
}

#[test]
fn chan_select_wakes_on_ready_channel_and_timeout() {
    let src = "\
.func main
    PUSH 1
    CAP_CALL \"chan.new\" 1
    STORE 0
    PUSH 1
    CAP_CALL \"chan.new\" 1
    STORE 1
    LOAD 0
    LOAD 1
    NEW_ARRAY 2
    PUSH 15
    CAP_CALL \"chan.select\" 2
    GET_FIELD \"timeout\"
    CAP_CALL \"io.print\" 1
    LOAD 1
    PUSH_STR \"delayed\"
    CAP_CALL \"chan.send\" 2
    POP
    LOAD 0
    LOAD 1
    NEW_ARRAY 2
    PUSH 100
    CAP_CALL \"chan.select\" 2
    DUP
    GET_FIELD \"index\"
    CAP_CALL \"io.print\" 1
    GET_FIELD \"value\"
    CAP_CALL \"io.print\" 1
    HALT";
    let prog = assemble(
        src,
        Some(&["chan.new", "chan.send", "chan.select", "io.print"]),
        None,
    )
    .expect("assemble");
    let res = run(&prog, &Quotas::default()).expect("run");
    assert_eq!(res.output, "true\n1\ndelayed\n");
}

#[test]
fn task_cancel_stops_spawned_task_and_wakes_awaiter_on_both_vms() {
    let src = "\
.func main
    PUSH_STR \"forever\"
    SPAWN 0
    STORE 0
    YIELD
    LOAD 0
    CAP_CALL \"task.cancel\" 1
    CAP_CALL \"io.print\" 1
    LOAD 0
    AWAIT
    CAP_CALL \"io.print\" 1
    LOAD 0
    CAP_CALL \"task.cancel\" 1
    CAP_CALL \"io.print\" 1
    HALT
.func forever
loop:
    YIELD
    JMP loop";
    let out = run_both_with_perms(src, &["task.cancel", "io.print"]);
    assert_eq!(out, "true\nnull\nfalse\n");
}
