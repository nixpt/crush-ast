//! Crush source on the JIT: deep expressions, big array literals and an
//! ungranted `math.pow` in a loop keep the JIT value stack inside its bounds, and the
//! JIT either agrees with FastVM or stops with a clean value-stack error.

use crush_jit::JitEngine;
use crush_jit::runtime::{JIT_STACK_SIZE, JitContext};
use crush_vm::fastvm::{FastError, FastVM, FastYield, Hal, LoweredProgram};
use crush_vm::memory::Arena;
use crush_vm::value::RuntimeValue;
use std::sync::Arc;

#[derive(Debug)]
struct H;
impl Hal for H {}

/// Compile on a big thread stack (the recursive-descent frontend nests deep).
fn lower(src: String) -> LoweredProgram {
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || {
            let casm = crush_frontend::compile_crush_source(&src).expect("compiles");
            crush_vm::fastvm::lower_program(&casm).expect("lowers")
        })
        .unwrap()
        .join()
        .unwrap()
}

fn fastvm(p: &LoweredProgram) -> FastYield {
    FastVM::new(p.clone(), vec![], Arc::new(H)).run(10_000_000)
}

fn jit(p: &LoweredProgram) -> (FastYield, Box<JitContext>) {
    let engine = JitEngine::new().unwrap();
    let mut ctx = Box::new(JitContext::new());
    ctx.budget = 10_000_000;
    let mut arena = Arena::new();
    let r = engine.run_with_ctx(p, &mut ctx, &mut arena).expect("runs");
    (r, ctx)
}

/// `y = a + (a + (... a))` with `a` a parameter, so nothing folds and every
/// left operand stays live: the stack depth is about `depth`.
fn deep_sum(depth: usize) -> String {
    let mut e = String::from("a");
    for _ in 0..depth {
        e = format!("(a + {e})");
    }
    format!(
        "fn f(a) {{\n  let x = 7\n  let y = {e}\n  return x + y - y\n}}\nfn main() {{\n  return f(1)\n}}\n"
    )
}

#[test]
fn deep_expression_within_the_stack_matches_fastvm() {
    let p = lower(deep_sum(JIT_STACK_SIZE - 64));
    assert!(matches!(
        fastvm(&p),
        FastYield::Finished(Some(RuntimeValue::Int(7)))
    ));
    let (r, ctx) = jit(&p);
    assert!(
        matches!(r, FastYield::Finished(Some(RuntimeValue::Int(7)))),
        "{r:?}"
    );
    assert!(ctx.stack_top <= JIT_STACK_SIZE);
}

#[test]
fn deep_expression_past_the_stack_stops_cleanly() {
    let p = lower(deep_sum(JIT_STACK_SIZE + 16));
    assert!(matches!(
        fastvm(&p),
        FastYield::Finished(Some(RuntimeValue::Int(7)))
    ));
    let (r, ctx) = jit(&p);
    match &r {
        FastYield::Error(FastError::ExecutionError(m)) => assert!(m.contains("value stack"), "{m}"),
        other => panic!("expected a value-stack error, got {other:?}"),
    }
    assert_eq!(ctx.stack_top, JIT_STACK_SIZE);
    assert_eq!(ctx.call_stack_top, 1, "call frames untouched");
}

#[test]
fn large_array_literal_matches_fastvm() {
    let elems: Vec<String> = (0..JIT_STACK_SIZE + 40)
        .map(|i| (i % 7).to_string())
        .collect();
    let p = lower(format!(
        "fn main() {{\n  let x = 5\n  let a = [{}]\n  return x\n}}\n",
        elems.join(", ")
    ));
    let (r, ctx) = jit(&p);
    assert!(
        matches!(r, FastYield::Finished(Some(RuntimeValue::Int(5)))),
        "{r:?}"
    );
    assert!(ctx.stack_top <= JIT_STACK_SIZE);
}

#[test]
fn math_pow_in_a_loop_matches_fastvm() {
    let p = lower(
        "fn main() {\n  let p = 0.0\n  let i = 0\n  while i < 2000 {\n    p = math.pow(2, 3)\n    i = i + 1\n  }\n  return p\n}\n"
            .to_string(),
    );
    // No capability is granted here, so both engines refuse the first
    // `math.pow` call: FastVM with InvalidCapability, the JIT the same way.
    let fast = fastvm(&p);
    assert!(
        matches!(fast, FastYield::Error(FastError::InvalidCapability(0))),
        "{fast:?}"
    );
    let (r, ctx) = jit(&p);
    match &r {
        FastYield::Error(FastError::ExecutionError(m)) => {
            assert!(m.contains("Invalid capability index: 0"), "{m}")
        }
        other => panic!("JIT should fail closed like FastVM, got {other:?}"),
    }
    assert!(ctx.stack_top <= JIT_STACK_SIZE);
}

/// `main` with `lets` locals calls a five-local function.
fn many_locals_then_call(lets: usize) -> String {
    let mut body = String::new();
    for i in 0..lets {
        body.push_str(&format!("  let v{i} = {i}\n"));
    }
    let last = lets - 1;
    format!(
        "fn f(a) {{\n  let b = a\n  let c = 77\n  let d = 88\n  let e = 99\n  return b + c + d - e - d\n}}\nfn main() {{\n{body}  return f(1) + v{last}\n}}\n"
    )
}

#[test]
fn many_locals_and_a_call_match_fastvm() {
    for lets in [8, 30, 64] {
        let p = lower(many_locals_then_call(lets));
        let fast = fastvm(&p);
        assert!(
            matches!(fast, FastYield::Finished(Some(RuntimeValue::Int(_)))),
            "{lets}: {fast:?}"
        );
        let (r, ctx) = jit(&p);
        assert_eq!(format!("{r:?}"), format!("{fast:?}"), "{lets} locals");
        assert_eq!(ctx.n_locals, JitContext::new().n_locals, "{lets} locals");
    }
}
