//! GitHub issue #435: a struct method named `pop` / `push` (or any other
//! receiver capability name) used to turn every `xs.pop()` / `xs.push(v)` in
//! the program into a struct-only `call_member`, so calls on plain arrays
//! failed at runtime.
//!
//! Differential: each program runs on the scheduler VM, PortableVm, FastVM and
//! the JIT (AOT is covered by CI only), and returns one Int that encodes what
//! it observed.

use crush_vm::fastvm::FastYield;
use crush_vm::{PortableVm, Quotas, RuntimeValue};

/// Every name in `receiver_builtins::ARRAY_MEMBER_NAMES`, declared as a struct
/// method that would give a visibly wrong answer if an array call reached it.
const SHADOWS: &str = r#"
struct Shadow { x }
impl Shadow {
    fn push(self, v) { return 0 }
    fn append(self, v) { return 0 }
    fn pop(self) { return 0 }
    fn arr_get(self, i) { return 0 }
    fn arr_set(self, i, v) { return 0 }
    fn arr_slice(self, a, b) { return 0 }
}
"#;

/// Array receivers that are a local literal, a parameter and a call result.
const ARRAY_CALLS: &str = r#"
fn make() { return [1, 2] }
fn use_param(ys) {
    ys.push(3)
    ys.append(4)
    ys.arr_set(0, 5)
    let tail = ys.arr_slice(1, 3)
    return ys.pop() * 1000 + ys.arr_get(0) * 100 + tail.arr_get(1) * 10 + len(ys)
}
fn main() {
    let xs = [7]
    xs.push(8)
    let top = xs.pop()
    let made = make()
    return top * 100000 + len(xs) * 10000 + use_param(made)
}
"#;
/// top=8, len=1, popped=4, ys[0]=5, tail[1]=3, len(ys)=3.
const ARRAY_WANT: i64 = 800_000 + 10_000 + 4_000 + 500 + 30 + 3;

fn run_all(source: &str) -> Vec<(&'static str, Result<i64, String>)> {
    let casm = crush_frontend::compile_crush_source(source)
        .unwrap_or_else(|e| panic!("compile failed: {e:#}\n{source}"));
    let prog = crush_lang_sdk::compile::casm_to_vm(&casm)
        .unwrap_or_else(|e| panic!("casm_to_vm failed: {e:#}\n{source}"));

    let cvm1 = |r: Result<crush_vm::VmResult, crush_vm::VmError>| match r {
        Ok(res) => match res.return_value.as_ref().or(res.stack.last()) {
            Some(crush_vm::vm::Value::Int(n)) => Ok(*n),
            other => Err(format!("unexpected result: {other:?}")),
        },
        Err(e) => Err(e.to_string()),
    };
    let fast = |y: FastYield| match y {
        FastYield::Finished(Some(RuntimeValue::Int(n))) => Ok(n),
        other => Err(format!("unexpected yield: {other:?}")),
    };

    let jit = crush_vm::fastvm::lower_program(&casm)
        .map_err(|e| e.to_string())
        .and_then(|lowered| {
            let engine = crush_jit::JitEngine::new().map_err(|e| e.to_string())?;
            let y = engine.run(&lowered).map_err(|e| format!("{e:#}"))?;
            // `run` falls back to FastVM when it can't compile; that would
            // not be measuring the JIT.
            if engine.compilation_count() == 0 {
                return Err("JIT fell back to FastVM".to_string());
            }
            fast(y)
        });

    vec![
        ("scheduler", cvm1(crush_vm::run(&prog, &Quotas::default()))),
        ("portable", cvm1(PortableVm::new(prog.clone()).run())),
        (
            "fastvm",
            crush_vm::run_fastvm(&casm)
                .map_err(|e| e.to_string())
                .and_then(fast),
        ),
        ("jit", jit),
    ]
}

#[track_caller]
fn assert_every_engine(source: &str, want: i64) {
    let failed: Vec<_> = run_all(source)
        .into_iter()
        .filter(|(_, got)| got.as_ref() != Ok(&want))
        .collect();
    assert!(failed.is_empty(), "want {want}, got {failed:#?}\n{source}");
}

#[test]
fn array_calls_without_a_struct() {
    assert_every_engine(ARRAY_CALLS, ARRAY_WANT);
}

#[test]
fn array_calls_are_unchanged_by_same_named_struct_methods() {
    assert_every_engine(&format!("{SHADOWS}{ARRAY_CALLS}"), ARRAY_WANT);
}

/// The issue's second trigger (awesome-crush#6): an array held in a struct
/// field, pushed from inside a method, plus the struct's own `push` / `pop`
/// still dispatching to the struct. Member calls on Records run on the two
/// CVM1 VMs only; FastVM and the JIT must refuse, not answer differently.
#[test]
fn struct_methods_and_array_field_calls_coexist() {
    let source = r#"
struct S { a }
impl S {
    fn push(self, v) {
        self.a.push(v)
        return len(self.a)
    }
    fn pop(self) { return self.a.pop() * 10 }
}
fn main() {
    let xs = []
    xs.push(5)
    let s = S { a: [] }
    let n = s.push(6)
    return n * 1000 + s.pop() * 10 + xs.pop()
}
"#;
    let want = 1000 + 600 + 5;
    for (engine, got) in run_all(source) {
        match engine {
            "scheduler" | "portable" => assert_eq!(got, Ok(want), "{engine}"),
            _ => assert!(
                got.as_ref().is_err_and(|e| e.contains("member call")),
                "{engine} should refuse the member call, got {got:?}"
            ),
        }
    }
}
