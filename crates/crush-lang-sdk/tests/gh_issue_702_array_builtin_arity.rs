//! GitHub #702: an array built-in refuses a wrong argument count instead of
//! silently dropping the extra argument (`xs.push(2, 3)` printed `[1, 2]`).

use crush_lang_sdk::{HostCapsBuilder, Runtime};
use crush_vm::PortableVm;

fn compile(source: &str) -> crush_vm::Program {
    crush_lang_sdk::compile::compile_crush_source(source)
        .unwrap_or_else(|e| panic!("compile: {e:#}\n{source}"))
}

fn scheduler(source: &str) -> Result<String, String> {
    Runtime::new()
        .with_host_caps(HostCapsBuilder::new().build())
        .run(&compile(source))
        .map(|r| r.output)
        .map_err(|e| e.to_string())
}

fn portable(source: &str) -> Result<String, String> {
    let mut vm = PortableVm::new(compile(source));
    vm.run().map(|r| r.output).map_err(|e| e.to_string())
}

fn fastvm(source: &str) -> Result<(), String> {
    let casm = crush_frontend::compile_crush_source(source).map_err(|e| e.to_string())?;
    match crush_vm::run_fastvm(&casm).map_err(|e| e.to_string())? {
        crush_vm::fastvm::FastYield::Finished(_) => Ok(()),
        other => Err(format!("{other:?}")),
    }
}

/// (method, receiver, arguments, CVM1 capability error, member-call error)
const CASES: &[(&str, &str, &str, &str, &str)] = &[
    (
        "push",
        "[1]",
        "2, 3",
        "push takes 2 arg(s), got 3",
        "array.push",
    ),
    (
        "push",
        "[1]",
        "",
        "push takes 2 arg(s), got 1",
        "array.push",
    ),
    (
        "append",
        "[1]",
        "2, 3",
        "append takes 2 arg(s), got 3",
        "array.append",
    ),
    (
        "append",
        "[1]",
        "",
        "append takes 2 arg(s), got 1",
        "array.append",
    ),
    ("pop", "[1]", "0", "pop takes 1 arg(s), got 2", "array.pop"),
    (
        "arr_get",
        "[1, 2]",
        "0, 9",
        "arr_get takes 2 arg(s), got 3",
        "array.arr_get",
    ),
    (
        "arr_set",
        "[1, 2]",
        "0, 9, 7",
        "arr_set takes 3 arg(s), got 4",
        "array.arr_set",
    ),
    (
        "arr_slice",
        "[1, 2]",
        "0, 2, 9",
        "arr_slice takes 3 arg(s), got 4",
        "array.arr_slice",
    ),
];

#[test]
fn a_wrong_argument_count_is_refused_on_every_engine_and_route() {
    for (method, value, args, cap_err, member_err) in CASES {
        // A literal-bound receiver takes the capability route; a map field
        // takes the member-call route.
        let plain =
            format!("fn main() {{\n    let xs = {value}\n    print(xs.{method}({args}))\n}}\n");
        let member = format!(
            "fn main() {{\n    let m = {{\"a\": {value}}}\n    print(m.a.{method}({args}))\n}}\n"
        );
        for (route, src, want) in [("cap", &plain, cap_err), ("member", &member, member_err)] {
            for (vm, got) in [("scheduler", scheduler(src)), ("portable", portable(src))] {
                let e = got.expect_err(&format!("{route}/{vm}: {method}({args}) must be refused"));
                assert!(e.contains(want), "{route}/{vm} {method}({args}): {e}");
            }
        }
        // FastVM has no `print` capability here, so return the call instead.
        let bare =
            format!("fn main() {{\n    let xs = {value}\n    return xs.{method}({args})\n}}\n");
        let e = fastvm(&bare).expect_err(&format!("fastvm: {method}({args}) must be refused"));
        assert!(e.contains(cap_err), "fastvm {method}({args}): {e}");
    }
}

#[test]
fn the_right_argument_counts_still_run() {
    let src = "fn main() {\n    let xs = [1]\n    xs.push(2)\n    xs.append(3)\n    xs.arr_set(0, 4)\n    print(xs.arr_get(0))\n    print(xs.arr_slice(0, 2))\n    print(xs.pop())\n}\n";
    let want = "4\n[4, 2]\n3\n";
    assert_eq!(scheduler(src).unwrap(), want);
    assert_eq!(portable(src).unwrap(), want);
    fastvm("fn main() {\n    let xs = [1]\n    xs.push(2)\n    return xs.pop()\n}\n").unwrap();
}
