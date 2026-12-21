//! JIT call frames and locals stay inside `JitContext::locals` and
//! `JitContext::call_stack`.
//!
//! A call is refused once the callee's frame would not fit; programs whose
//! frames are too large for any callee run on FastVM. Every local access
//! checks its slot. Indices a host sets on the context are checked before a
//! run or resume, and an error already raised is not turned into a catchable
//! throw.

use crush_jit::JitEngine;
use crush_jit::runtime::{JIT_MAX_CALL_DEPTH, JIT_STACK_SIZE, JitContext};
use crush_vm::fastvm::{
    FastError, FastInstr, FastOp, FastVM, FastYield, Hal, LoweredProgram, SymbolTables,
};
use crush_vm::memory::Arena;
use crush_vm::value::RuntimeValue;
use std::sync::Arc;

#[derive(Debug)]
struct H;
impl Hal for H {}

fn ins(op: FastOp, arg: u64) -> FastInstr {
    FastInstr::new(op, arg, 0)
}

const MARKER: u64 = 0x0000_4141_4141_4141;

/// `main` uses local `main_locals - 1` and calls `f` once; `f` stores a marker
/// in local `callee_local` and returns 9.
fn one_call(main_locals: u64, callee_local: u64) -> LoweredProgram {
    let instrs = vec![
        ins(FastOp::PushInt, 1),
        ins(FastOp::StoreLocal, main_locals - 1),
        ins(FastOp::Call, 0),
        ins(FastOp::Halt, 0),
        // f
        ins(FastOp::PushFloat, MARKER),
        ins(FastOp::StoreLocal, callee_local),
        ins(FastOp::PushInt, 9),
        ins(FastOp::Return, 0),
    ];
    let mut symbols = SymbolTables::new();
    symbols.intern_string("f");
    symbols.functions.insert("f".into(), (4, 8, 0));
    LoweredProgram {
        instructions: instrs,
        symbols,
        entry_point: 0,
    }
}

/// `f` uses `frame_locals` locals and calls itself without end.
fn endless_recursion(frame_locals: u64) -> LoweredProgram {
    let instrs = vec![
        ins(FastOp::Call, 0),
        ins(FastOp::Halt, 0),
        // f
        ins(FastOp::PushFloat, MARKER),
        ins(FastOp::StoreLocal, frame_locals - 1),
        ins(FastOp::Call, 0),
        ins(FastOp::Return, 0),
    ];
    let mut symbols = SymbolTables::new();
    symbols.intern_string("f");
    symbols.functions.insert("f".into(), (2, 6, 0));
    LoweredProgram {
        instructions: instrs,
        symbols,
        entry_point: 0,
    }
}

struct Run {
    result: anyhow::Result<FastYield>,
    ctx: Box<JitContext>,
    compiled: u64,
    arena_ok: bool,
}

fn run_jit_with(p: &LoweredProgram, setup: impl FnOnce(&mut JitContext)) -> Run {
    let engine = JitEngine::new().unwrap();
    let mut ctx = Box::new(JitContext::new());
    ctx.budget = 1_000_000;
    setup(&mut ctx);
    let mut arena = Arena::new();
    let want = &mut arena as *mut Arena as usize;
    let result = engine.run_with_ctx(p, &mut ctx, &mut arena);
    let arena_ok = ctx.arena as usize == want;
    Run {
        result,
        ctx,
        compiled: engine.compilation_count(),
        arena_ok,
    }
}

fn run_jit(p: &LoweredProgram) -> Run {
    run_jit_with(p, |_| {})
}

/// The fields right after `locals` keep the values a fresh run gives them.
fn assert_fields_after_locals_intact(r: &Run) {
    let fresh = JitContext::new();
    assert_eq!(r.ctx.n_locals, fresh.n_locals, "n_locals");
    assert!(r.arena_ok, "arena pointer");
    assert_ne!(r.ctx.capabilities as u64, MARKER, "capabilities pointer");
    assert_ne!(r.ctx.hal as u64, MARKER, "hal pointer");
}

#[test]
fn a_frame_too_large_for_any_callee_falls_back_to_fastvm() {
    for (main_locals, callee_local) in [(33, 0), (64, 0), (64, 4), (64, 63)] {
        let p = one_call(main_locals, callee_local);
        let r = run_jit(&p);
        assert_eq!(r.compiled, 0, "{main_locals} locals: no callee frame fits");
        let fast = FastVM::new(p.clone(), vec![], Arc::new(H)).run(1_000_000);
        assert_eq!(format!("{:?}", r.result.unwrap()), format!("{fast:?}"));
    }
}

#[test]
fn calls_that_fit_still_run_on_the_jit() {
    for main_locals in [1, 2, 16, 32] {
        let p = one_call(main_locals, main_locals - 1);
        let r = run_jit(&p);
        assert_eq!(r.compiled, 1, "{main_locals} locals");
        assert!(
            matches!(
                r.result,
                Ok(FastYield::Finished(Some(RuntimeValue::Int(9))))
            ),
            "{main_locals} locals: {:?}",
            r.result
        );
        assert_fields_after_locals_intact(&r);
    }
}

#[test]
fn endless_recursion_stops_inside_the_frames_for_every_frame_size() {
    for frame_locals in [1, 2, 3, 5, 8, 16, 21, 32] {
        let r = run_jit(&endless_recursion(frame_locals));
        assert_eq!(r.compiled, 1, "frame size {frame_locals}");
        assert!(
            matches!(r.result, Ok(FastYield::Error(_))),
            "frame size {frame_locals}: {:?}",
            r.result
        );
        let frames = (64 / frame_locals as usize).min(JIT_MAX_CALL_DEPTH);
        assert!(
            r.ctx.call_stack_top < frames,
            "frame size {frame_locals}: call_stack_top {} of {frames}",
            r.ctx.call_stack_top
        );
        assert_fields_after_locals_intact(&r);
    }
}

#[test]
fn host_set_indices_out_of_range_are_refused_before_running() {
    let p = one_call(1, 0);
    type Case = (&'static str, fn(&mut JitContext));
    let cases: [Case; 4] = [
        ("stack_top", |c| c.stack_top = JIT_STACK_SIZE + 1),
        ("call_stack_top", |c| {
            c.call_stack_top = JIT_MAX_CALL_DEPTH + 1
        }),
        ("call_stack_top huge", |c| c.call_stack_top = usize::MAX),
        ("handler_stack_top", |c| c.handler_stack_top = 17),
    ];
    for (name, setup) in cases {
        let r = run_jit_with(&p, setup);
        match &r.result {
            Ok(FastYield::Error(FastError::ExecutionError(m))) => {
                assert!(m.contains("out of range"), "{name}: {m}")
            }
            other => panic!("{name}: expected a refusal, got {other:?}"),
        }
        // Refused before anything ran: nothing was written.
        assert_eq!(r.ctx.n_locals, JitContext::new().n_locals, "{name}");
        assert!(r.ctx.arena.is_null(), "{name}: refused before setup");
    }
}

#[test]
fn a_local_access_outside_the_frames_stops_with_an_error() {
    // call_stack_top at the limit passes the entry check; the first local
    // store would land past `locals`.
    let p = LoweredProgram {
        instructions: vec![
            ins(FastOp::PushFloat, MARKER),
            ins(FastOp::StoreLocal, 0),
            ins(FastOp::PushInt, 2),
            ins(FastOp::Halt, 0),
        ],
        symbols: SymbolTables::new(),
        entry_point: 0,
    };
    let r = run_jit_with(&p, |c| c.call_stack_top = JIT_MAX_CALL_DEPTH);
    assert_eq!(r.compiled, 1);
    match &r.result {
        Ok(FastYield::Error(FastError::ExecutionError(m))) => {
            assert!(m.contains("call frame out of range"), "{m}")
        }
        other => panic!("expected a frame error, got {other:?}"),
    }
    assert_fields_after_locals_intact(&r);
}

#[test]
fn an_error_raised_before_a_caught_throw_still_ends_the_run() {
    let mut instrs = vec![ins(FastOp::EnterTry, 0)]; // handler patched below
    for i in 0..JIT_STACK_SIZE {
        instrs.push(ins(FastOp::PushInt, i as u64));
    }
    instrs.push(ins(FastOp::PushStr, 0)); // the stack is full: dropped
    instrs.push(ins(FastOp::Throw, 0));
    instrs.push(ins(FastOp::Halt, 0));
    let handler = instrs.len();
    instrs.push(ins(FastOp::Halt, 0));
    instrs[0] = ins(FastOp::EnterTry, handler as u64);
    let mut symbols = SymbolTables::new();
    symbols.intern_string("s");
    let p = LoweredProgram {
        instructions: instrs,
        symbols,
        entry_point: 0,
    };
    let r = run_jit(&p);
    assert_eq!(r.compiled, 1);
    match &r.result {
        Ok(FastYield::Error(FastError::ExecutionError(m))) => {
            assert!(m.contains("value stack"), "{m}")
        }
        other => panic!("expected the value-stack error, got {other:?}"),
    }
}
