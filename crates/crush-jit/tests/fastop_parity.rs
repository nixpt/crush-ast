//! Differential test: every `FastOp` on the JIT against FastVM.
//!
//! Each case is a small hand-built [`LoweredProgram`] run on both engines. The
//! outcomes are compared by value (heap values are followed into each engine's
//! arena), and errors by the fact of failing, not by message.
//!
//! * [`ops_outside_the_known_families_agree`] is the ratchet: an op not listed
//!   in [`KNOWN_DIVERGENT`] must agree on every case.
//! * The `#[ignore]` tests are minimal repros, one per family of disagreement.
//!   `cargo test -p crush-jit --test fastop_parity -- --ignored` shows them.
//! * `cargo test -p crush-jit --test fastop_parity -- --ignored --nocapture
//!   print_table` prints the per-op table.
//!
//! # Measured on main at 53807f6f (debug build)
//!
//! 112 `FastOp`s: 25 refused (FastVM fallback), 42 agree, 45 differ.
//!
//! * Refused: `BitAnd BitOr BitXor BitNot Shl Shr MathPow Roll Yield Restart
//!   Watchdog ExportVar CallInterface ExecLang CrossLangCall` and the ten
//!   `Ai*` ops.
//! * Differ, as differing/compiled cases: `PushFloat` 1/1, `LoadLocal` 1/2,
//!   `Call` 2/5, `Return` 1/2, `CapCall` 2/38, `Add` 149/1157, `Sub` 8/1156,
//!   `Mul` 6/1156, `Div` 2/1157, `Mod` 88/1156, `Neg` 21/34, `Lt` 1/1157,
//!   `Index` 1133/1156, `Halt` 2/2, `Spawn` 1/2, `EnterTry` 2/3, `Throw` 1/5,
//!   `SetField` 33/34, `ArrSet` 500/1000, `ArrayPush` 1/1157, `TuplePush`,
//!   `ListPush`, `VectorPush`, `SetPush` 1122/1156 each, `Len` 22/34,
//!   `MakeRange` 1008/1024, `Break` 2/3, `Continue` 1/2, `TypeOf` 5/34,
//!   `Cast` 78/170, `StrContains StrSim StrStartsWith StrEndsWith` 1107/1156
//!   each, `StrSplit` 1114/1156, `StrReplace` 973/1000, `StrJoin` 1142/1156,
//!   `StrToUpper StrToLower StrTrim` 27/34 each, `MathSqrt MathAbs MathFloor
//!   MathCeil` 20/34 each, `MathRound` 22/34.
//!
//! The counts weigh wrong-type operands heavily: most differing cases are a
//! FastVM error that the JIT answers with null. The programs are hand-built,
//! so a difference here does not show that Crush source can reach it.
//! `LoadLocal`'s one is FastVM's: an unassigned slot reads as a dangling ref.
//! Release builds were not measured; `JitValue::int`'s range check is a
//! `debug_assert`.

use crush_jit::JitEngine;
use crush_jit::runtime::JitContext;
use crush_vm::fastvm::instructions::{CrossLangCallSite, ExecLangSite};
use crush_vm::fastvm::{
    Capability, FastInstr, FastOp, FastVM, FastYield, Hal, HostCallSite, InterfaceCallSite,
    LoweredProgram, SymbolTables,
};
use crush_vm::memory::{Arena, Object};
use crush_vm::value::RuntimeValue;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use FastOp as O;

// ── Running ──────────────────────────────────────────────────────────────────

#[derive(Debug)]
struct H;
impl Hal for H {}

type Log = Arc<Mutex<Vec<String>>>;

/// A capability that records its arguments, so a run's side effects can be
/// compared. Cap 0 returns its first argument, 1 fails, 2 returns a wide int,
/// 3 returns an inline string.
#[derive(Debug)]
struct Cap {
    kind: usize,
    log: Log,
}

impl Capability for Cap {
    fn name(&self) -> &str {
        "test.cap"
    }
    fn call(
        &self,
        arena: &mut Arena,
        args: Vec<RuntimeValue>,
        _: Arc<dyn Hal>,
    ) -> anyhow::Result<RuntimeValue> {
        let shown: Vec<String> = args.iter().map(|a| render(a, arena, 0)).collect();
        self.log.lock().unwrap().push(shown.join(","));
        match self.kind {
            0 => Ok(args.into_iter().next().unwrap_or(RuntimeValue::Null)),
            1 => anyhow::bail!("nope"),
            2 => Ok(RuntimeValue::Int(1 << 50)),
            _ => Ok(RuntimeValue::String("inline".into())),
        }
    }
}

fn caps(log: &Log) -> Vec<Arc<dyn Capability>> {
    (0..4)
        .map(|kind| {
            Arc::new(Cap {
                kind,
                log: log.clone(),
            }) as Arc<dyn Capability>
        })
        .collect()
}

fn render(v: &RuntimeValue, arena: &Arena, depth: usize) -> String {
    if depth > 4 {
        return "...".into();
    }
    let list = |items: &mut dyn Iterator<Item = &RuntimeValue>| {
        items
            .map(|i| render(i, arena, depth + 1))
            .collect::<Vec<_>>()
            .join(",")
    };
    let map = |m: &std::collections::HashMap<String, RuntimeValue>| {
        let sorted: BTreeMap<_, _> = m.iter().collect();
        sorted
            .iter()
            .map(|(k, v)| format!("{k}:{}", render(v, arena, depth + 1)))
            .collect::<Vec<_>>()
            .join(",")
    };
    match v {
        RuntimeValue::Int(i) => format!("int {i}"),
        RuntimeValue::Float(f) if f.is_nan() => "float NaN".into(),
        RuntimeValue::Float(f) => format!("float {f:?}"),
        RuntimeValue::Bool(b) => format!("bool {b}"),
        RuntimeValue::Null => "null".into(),
        RuntimeValue::String(s) => format!("str {s:?}"),
        RuntimeValue::Ref(i) => match arena.get(*i) {
            Some(Object::Str(s)) => format!("str {s:?}"),
            Some(Object::Array(a)) => format!("array[{}]", list(&mut a.iter())),
            Some(Object::Tuple(a)) => format!("tuple[{}]", list(&mut a.iter())),
            Some(Object::Vector(a)) => format!("vector[{}]", list(&mut a.iter())),
            Some(Object::Set(a)) => format!("set[{}]", list(&mut a.iter())),
            Some(Object::List(a)) => format!("list[{}]", list(&mut a.iter())),
            Some(Object::Map(m)) => format!("map{{{}}}", map(m)),
            Some(Object::Object {
                class_name, fields, ..
            }) => format!("{class_name}{{{}}}", map(fields)),
            Some(_) => "other object".into(),
            None => "dangling ref".into(),
        },
    }
}

/// What one engine did: the outcome and the capability calls it made.
#[derive(Debug, Clone, PartialEq)]
struct Seen {
    out: String,
    calls: Vec<String>,
}

/// Instructions a case may run. The JIT spends its budget per jump and never
/// stops on it, so no case may loop without end.
const BUDGET: u64 = 100_000;

fn run_fast(p: &LoweredProgram, budget: u64) -> Seen {
    let log = Log::default();
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut vm = FastVM::new(p.clone(), caps(&log), Arc::new(H));
        match vm.run(budget as u32) {
            FastYield::Finished(v) => format!(
                "ok {}",
                render(&v.unwrap_or(RuntimeValue::Null), vm.arena(), 0)
            ),
            FastYield::Value(v) => format!("ok {}", render(&v, vm.arena(), 0)),
            FastYield::Error(_) => "error".into(),
            FastYield::BudgetExhausted => "budget".into(),
            FastYield::Yielded => "host yield".into(),
            FastYield::Request(_) => "host yield".into(),
        }
    }));
    let calls = log.lock().unwrap_or_else(|e| e.into_inner()).clone();
    Seen {
        out: run.unwrap_or_else(|_| "panic".into()),
        calls,
    }
}

/// The JIT's outcome, and whether it compiled the program (`false`: it fell
/// back to FastVM, so the case says nothing about compiled code).
fn run_jit(p: &LoweredProgram, budget: u64) -> (Seen, bool) {
    let log = Log::default();
    let engine = JitEngine::new().unwrap().with_capabilities(caps(&log));
    let mut ctx = Box::new(JitContext::new());
    ctx.budget = budget;
    let mut arena = Arena::new();
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.run_with_ctx(p, &mut ctx, &mut arena)
    }));
    let Ok(result) = caught else {
        let calls = log.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let out = "compiler panic".into();
        return (Seen { out, calls }, true);
    };
    let compiled = engine.compilation_count() == 1;
    let out = match result {
        // The fallback's heap values live in its own arena, out of reach.
        Ok(_) if !compiled => "fallback".into(),
        Ok(FastYield::Finished(v)) => {
            format!("ok {}", render(&v.unwrap_or(RuntimeValue::Null), &arena, 0))
        }
        Ok(FastYield::Value(v)) => format!("ok {}", render(&v, &arena, 0)),
        Ok(FastYield::Error(_)) => "error".into(),
        Ok(FastYield::BudgetExhausted) => "budget".into(),
        Ok(FastYield::Yielded) | Ok(FastYield::Request(_)) => "host yield".into(),
        Err(_) => "compile error".into(),
    };
    let calls = log.lock().unwrap().clone();
    (Seen { out, calls }, compiled)
}

// ── Building programs ────────────────────────────────────────────────────────

const STRINGS: &[&str] = &[
    "", "a", "abc", "3", " x ", "k", "f", "int", "float", "string", "bool", "P", "héllo", "2.5",
];

fn sid(s: &str) -> u64 {
    STRINGS.iter().position(|x| *x == s).expect("in STRINGS") as u64
}

fn i(op: FastOp) -> FastInstr {
    FastInstr::simple(op)
}
fn a(op: FastOp, arg: u64) -> FastInstr {
    FastInstr::new(op, arg, 0)
}
fn int(v: i64) -> FastInstr {
    a(O::PushInt, v as u64)
}
fn float(v: f64) -> FastInstr {
    a(O::PushFloat, v.to_bits())
}
fn s(v: &str) -> FastInstr {
    a(O::PushStr, sid(v))
}

fn prog(instructions: Vec<FastInstr>) -> LoweredProgram {
    let mut symbols = SymbolTables::new();
    for s in STRINGS {
        symbols.intern_string(s);
    }
    LoweredProgram {
        instructions,
        symbols,
        entry_point: 0,
    }
}

/// `parts`, then `Halt`.
fn halted(parts: &[&[FastInstr]]) -> LoweredProgram {
    let mut v = parts.concat();
    v.push(i(O::Halt));
    prog(v)
}

type Val = (&'static str, Vec<FastInstr>);

/// Operands of every kind a compiled program can put on the stack.
fn values() -> Vec<Val> {
    let max = (1i64 << 47) - 1;
    vec![
        ("null", vec![i(O::PushNull)]),
        ("true", vec![a(O::PushBool, 1)]),
        ("false", vec![a(O::PushBool, 0)]),
        ("0", vec![int(0)]),
        ("1", vec![int(1)]),
        ("-1", vec![int(-1)]),
        ("3", vec![int(3)]),
        ("imax48", vec![int(max)]),
        ("imin48", vec![int(-max - 1)]),
        ("0.0", vec![float(0.0)]),
        ("-0.0", vec![float(-0.0)]),
        ("2.5", vec![float(2.5)]),
        ("-2.5", vec![float(-2.5)]),
        ("1.0", vec![float(1.0)]),
        ("1e300", vec![float(1e300)]),
        ("NaN", vec![float(f64::NAN)]),
        ("inf", vec![float(f64::INFINITY)]),
        ("\"\"", vec![s("")]),
        ("\"a\"", vec![s("a")]),
        ("\"abc\"", vec![s("abc")]),
        ("\"3\"", vec![s("3")]),
        ("\" x \"", vec![s(" x ")]),
        ("\"héllo\"", vec![s("héllo")]),
        ("\"2.5\"", vec![s("2.5")]),
        ("[]", vec![a(O::MakeList, 0)]),
        ("[1,3]", vec![int(1), int(3), a(O::MakeList, 2)]),
        ("[\"a\",\"abc\"]", vec![s("a"), s("abc"), a(O::MakeList, 2)]),
        ("{}", vec![a(O::MakeMap, 0)]),
        ("{k:1}", vec![s("k"), int(1), a(O::MakeMap, 1)]),
        ("tuple()", vec![a(O::NewTuple, 0)]),
        ("list()", vec![a(O::NewList, 0)]),
        ("vector()", vec![a(O::NewVector, 0)]),
        ("set()", vec![a(O::NewSet, 0)]),
        ("obj", vec![i(O::NewObj)]),
    ]
}

/// A short list for three-operand ops.
fn few() -> Vec<Val> {
    let keep = [
        "null", "1", "-1", "2.5", "\"a\"", "\"abc\"", "\"3\"", "[1,3]", "{k:1}", "obj",
    ];
    values()
        .into_iter()
        .filter(|(n, _)| keep.contains(n))
        .collect()
}

struct Case {
    op: FastOp,
    name: String,
    program: LoweredProgram,
}

/// Every `FastOp`, in enum order. `exhaustive` below makes a new variant a
/// compile error here.
const ALL: &[FastOp] = &[
    O::PushInt,
    O::PushFloat,
    O::PushBool,
    O::PushNull,
    O::PushStr,
    O::Pop,
    O::Dup,
    O::LoadLocal,
    O::StoreLocal,
    O::Jump,
    O::JumpIf,
    O::JumpIfNot,
    O::Call,
    O::Return,
    O::CapCall,
    O::Add,
    O::Sub,
    O::Mul,
    O::Div,
    O::Mod,
    O::Neg,
    O::Eq,
    O::Ne,
    O::Lt,
    O::Le,
    O::Gt,
    O::Ge,
    O::And,
    O::Or,
    O::Not,
    O::MakeList,
    O::MakeMap,
    O::Index,
    O::Yield,
    O::Halt,
    O::Nop,
    O::Gc,
    O::Spawn,
    O::Restart,
    O::Watchdog,
    O::ExportVar,
    O::ImportVar,
    O::EnterTry,
    O::ExitTry,
    O::Throw,
    O::CallHost,
    O::CallInterface,
    O::ExecLang,
    O::CrossLangCall,
    O::Await,
    O::AiQuery,
    O::AiToolchain,
    O::AiAgentDelegation,
    O::AiLearningLoop,
    O::AiContextAware,
    O::AiSemanticMatch,
    O::AiSynthesize,
    O::AiGoalDeclaration,
    O::AiProgressUpdate,
    O::AiKnowledgeSharing,
    O::NewObj,
    O::NewStruct,
    O::GetField,
    O::SetField,
    O::NewArray,
    O::ArrSet,
    O::ArrayPush,
    O::ArrayPop,
    O::ArrayPopValue,
    O::CallArrayMember,
    O::NewTuple,
    O::TuplePush,
    O::NewList,
    O::ListPush,
    O::NewVector,
    O::VectorPush,
    O::NewSet,
    O::SetPush,
    O::MapKeys,
    O::Len,
    O::MakeRange,
    O::BitAnd,
    O::BitOr,
    O::BitXor,
    O::BitNot,
    O::Shl,
    O::Shr,
    O::Swap,
    O::Rot,
    O::Pick,
    O::Roll,
    O::Break,
    O::Continue,
    O::TypeOf,
    O::Cast,
    O::StrContains,
    O::StrSplit,
    O::StrReplace,
    O::StrJoin,
    O::StrSim,
    O::StrStartsWith,
    O::StrEndsWith,
    O::StrToUpper,
    O::StrToLower,
    O::StrTrim,
    O::MathPow,
    O::MathSqrt,
    O::MathAbs,
    O::MathRound,
    O::MathFloor,
    O::MathCeil,
    O::LoadLocalChecked,
];

fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    let mut add =
        |op: FastOp, name: String, program: LoweredProgram| out.push(Case { op, name, program });
    let vals = values();
    let few = few();

    for op in [
        O::Neg,
        O::Not,
        O::Len,
        O::TypeOf,
        O::MapKeys,
        O::StrToUpper,
        O::StrToLower,
        O::StrTrim,
        O::MathSqrt,
        O::MathAbs,
        O::MathRound,
        O::MathFloor,
        O::MathCeil,
        O::BitNot,
        O::Await,
        O::ArrayPop,
        O::ArrayPopValue,
    ] {
        for (n, v) in &vals {
            add(op, n.to_string(), halted(&[v, &[i(op)]]));
        }
    }
    for op in [
        O::Add,
        O::Sub,
        O::Mul,
        O::Div,
        O::Mod,
        O::Eq,
        O::Ne,
        O::Lt,
        O::Le,
        O::Gt,
        O::Ge,
        O::And,
        O::Or,
        O::Index,
        O::MakeRange,
        O::ArrayPush,
        O::TuplePush,
        O::ListPush,
        O::VectorPush,
        O::SetPush,
        O::StrContains,
        O::StrSplit,
        O::StrJoin,
        O::StrSim,
        O::StrStartsWith,
        O::StrEndsWith,
        O::MathPow,
        O::BitAnd,
        O::BitOr,
        O::BitXor,
        O::Shl,
        O::Shr,
    ] {
        for (n, v) in &vals {
            for (m, w) in &vals {
                // A range up to imax48 would not fit in memory.
                if op == O::MakeRange && [*n, *m].iter().any(|x| x.starts_with("im")) {
                    continue;
                }
                let kept = matches!(op, O::TuplePush | O::ListPush | O::VectorPush | O::SetPush);
                let program = if kept {
                    halted(&[v, &[i(O::Dup)], w, &[i(op)]])
                } else {
                    halted(&[v, w, &[i(op)]])
                };
                add(op, format!("{n} {m}"), program);
            }
        }
    }
    for op in [O::ArrSet, O::StrReplace] {
        for (n, v) in &few {
            for (m, w) in &few {
                for (l, x) in &few {
                    add(op, format!("{n} {m} {l}"), halted(&[v, w, x, &[i(op)]]));
                }
            }
        }
    }
    for (n, v) in &vals {
        for t in ["int", "float", "string", "bool", "P"] {
            add(
                O::Cast,
                format!("{n} as {t}"),
                halted(&[v, &[a(O::Cast, sid(t))]]),
            );
        }
        add(
            O::GetField,
            format!("{n}.k"),
            halted(&[v, &[a(O::GetField, sid("k"))]]),
        );
        add(
            O::SetField,
            format!("{n}.k = 1"),
            halted(&[v, &[int(1), a(O::SetField, sid("k"))]]),
        );
        add(
            O::CallArrayMember,
            format!("{n}.abc()"),
            halted(&[v, &[a(O::CallArrayMember, sid("abc"))]]),
        );
        add(O::PushInt, format!("push {n}"), halted(&[v]));
        for op in [O::JumpIf, O::JumpIfNot] {
            let mut p = v.clone();
            let at = p.len() as u64;
            p.extend([a(op, at + 3), int(10), i(O::Halt), int(20), i(O::Halt)]);
            add(op, n.to_string(), prog(p));
        }
    }

    // Stack shuffles, on three distinct values.
    let three = [int(1), int(2), int(3)];
    let shown = |op: FastInstr| halted(&[&three, &[op, a(O::MakeList, 3)]]);
    add(O::Swap, "1 2 3".into(), shown(i(O::Swap)));
    add(O::Rot, "1 2 3".into(), shown(i(O::Rot)));
    add(O::Dup, "1 2 3".into(), shown(i(O::Dup)));
    add(O::Pop, "1 2 3".into(), halted(&[&three, &[i(O::Pop)]]));
    for n in 0..3 {
        add(O::Pick, format!("pick {n}"), shown(a(O::Pick, n)));
        add(O::Roll, format!("roll {n}"), shown(a(O::Roll, n)));
    }

    // Constants and constructors.
    add(O::PushInt, "i64::MAX".into(), halted(&[&[int(i64::MAX)]]));
    add(
        O::PushFloat,
        "tag-space NaN".into(),
        halted(&[&[a(O::PushFloat, 0x7FFD_0000_0000_0005)]]),
    );
    add(O::PushBool, "arg 2".into(), halted(&[&[a(O::PushBool, 2)]]));
    add(O::PushNull, "null".into(), halted(&[&[i(O::PushNull)]]));
    add(O::PushStr, "abc".into(), halted(&[&[s("abc")]]));
    add(
        O::MakeList,
        "3".into(),
        halted(&[&three, &[a(O::MakeList, 3)]]),
    );
    add(
        O::MakeMap,
        "1".into(),
        halted(&[&[s("k"), int(1), a(O::MakeMap, 1)]]),
    );
    add(
        O::MakeMap,
        "int key".into(),
        halted(&[&[int(5), int(1), a(O::MakeMap, 1)]]),
    );
    add(O::NewObj, "new".into(), halted(&[&[i(O::NewObj)]]));
    add(
        O::NewStruct,
        "P".into(),
        halted(&[&[a(O::NewStruct, sid("P"))]]),
    );
    for op in [
        O::NewArray,
        O::NewTuple,
        O::NewList,
        O::NewVector,
        O::NewSet,
    ] {
        add(op, "empty".into(), halted(&[&[a(op, 0)]]));
    }

    // Locals.
    add(
        O::StoreLocal,
        "slot 3".into(),
        halted(&[&[int(7), a(O::StoreLocal, 3), a(O::LoadLocal, 3)]]),
    );
    add(
        O::LoadLocal,
        "never stored".into(),
        halted(&[&[a(O::LoadLocal, 0)]]),
    );
    add(
        O::LoadLocal,
        "gap below a stored slot".into(),
        halted(&[&[int(7), a(O::StoreLocal, 3), a(O::LoadLocal, 1)]]),
    );
    add(
        O::LoadLocalChecked,
        "unassigned".into(),
        halted(&[&[a(O::LoadLocalChecked, 0)]]),
    );
    add(
        O::LoadLocalChecked,
        "assigned".into(),
        halted(&[&[int(7), a(O::StoreLocal, 0), a(O::LoadLocalChecked, 0)]]),
    );
    add(
        O::StoreLocal,
        "slot 100".into(),
        halted(&[&[int(7), a(O::StoreLocal, 100), a(O::LoadLocal, 100)]]),
    );

    // Control flow.
    add(O::Nop, "nop".into(), halted(&[&[int(1), i(O::Nop)]]));
    add(O::Halt, "empty stack".into(), prog(vec![i(O::Halt)]));
    add(O::Halt, "falls off the end".into(), prog(vec![int(5)]));
    add(
        O::Return,
        "top level".into(),
        prog(vec![int(5), i(O::Return)]),
    );
    add(
        O::Return,
        "top level, empty stack".into(),
        prog(vec![i(O::Return)]),
    );
    for op in [O::Jump, O::Break, O::Continue] {
        add(
            op,
            "forward".into(),
            prog(vec![a(op, 3), int(1), i(O::Halt), int(2), i(O::Halt)]),
        );
        add(
            op,
            "past the end".into(),
            prog(vec![int(9), a(op, 100), i(O::Halt)]),
        );
    }
    add(
        O::Break,
        "arg 0".into(),
        prog(vec![i(O::Break), int(1), i(O::Halt)]),
    );

    let with_f = |main: Vec<FastInstr>, body: Vec<FastInstr>| {
        let start = main.len();
        let end = start + body.len();
        let mut p = prog([main, body].concat());
        p.symbols.functions.insert("f".into(), (start, end, 0));
        p
    };
    let call = a(O::Call, sid("f"));
    add(
        O::Call,
        "returns 9".into(),
        with_f(vec![call, i(O::Halt)], vec![int(9), i(O::Return)]),
    );
    add(
        O::Call,
        "two args".into(),
        with_f(
            vec![
                int(3),
                int(10),
                FastInstr::new(O::Call, sid("f"), 2),
                i(O::Halt),
            ],
            vec![
                a(O::StoreLocal, 0),
                a(O::StoreLocal, 1),
                a(O::LoadLocal, 0),
                a(O::LoadLocal, 1),
                i(O::Sub),
                i(O::Return),
            ],
        ),
    );
    add(
        O::Call,
        "unknown function".into(),
        halted(&[&[a(O::Call, sid("a"))]]),
    );
    add(
        O::Call,
        "endless recursion".into(),
        with_f(vec![call, i(O::Halt)], vec![call, i(O::Return)]),
    );
    add(
        O::Call,
        "recursion 20 deep".into(),
        with_f(
            vec![int(20), FastInstr::new(O::Call, sid("f"), 1), i(O::Halt)],
            // f(n): if n == 0 { 0 } else { f(n - 1) }
            vec![
                a(O::StoreLocal, 0),
                a(O::LoadLocal, 0),
                a(O::JumpIfNot, 9),
                a(O::LoadLocal, 0),
                int(1),
                i(O::Sub),
                FastInstr::new(O::Call, sid("f"), 1),
                i(O::Return),
                i(O::Nop),
                int(0),
                i(O::Return),
            ],
        ),
    );

    // Exceptions.
    add(
        O::Throw,
        "uncaught".into(),
        halted(&[&[int(1), i(O::Throw)]]),
    );
    add(
        O::Throw,
        "caught".into(),
        prog(vec![
            a(O::EnterTry, 4),
            int(8),
            i(O::Throw),
            i(O::Halt),
            i(O::Halt),
        ]),
    );
    add(
        O::Throw,
        "caught, operands below the try and inside it".into(),
        prog(vec![
            int(1),
            a(O::EnterTry, 7),
            int(2),
            int(8),
            i(O::Throw),
            i(O::Halt),
            i(O::Nop),
            // handler: show the whole stack
            a(O::MakeList, 2),
            i(O::Halt),
        ]),
    );
    add(
        O::Throw,
        "caught from a callee".into(),
        with_f(
            vec![a(O::EnterTry, 3), call, i(O::Halt), i(O::Halt)],
            vec![int(8), i(O::Throw), i(O::Return)],
        ),
    );
    add(
        O::Throw,
        "after the callee's try returned".into(),
        with_f(
            vec![call, i(O::Pop), int(8), i(O::Throw), i(O::Halt)],
            // f returns from inside its own try.
            vec![a(O::EnterTry, 8), int(1), i(O::Return), i(O::Halt)],
        ),
    );
    let nest = |depth: usize| {
        let mut p: Vec<FastInstr> = Vec::new();
        let handler = depth as u64 + 3;
        p.extend(std::iter::repeat_n(a(O::EnterTry, handler), depth));
        p.extend([int(8), i(O::Throw), i(O::Halt), i(O::Halt)]);
        prog(p)
    };
    add(O::EnterTry, "17 nested".into(), nest(17));
    add(
        O::ExitTry,
        "leaves no handler".into(),
        prog(vec![
            a(O::EnterTry, 4),
            i(O::ExitTry),
            int(8),
            i(O::Throw),
            i(O::Halt),
        ]),
    );
    add(
        O::ExitTry,
        "outer handler after a caught throw".into(),
        prog(vec![
            a(O::EnterTry, 9), // outer
            a(O::EnterTry, 6), // inner
            int(1),
            i(O::Throw),
            i(O::Halt),
            i(O::Halt),
            i(O::Pop), // inner handler: no ExitTry, throw again
            int(2),
            i(O::Throw),
            i(O::Halt), // outer handler
        ]),
    );
    for (name, fault) in [
        ("1/0", vec![int(1), int(0), i(O::Div)]),
        ("int + null", vec![int(1), i(O::PushNull), i(O::Add)]),
    ] {
        let mut p = vec![a(O::EnterTry, fault.len() as u64 + 3)];
        p.extend(fault);
        p.extend([i(O::Halt), i(O::Nop), int(42), i(O::Halt)]);
        add(O::EnterTry, format!("catches {name}"), prog(p));
    }

    // Capabilities: results, failures, and what runs after a fault.
    let cap = |idx: u64, argc: u32| FastInstr::new(O::CapCall, idx, argc);
    for (n, v) in &vals {
        add(O::CapCall, format!("echo {n}"), halted(&[v, &[cap(0, 1)]]));
    }
    add(
        O::CapCall,
        "fails, then calls".into(),
        halted(&[&[cap(1, 0), i(O::Pop), int(1), cap(0, 1)]]),
    );
    add(O::CapCall, "returns 1<<50".into(), halted(&[&[cap(2, 0)]]));
    add(
        O::CapCall,
        "returns an inline string".into(),
        halted(&[&[cap(3, 0)]]),
    );
    add(O::CapCall, "no such cap".into(), halted(&[&[cap(99, 0)]]));
    for (op, name, fault) in [
        (O::Div, "1/0", vec![int(1), int(0), i(O::Div)]),
        (
            O::Add,
            "int + null",
            vec![int(1), i(O::PushNull), i(O::Add)],
        ),
        (O::Lt, "null < 1", vec![i(O::PushNull), int(1), i(O::Lt)]),
        (
            O::ArrayPush,
            "push on int",
            vec![int(1), int(2), i(O::ArrayPush)],
        ),
    ] {
        let mut p = fault;
        p.extend([i(O::Pop), int(7), cap(0, 1)]);
        add(op, format!("{name}, then a capability call"), halted(&[&p]));
    }
    // Ops whose answer is a request to the host.
    add(O::Yield, "yield".into(), halted(&[&[i(O::Yield)]]));
    add(O::Gc, "gc".into(), halted(&[&[i(O::Gc)]]));
    add(
        O::Spawn,
        "spawn f".into(),
        halted(&[&[s("f"), i(O::Spawn)]]),
    );
    add(
        O::Spawn,
        "spawn 1".into(),
        halted(&[&[int(1), i(O::Spawn)]]),
    );
    add(
        O::Restart,
        "restart 1".into(),
        halted(&[&[int(1), i(O::Restart)]]),
    );
    add(
        O::Restart,
        "restart null".into(),
        halted(&[&[i(O::PushNull), i(O::Restart)]]),
    );
    add(
        O::Watchdog,
        "watchdog".into(),
        halted(&[&[int(1), int(2), s("a"), i(O::Watchdog)]]),
    );
    add(
        O::ExportVar,
        "export".into(),
        halted(&[&[int(1), a(O::ExportVar, sid("k"))]]),
    );
    add(
        O::ImportVar,
        "import".into(),
        halted(&[&[a(O::ImportVar, sid("k"))]]),
    );
    let mut host = halted(&[&[a(O::CallHost, 0)]]);
    host.symbols.register_host_call(HostCallSite {
        capsule_idx: 1,
        method_idx: 2,
        ic_id: [0; 32],
        argc: 0,
    });
    add(O::CallHost, "no args".into(), host);
    let mut iface = halted(&[&[a(O::CallInterface, 0)]]);
    iface.symbols.register_interface_call(InterfaceCallSite {
        handle_var_idx: 0,
        method_idx: 1,
        argc: 0,
    });
    add(O::CallInterface, "no args".into(), iface);
    for op in [
        O::AiQuery,
        O::AiToolchain,
        O::AiAgentDelegation,
        O::AiLearningLoop,
        O::AiContextAware,
        O::AiSemanticMatch,
        O::AiSynthesize,
        O::AiGoalDeclaration,
        O::AiProgressUpdate,
        O::AiKnowledgeSharing,
    ] {
        // Refused by the JIT, so FastVM is not asked to run these here.
        add(op, "refused".into(), halted(&[&[a(op, 0)]]));
    }
    let mut exec = halted(&[&[a(O::ExecLang, 0)]]);
    exec.symbols.register_exec_lang(ExecLangSite {
        lang_idx: 1,
        code_idx: 2,
        var_count: 0,
        var_names: vec![],
    });
    add(O::ExecLang, "no variables".into(), exec);
    let mut cross = halted(&[&[a(O::CrossLangCall, 0)]]);
    cross.symbols.register_cross_lang_call(CrossLangCallSite {
        target_lang_idx: 1,
        function_name_idx: 2,
        argc: 0,
    });
    add(O::CrossLangCall, "no args".into(), cross);
    out
}

// ── The sweep ────────────────────────────────────────────────────────────────

#[derive(Default)]
struct Row {
    cases: usize,
    compiled: usize,
    differ: Vec<(String, Seen, Seen)>,
}

fn sweep(wanted: impl Fn(FastOp) -> bool) -> Vec<(FastOp, Row)> {
    let mut rows: Vec<(FastOp, Row)> = ALL.iter().map(|op| (*op, Row::default())).collect();
    for c in cases().into_iter().filter(|c| wanted(c.op)) {
        let row = &mut rows.iter_mut().find(|r| r.0 == c.op).unwrap().1;
        row.cases += 1;
        let (jit, compiled) = run_jit(&c.program, BUDGET);
        if !compiled {
            continue;
        }
        row.compiled += 1;
        let fast = run_fast(&c.program, BUDGET);
        if fast != jit {
            row.differ.push((c.name, fast, jit));
        }
    }
    rows
}

/// Ops with at least one case where a compiled program differs from FastVM.
/// Remove an op here when its family is fixed.
const KNOWN_DIVERGENT: &[FastOp] = &[
    O::PushFloat,
    O::LoadLocal,
    O::Call,
    O::Return,
    O::CapCall,
    O::Add,
    O::Sub,
    O::Mul,
    O::Div,
    O::Mod,
    O::Neg,
    O::Lt,
    O::Index,
    O::Halt,
    O::Spawn,
    O::EnterTry,
    O::Throw,
    O::SetField,
    O::ArrSet,
    O::ArrayPush,
    O::TuplePush,
    O::ListPush,
    O::VectorPush,
    O::SetPush,
    O::Len,
    O::MakeRange,
    O::Break,
    O::Continue,
    O::TypeOf,
    O::Cast,
    O::StrContains,
    O::StrSplit,
    O::StrReplace,
    O::StrJoin,
    O::StrSim,
    O::StrStartsWith,
    O::StrEndsWith,
    O::StrToUpper,
    O::StrToLower,
    O::StrTrim,
    O::MathSqrt,
    O::MathAbs,
    O::MathRound,
    O::MathFloor,
    O::MathCeil,
];

#[test]
fn every_fastop_has_a_case() {
    let cases = cases();
    for op in ALL {
        assert!(cases.iter().any(|c| c.op == *op), "no case for {op:?}");
    }
    let mut seen = std::collections::HashSet::new();
    assert!(
        ALL.iter().all(|op| seen.insert(*op as u8)),
        "duplicate in ALL"
    );
    // `ALL` is in enum order and the last variant is `LoadLocalChecked`.
    assert_eq!(ALL.len(), O::LoadLocalChecked as usize + 1);
}

#[test]
fn ops_outside_the_known_families_agree() {
    for (op, row) in sweep(|op| !KNOWN_DIVERGENT.contains(&op)) {
        assert!(
            row.differ.is_empty(),
            "{op:?}: {} of {} differ, first {:?}",
            row.differ.len(),
            row.compiled,
            row.differ[0]
        );
    }
}

#[test]
#[ignore = "report, not a check"]
fn print_table() {
    let rows = sweep(|_| true);
    let (mut refused, mut agree, mut differ) = (0, 0, 0);
    println!("op | cases | compiled | differ | example (FastVM -> JIT)");
    for (op, row) in &rows {
        if row.compiled == 0 {
            refused += 1;
        } else if row.differ.is_empty() {
            agree += 1;
        } else {
            differ += 1;
        }
        let example = row.differ.first().map_or(String::new(), |(n, f, j)| {
            format!("`{n}`: {} {:?} -> {} {:?}", f.out, f.calls, j.out, j.calls)
        });
        println!(
            "{op:?} | {} | {} | {} | {example}",
            row.cases,
            row.compiled,
            row.differ.len()
        );
    }
    println!(
        "TOTAL ops={} refused={refused} agree={agree} differ={differ}",
        rows.len()
    );
    if std::env::var_os("PARITY_ALL").is_some() {
        for (op, row) in &rows {
            for (n, f, j) in &row.differ {
                println!(
                    "D {op:?} | {n} | {} {:?} | {} {:?}",
                    f.out, f.calls, j.out, j.calls
                );
            }
        }
    }
}

// ── One repro per family ─────────────────────────────────────────────────────

/// Both engines on `program`; the JIT must have compiled it.
#[track_caller]
fn parity(program: LoweredProgram) {
    parity_within(program, BUDGET)
}

#[track_caller]
fn parity_within(program: LoweredProgram, budget: u64) {
    let (jit, compiled) = run_jit(&program, budget);
    assert!(compiled, "the JIT fell back to FastVM");
    assert_eq!(jit, run_fast(&program, budget), "left: JIT, right: FastVM");
}

/// `main`, then a function `f` at the end.
fn with_f(main: Vec<FastInstr>, body: Vec<FastInstr>) -> LoweredProgram {
    let start = main.len();
    let end = start + body.len();
    let mut p = prog([main, body].concat());
    p.symbols.functions.insert("f".into(), (start, end, 0));
    p
}

const NULL: FastInstr = FastInstr {
    op: O::PushNull,
    arg: 0,
    arg2: 0,
};

macro_rules! family {
    ($name:ident, $why:literal, $($program:expr),+ $(,)?) => {
        #[test]
        #[ignore = $why]
        fn $name() {
            $(parity($program);)+
        }
    };
}

family!(
    index_on_a_non_container_reads_null,
    "JIT: null; FastVM: error",
    halted(&[&[NULL, int(0), i(O::Index)]]),
    halted(&[&[int(1), a(O::MakeList, 1), int(5), i(O::Index)]]),
    halted(&[&[a(O::MakeMap, 0), s("k"), i(O::Index)]]),
);
family!(
    len_of_a_non_container_is_null,
    "JIT: null; FastVM: error",
    halted(&[&[int(1), i(O::Len)]]),
);
family!(
    string_ops_on_non_strings_are_null,
    "JIT: null; FastVM: error",
    halted(&[&[int(1), i(O::StrToUpper)]]),
    halted(&[&[NULL, s("a"), i(O::StrContains)]]),
    halted(&[&[NULL, NULL, i(O::StrSplit)]]),
    halted(&[&[NULL, s("a"), i(O::StrJoin)]]),
);
family!(
    math_on_non_numbers_yields_a_value,
    "JIT: null or float NaN; FastVM: error",
    halted(&[&[NULL, i(O::MathSqrt)]]),
    halted(&[&[NULL, i(O::Neg)]]),
    halted(&[&[NULL, int(3), i(O::MakeRange)]]),
);
family!(
    bad_writes_and_casts_are_silent,
    "JIT: carries on; FastVM: error",
    halted(&[&[NULL, int(1), a(O::SetField, sid("k"))]]),
    halted(&[&[NULL, int(0), int(1), i(O::ArrSet)]]),
    halted(&[&[NULL, a(O::Cast, sid("int"))]]),
    halted(&[&[int(1), i(O::Dup), int(2), i(O::TuplePush)]]),
);
family!(
    map_element_assignment_is_dropped,
    "JIT: the map is unchanged",
    halted(&[&[a(O::MakeMap, 0), s("k"), int(1), i(O::ArrSet)]]),
);
family!(
    execution_continues_after_a_fault,
    "JIT: later capability calls still run",
    halted(&[&[
        int(1),
        int(0),
        i(O::Div),
        i(O::Pop),
        int(7),
        FastInstr::new(O::CapCall, 0, 1)
    ]]),
    halted(&[&[
        NULL,
        int(1),
        i(O::Lt),
        i(O::Pop),
        int(7),
        FastInstr::new(O::CapCall, 0, 1)
    ]]),
);
family!(
    ints_past_48_bits_fail,
    "JIT ints are 48 bits wide, FastVM's are 64",
    halted(&[&[int((1 << 47) - 1), int(1), i(O::Add)]]),
    halted(&[&[int(-(1 << 47)), i(O::Neg)]]),
    halted(&[&[FastInstr::new(O::CapCall, 2, 0)]]),
    halted(&[&[float(1e300), a(O::Cast, sid("int"))]]),
);
family!(
    int_float_modulo_fails,
    "JIT: type error for a mixed int and float modulo",
    halted(&[&[int(7), float(2.5), i(O::Mod)]]),
);
family!(
    float_modulo_by_infinity_is_nan,
    "JIT: NaN; FastVM: the dividend",
    halted(&[&[float(1.0), float(f64::INFINITY), i(O::Mod)]]),
);
family!(
    round_breaks_ties_to_even,
    "JIT: round(2.5) is 2.0; FastVM: 3.0",
    halted(&[&[float(2.5), i(O::MathRound)]]),
);
family!(
    a_nan_in_tag_space_changes_type,
    "JIT: a NaN with these bits reads as int 5",
    halted(&[&[a(O::PushFloat, 0x7FFD_0000_0000_0005)]]),
);
family!(
    cast_to_bool_and_type_of_disagree,
    "JIT: 0 casts to true; type_of names a tuple",
    halted(&[&[int(0), a(O::Cast, sid("bool"))]]),
    halted(&[&[a(O::NewTuple, 0), i(O::TypeOf)]]),
);
family!(
    an_empty_stack_at_the_end_is_an_error,
    "JIT: stack underflow; FastVM: null",
    prog(vec![i(O::Halt)]),
    prog(vec![i(O::Return)]),
);
family!(
    running_off_the_end_loses_the_result,
    "JIT: null; FastVM: the top of the stack",
    prog(vec![int(5)]),
);
family!(
    a_string_holding_a_ref_formats_differently,
    "`\"\" + []` is \"@N\" on FastVM and \"ref#N\" on the JIT",
    halted(&[&[s(""), a(O::MakeList, 0), i(O::Add)]]),
);
family!(
    an_inline_string_from_a_capability_is_lost,
    "JIT: null",
    halted(&[&[FastInstr::new(O::CapCall, 3, 0)]]),
);
family!(
    a_caught_throw_keeps_operands_from_inside_the_try,
    "JIT: the handler sees the try body's operands",
    prog(vec![
        int(1),
        a(O::EnterTry, 6),
        int(2),
        int(8),
        i(O::Throw),
        i(O::Halt),
        a(O::MakeList, 2),
        i(O::Halt),
    ]),
);
family!(
    try_does_not_catch_vm_faults,
    "CRUSH-369: the JIT reports it, loudly",
    prog(vec![
        a(O::EnterTry, 5),
        int(1),
        int(0),
        i(O::Div),
        i(O::Halt),
        int(42),
        i(O::Halt),
    ]),
);
family!(
    calling_an_unknown_function_returns_null,
    "JIT: null; FastVM: error",
    halted(&[&[a(O::Call, sid("a"))]]),
);
family!(
    recursion_stops_at_64_frames,
    "JIT: frame error where FastVM finishes",
    with_f(
        vec![int(100), FastInstr::new(O::Call, sid("f"), 1), i(O::Halt)],
        vec![
            a(O::StoreLocal, 0),
            a(O::LoadLocal, 0),
            a(O::JumpIfNot, 11),
            a(O::LoadLocal, 0),
            int(1),
            i(O::Sub),
            FastInstr::new(O::Call, sid("f"), 1),
            i(O::Return),
            int(0),
            i(O::Return),
        ],
    ),
);
family!(
    break_and_continue_panic_the_compiler,
    "Cranelift panic: no block boundary after break or continue",
    prog(vec![a(O::Break, 3), int(1), i(O::Halt), int(2), i(O::Halt)]),
    prog(vec![
        a(O::Continue, 3),
        int(1),
        i(O::Halt),
        int(2),
        i(O::Halt)
    ]),
);
family!(
    spawn_accepts_a_non_string,
    "JIT: yields; FastVM: error",
    halted(&[&[int(1), i(O::Spawn)]]),
);

/// The budget runs out, but compiled code runs on to the end: ten capability
/// calls happen on a budget FastVM spends before the third. (A loop without
/// end therefore never returns.)
#[test]
#[ignore = "JIT: the instruction budget does not stop execution"]
fn the_budget_does_not_stop_a_loop() {
    let program = prog(vec![
        int(10),
        a(O::StoreLocal, 0),
        // loop:
        a(O::LoadLocal, 0),
        a(O::JumpIfNot, 13),
        int(7),
        FastInstr::new(O::CapCall, 0, 1),
        i(O::Pop),
        a(O::LoadLocal, 0),
        int(1),
        i(O::Sub),
        a(O::StoreLocal, 0),
        a(O::Jump, 2),
        i(O::Nop),
        int(0),
        i(O::Halt),
    ]);
    parity_within(program, 20);
}

/// The value left on top after the host answers `Int(99)` to a `CallHost` and
/// the program packs two values into a list.
#[test]
#[ignore = "JIT: host-request arguments stay on the stack across resume"]
fn a_host_call_keeps_its_arguments_on_the_stack() {
    let mut program = halted(&[&[int(7), int(1), a(O::CallHost, 0), a(O::MakeList, 2)]]);
    program.symbols.register_host_call(HostCallSite {
        capsule_idx: 1,
        method_idx: 2,
        ic_id: [0; 32],
        argc: 1,
    });

    let mut vm = FastVM::new(program.clone(), vec![], Arc::new(H));
    assert!(matches!(vm.run(100), FastYield::Request(_)));
    vm.push_value(RuntimeValue::Int(99));
    let FastYield::Finished(Some(v)) = vm.run(100) else {
        panic!("FastVM did not finish");
    };
    let fast = render(&v, vm.arena(), 0);

    let engine = JitEngine::new().unwrap();
    let mut ctx = Box::new(JitContext::new());
    ctx.budget = 100;
    let mut arena = Arena::new();
    let first = engine.run_with_ctx(&program, &mut ctx, &mut arena);
    assert!(matches!(first, Ok(FastYield::Yielded)), "{first:?}");
    let done = engine.resume(
        &program,
        &mut ctx,
        &mut arena,
        Some(RuntimeValue::Int(99)),
        100,
    );
    let Ok(FastYield::Finished(Some(v))) = done else {
        panic!("{done:?}");
    };
    assert_eq!(render(&v, &arena, 0), fast, "left: JIT, right: FastVM");
}
