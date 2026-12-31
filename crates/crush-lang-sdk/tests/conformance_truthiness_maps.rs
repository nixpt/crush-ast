//! Truthiness of empty and zero values, maps and empty structs, on the
//! interpreter, PortableVm and FastVM. `differential_run` compares only accept
//! or reject for FastVM, so the values are asserted here.
//!
//! The JIT shares FastVM's lowering and is not run here; neither is AOT.

use crush_lang_sdk::differential::{FastOutcome, Norm, StackOutcome, differential_run};
use crush_vm::vm::Value;
use crush_vm::{PortableVm, Quotas};

/// One bit per place a value is used as a condition: `if`, `while`, `!`, and
/// both `&&` and `||`. Values pass through `any` so the type checker accepts
/// them.
const CALC: &str = "fn calc(a: any) {
    let m = 0;
    if a { m = m + 1; }
    while a { m = m + 2; break; }
    if !a { m = m + 4; }
    if a && true { m = m + 8; }
    if a || false { m = m + 16; }
    return m;
}";

const TRUTHY: i64 = 1 + 2 + 8 + 16;
const FALSY: i64 = 4;

/// Every engine that does not give `want` for `value`, one line each.
fn check(defs: &str, value: &str, want: i64) -> Vec<String> {
    let run = |main: String| {
        let source = format!("{defs}\n{CALC}\nfn main() {{ {main} }}");
        differential_run(&source).unwrap_or_else(|e| panic!("{source}\n{e}"))
    };
    let printed = run(format!("print(calc({value}));"));
    let returned = run(format!("return calc({value});"));

    let mut wrong = Vec::new();
    for (engine, got) in [
        ("interpreter", &printed.interpreter),
        ("portable", &printed.portable),
    ] {
        if !matches!(got, StackOutcome::Ok { output, .. } if *output == format!("{want}\n")) {
            wrong.push(format!("{value}: {engine} got {got:?}, expected {want}"));
        }
    }
    if returned.fastvm != FastOutcome::Finished(Some(Norm::Int(want))) {
        wrong.push(format!(
            "{value}: fastvm got {:?}, expected {want}",
            returned.fastvm
        ));
    }
    wrong
}

fn check_all(values: &[&str], want: i64) {
    let wrong: Vec<String> = values.iter().flat_map(|v| check("", v, want)).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn empty_and_zero_values_are_falsy() {
    check_all(&["[]", "\"\"", "0", "0.0", "null"], FALSY);
}

#[test]
fn a_non_empty_map_is_truthy() {
    check_all(&["{\"k\": 0}"], TRUTHY);
}

#[test]
fn an_empty_map_is_falsy() {
    check_all(&["{}"], FALSY);
}

#[test]
fn an_empty_struct_is_truthy_whatever_its_name() {
    let mut wrong = Vec::new();
    for name in ["E", "Object"] {
        let defs = format!("struct {name} {{}}");
        for value in [format!("{name} {{}}"), format!("new {name}()")] {
            wrong.extend(check(&defs, &value, TRUTHY));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A struct of an open Kind has no sealed layout, and is still not a map.
#[test]
fn an_empty_open_struct_is_truthy() {
    let wrong = check("@kind(storage: open_dict)\nstruct D {}", "D {}", TRUTHY);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Crush source has no way to remove a map key; `DEL_MEMBER` does, on the
/// VMs. FastVM and the JIT refuse that opcode.
#[test]
fn a_map_emptied_by_removing_its_key_is_falsy_on_the_vms() {
    let program = crush_vm::assemble(
        ".func main\n NEW_OBJ\n DUP\n PUSH 1\n SET_FIELD \"k\"\n POP\n \
         DUP\n DEL_MEMBER \"k\"\n NOT\n HALT\n",
        None,
        None,
    )
    .expect("assembles");
    let interpreter = crush_vm::run(&program, &Quotas::default()).expect("interpreter");
    let portable = PortableVm::new(program.clone()).run().expect("portable");
    for result in [interpreter, portable] {
        assert_eq!(result.stack.last(), Some(&Value::Bool(true)));
    }
}
