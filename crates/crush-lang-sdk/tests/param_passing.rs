//! CRUSH-683: "passed by reference" means pass by sharing. Arrays and maps are
//! shared (the reference is copied, not the container), while parameters are
//! locals: reassigning the parameter leaves the caller's value alone, but
//! mutating through it (an array's `push`, a map key assignment) is visible
//! to the caller. Both run on the scheduler and PortableVm.

use crush_vm::{InputSource, PortableVm, Quotas};

const PROGRAM: &str = r#"
fn reassign_array(a) {
    a = [2]
}
fn push_array(a) {
    a.push(9)
}
fn reassign_int(n) {
    n = 99
}
fn reassign_map(m) {
    m = {"z": 9}
}
fn mutate_map(m) {
    m["b"] = 2
}
fn main() {
    let xs = [1]
    reassign_array(xs)
    print(xs)
    push_array(xs)
    print(xs)
    let n = 5
    reassign_int(n)
    print(n)
    let m = {"a": 1}
    mutate_map(m)
    print(m["a"])
    print(m["b"])
    reassign_map(m)
    print(m["a"])
}
"#;

const EXPECTED: &str = "[1]\n[1, 9]\n5\n1\n2\n1\n";

fn compile(program: &str) -> crush_vm::Program {
    crush_lang_sdk::compile::compile_crush_source(program)
        .unwrap_or_else(|e| panic!("compile: {e}"))
}

/// Scheduler: the reference engine (`crush_vm::run`).
#[test]
fn scheduler_shares_arrays_and_maps_but_parameters_are_locals() {
    let program = compile(PROGRAM);
    let result = crush_vm::run(&program, &Quotas::default())
        .unwrap_or_else(|e| panic!("scheduler: {e}"));
    assert_eq!(result.output, EXPECTED);
}

/// PortableVm: stepped the way crush-web's `Session` steps it.
#[test]
fn portable_vm_shares_arrays_and_maps_but_parameters_are_locals() {
    let program = compile(PROGRAM);
    let mut vm = PortableVm::new(program);
    vm.set_input(InputSource::supplied(""));
    loop {
        if vm.is_halted() {
            break;
        }
        match vm.step() {
            Ok(None) => {}
            Ok(Some(y)) => panic!("unexpected pause {y:?}"),
            Err(e) => panic!("PortableVm: {e}"),
        }
    }
    assert_eq!(vm.take_output(), EXPECTED);
}
