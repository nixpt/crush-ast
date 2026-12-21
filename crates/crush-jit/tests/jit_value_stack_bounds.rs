//! The JIT value stack stays inside `JitContext::stack`.
//!
//! Every compiled push/pop/peek/poke checks its slot against
//! `JIT_STACK_SIZE`; a program that would go past either end stops with an
//! error, and the fields after the stack keep their values. `Pick` depths
//! the stack can never hold, `Roll` and `MathPow` fall back to FastVM. A capability call with no such capability fails closed, as on
//! FastVM.

use crush_jit::JitEngine;
use crush_jit::runtime::{JIT_STACK_SIZE, JitContext};
use crush_vm::fastvm::{
    FastError, FastInstr, FastOp, FastVM, FastYield, Hal, LoweredProgram, SymbolTables,
};
use crush_vm::memory::Arena;
use crush_vm::value::RuntimeValue;
use std::sync::Arc;

#[derive(Debug)]
struct H;
impl Hal for H {}

fn prog(instrs: Vec<FastInstr>) -> LoweredProgram {
    LoweredProgram {
        instructions: instrs,
        symbols: SymbolTables::new(),
        entry_point: 0,
    }
}

fn ins(op: FastOp, arg: u64) -> FastInstr {
    FastInstr::new(op, arg, 0)
}

/// Run on the JIT with a fresh context; returns the result and the context.
fn run_jit(p: &LoweredProgram) -> (anyhow::Result<FastYield>, Box<JitContext>, u64) {
    let engine = JitEngine::new().unwrap();
    let mut ctx = Box::new(JitContext::new());
    let mut arena = Arena::new();
    let r = engine.run_with_ctx(p, &mut ctx, &mut arena);
    (r, ctx, engine.compilation_count())
}

fn run_fastvm(p: &LoweredProgram) -> FastYield {
    FastVM::new(p.clone(), vec![], Arc::new(H)).run(1_000_000)
}

fn assert_stack_error(r: &anyhow::Result<FastYield>) {
    match r {
        Ok(FastYield::Error(FastError::ExecutionError(m))) => {
            assert!(m.contains("value stack"), "unexpected error message: {m}")
        }
        other => panic!("expected a value-stack error, got {other:?}"),
    }
}

fn pushes(n: usize) -> Vec<FastInstr> {
    (0..n).map(|i| ins(FastOp::PushInt, i as u64)).collect()
}

#[test]
fn push_past_the_end_stops_with_an_error() {
    let mut instrs = pushes(JIT_STACK_SIZE + 2);
    instrs.push(ins(FastOp::Halt, 0));
    let (r, ctx, compiled) = run_jit(&prog(instrs));
    assert_eq!(compiled, 1, "compiled, not a fallback");
    assert_stack_error(&r);
    assert_eq!(ctx.stack_top, JIT_STACK_SIZE);
    assert_eq!(
        ctx.locals[0],
        JitContext::new().locals[0],
        "locals untouched"
    );
}

#[test]
fn a_full_stack_leaves_the_following_fields_alone() {
    let helper_slots = 1300; // past every field after the stack
    let mut instrs = pushes(helper_slots);
    instrs.push(ins(FastOp::PushFloat, 0x0000_4141_4141_4141));
    instrs.push(ins(FastOp::Halt, 0));
    let engine = JitEngine::new().unwrap();
    let mut ctx = Box::new(JitContext::new());
    let mut arena = Arena::new();
    let r = engine.run_with_ctx(&prog(instrs), &mut ctx, &mut arena);
    assert_stack_error(&r);
    // run_with_ctx installs its own helper; it must still be there.
    let helper = ctx.helper_fn as u64;
    assert_ne!(helper, 0x0000_4141_4141_4141);
    assert_eq!(ctx.stack_top, JIT_STACK_SIZE);
    assert_eq!(ctx.call_stack_top, 0);
}

#[test]
fn pop_on_an_empty_stack_stops_with_an_error() {
    let p = prog(vec![ins(FastOp::Pop, 0), ins(FastOp::Halt, 0)]);
    let (r, ctx, compiled) = run_jit(&p);
    assert_eq!(compiled, 1);
    assert_stack_error(&r);
    assert_eq!(ctx.stack_top, 0);
}

#[test]
fn swap_and_dup_below_the_bottom_stop_with_an_error() {
    for p in [
        prog(vec![
            ins(FastOp::PushInt, 1),
            ins(FastOp::Swap, 0),
            ins(FastOp::Halt, 0),
        ]),
        prog(vec![ins(FastOp::Dup, 0), ins(FastOp::Halt, 0)]),
        prog(vec![
            ins(FastOp::PushInt, 1),
            ins(FastOp::Rot, 0),
            ins(FastOp::Halt, 0),
        ]),
    ] {
        let (r, ctx, _) = run_jit(&p);
        assert_stack_error(&r);
        assert!(ctx.stack_top <= JIT_STACK_SIZE);
    }
}

#[test]
fn pick_deeper_than_the_stack_stops_with_an_error() {
    let p = prog(vec![
        ins(FastOp::PushInt, 1),
        ins(FastOp::Pick, 5),
        ins(FastOp::Halt, 0),
    ]);
    let (r, ctx, compiled) = run_jit(&p);
    assert_eq!(compiled, 1);
    assert_stack_error(&r);
    assert_eq!(ctx.stack_top, 1);
}

#[test]
fn pick_depths_beyond_the_stack_size_fall_back() {
    for depth in [JIT_STACK_SIZE as u64, u32::MAX as u64 + 1, u64::MAX] {
        let p = prog(vec![
            ins(FastOp::PushInt, 1),
            ins(FastOp::Pick, depth),
            ins(FastOp::Halt, 0),
        ]);
        let (_, ctx, compiled) = run_jit(&p);
        assert_eq!(compiled, 0, "Pick {depth} should not compile");
        assert_eq!(ctx.stack_top, 0);
    }
}

#[test]
fn roll_falls_back_and_matches_fastvm() {
    let p = prog(vec![
        ins(FastOp::PushInt, 1),
        ins(FastOp::PushInt, 2),
        ins(FastOp::PushInt, 3),
        ins(FastOp::Roll, 2),
        ins(FastOp::Halt, 0),
    ]);
    let (r, _, compiled) = run_jit(&p);
    assert_eq!(compiled, 0, "Roll runs on FastVM");
    assert_eq!(format!("{:?}", r.unwrap()), format!("{:?}", run_fastvm(&p)));
}

#[test]
fn in_bounds_stack_ops_still_match_fastvm() {
    // Fill to exactly the limit, then read back through every op.
    let mut instrs = pushes(JIT_STACK_SIZE - 3);
    instrs.extend([
        ins(FastOp::Dup, 0),
        ins(FastOp::Pick, 2),
        ins(FastOp::Pick, 3),
        ins(FastOp::Swap, 0),
        ins(FastOp::Rot, 0),
        ins(FastOp::Halt, 0),
    ]);
    let p = prog(instrs);
    let (r, ctx, compiled) = run_jit(&p);
    assert_eq!(compiled, 1);
    // Halt moves the top into the result: the stack peaked at the limit.
    assert_eq!(ctx.stack_top, JIT_STACK_SIZE - 1);
    assert_eq!(format!("{:?}", r.unwrap()), format!("{:?}", run_fastvm(&p)));
}

#[test]
fn math_pow_falls_back_and_matches_fastvm() {
    let p = prog(vec![
        ins(FastOp::PushInt, 2),
        ins(FastOp::PushInt, 10),
        ins(FastOp::MathPow, 0),
        ins(FastOp::Halt, 0),
    ]);
    let (r, _, compiled) = run_jit(&p);
    assert_eq!(compiled, 0, "MathPow has no JIT helper: FastVM runs it");
    let fast = run_fastvm(&p);
    assert!(
        matches!(fast, FastYield::Finished(Some(RuntimeValue::Float(f))) if f == 1024.0),
        "{fast:?}"
    );
    assert_eq!(format!("{:?}", r.unwrap()), format!("{fast:?}"));
}

#[test]
fn cap_call_without_the_capability_fails_closed_like_fastvm() {
    let p = prog(vec![
        ins(FastOp::PushInt, 2),
        FastInstr::new(FastOp::CapCall, 0, 1),
        ins(FastOp::PushInt, 99),
        ins(FastOp::Halt, 0),
    ]);
    let fast = run_fastvm(&p);
    assert!(
        matches!(fast, FastYield::Error(FastError::InvalidCapability(0))),
        "FastVM: {fast:?}"
    );
    let (r, ctx, compiled) = run_jit(&p);
    assert_eq!(compiled, 1);
    match r {
        Ok(FastYield::Error(FastError::ExecutionError(m))) => {
            assert!(m.contains("Invalid capability index: 0"), "{m}")
        }
        other => panic!("JIT should fail closed, got {other:?}"),
    }
    assert!(ctx.stack_top <= JIT_STACK_SIZE);
}

#[test]
fn runtime_push_on_a_full_stack_sets_an_error_and_writes_nothing() {
    use crush_jit::value::JitValue;
    let mut ctx = Box::new(JitContext::new());
    let fresh = JitContext::new();
    for i in 0..JIT_STACK_SIZE as i64 + 5 {
        ctx.push(JitValue::int(i));
    }
    assert_eq!(ctx.stack_top, JIT_STACK_SIZE);
    assert_ne!(ctx.error, 0, "a full stack must stop the run");
    assert_eq!(ctx.locals[0], fresh.locals[0]);
    for _ in 0..JIT_STACK_SIZE {
        assert!(ctx.pop().is_some());
    }
    assert!(ctx.pop().is_none());
    assert!(ctx.top().is_none());
    assert_eq!(ctx.stack_top, 0);
}
