//! A capability call with no capability at its index is refused by the JIT
//! with the same error FastVM returns (#436, #472), and nothing after it runs.

use crush_jit::JitEngine;
use crush_vm::fastvm::{
    Capability, FastError, FastInstr, FastOp, FastVM, FastYield, Hal, LoweredProgram, SymbolTables,
};
use crush_vm::memory::Arena;
use crush_vm::value::RuntimeValue;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug)]
struct H;
impl Hal for H {}

/// Returns its first argument as an int plus `add`, and counts its calls.
#[derive(Debug)]
struct Cap {
    add: i64,
    calls: Arc<AtomicUsize>,
}

impl Capability for Cap {
    fn name(&self) -> &str {
        "str.ord"
    }
    fn call(
        &self,
        _arena: &mut Arena,
        args: Vec<RuntimeValue>,
        _hal: Arc<dyn Hal>,
    ) -> anyhow::Result<RuntimeValue> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        match args.as_slice() {
            [RuntimeValue::Int(x)] => Ok(RuntimeValue::Int(x + self.add)),
            other => anyhow::bail!("unexpected args: {other:?}"),
        }
    }
}

fn ins(op: FastOp, arg: u64, arg2: u32) -> FastInstr {
    FastInstr::new(op, arg, arg2)
}

fn program(instructions: Vec<FastInstr>, caps: &[&str]) -> LoweredProgram {
    let mut symbols = SymbolTables::new();
    for name in caps {
        symbols.register_capability(name);
    }
    LoweredProgram {
        instructions,
        symbols,
        entry_point: 0,
    }
}

fn fastvm(p: &LoweredProgram, caps: Vec<Arc<dyn Capability>>) -> FastYield {
    FastVM::new(p.clone(), caps, Arc::new(H)).run(1_000)
}

/// Runs on the JIT and checks the program really compiled, so a silent FastVM
/// fallback cannot pass.
fn jit(p: &LoweredProgram, caps: Vec<Arc<dyn Capability>>) -> FastYield {
    let engine = JitEngine::new()
        .expect("JitEngine::new")
        .with_capabilities(caps);
    let result = engine.run(p).expect("JIT run");
    assert!(engine.compilation_count() >= 1, "JIT did not compile");
    result
}

fn assert_refused(p: &LoweredProgram, caps: impl Fn() -> Vec<Arc<dyn Capability>>, index: u32) {
    for (engine, result) in [("FastVM", fastvm(p, caps())), ("JIT", jit(p, caps()))] {
        assert!(
            matches!(result, FastYield::Error(FastError::InvalidCapability(i)) if i == index),
            "{engine}: {result:?}"
        );
    }
}

#[test]
fn a_missing_capability_is_refused() {
    for name in ["str.ord", "io.print", "fs.read", "net.connect"] {
        let p = program(
            vec![
                ins(FastOp::PushInt, 65, 0),
                ins(FastOp::CapCall, 0, 1),
                ins(FastOp::Halt, 0, 0),
            ],
            &[name],
        );
        assert_refused(&p, Vec::new, 0);
    }
}

#[test]
fn an_ungranted_capability_is_refused_and_stops_the_run() {
    // Index 0 is granted and index 1 is not: the refusal names index 1, and
    // the granted call after it never happens.
    let p = program(
        vec![
            ins(FastOp::PushInt, 65, 0),
            ins(FastOp::CapCall, 1, 1),
            ins(FastOp::CapCall, 0, 1),
            ins(FastOp::Halt, 0, 0),
        ],
        &["str.ord", "fs.read"],
    );
    let calls = Arc::new(AtomicUsize::new(0));
    assert_refused(
        &p,
        || {
            vec![Arc::new(Cap {
                add: 0,
                calls: calls.clone(),
            })]
        },
        1,
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn a_try_does_not_catch_the_refusal() {
    let p = program(
        vec![
            ins(FastOp::EnterTry, 4, 0),
            ins(FastOp::PushInt, 65, 0),
            ins(FastOp::CapCall, 0, 1),
            ins(FastOp::Halt, 0, 0),
            ins(FastOp::PushInt, 7, 0),
            ins(FastOp::Halt, 0, 0),
        ],
        &["str.ord"],
    );
    assert_refused(&p, Vec::new, 0);
}

#[test]
fn a_granted_call_is_unchanged() {
    let p = program(
        vec![
            ins(FastOp::PushInt, 65, 0),
            ins(FastOp::CapCall, 0, 1),
            ins(FastOp::Halt, 0, 0),
        ],
        &["str.ord"],
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let caps = || -> Vec<Arc<dyn Capability>> {
        vec![Arc::new(Cap {
            add: 1,
            calls: calls.clone(),
        })]
    };
    for (engine, result) in [("FastVM", fastvm(&p, caps())), ("JIT", jit(&p, caps()))] {
        assert!(
            matches!(result, FastYield::Finished(Some(RuntimeValue::Int(66)))),
            "{engine}: {result:?}"
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}
