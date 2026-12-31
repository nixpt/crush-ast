//! Issue #176: structured concurrency (`scope { ... }`).
//!
//! Every task spawned inside a `scope { ... }` block is joined before the
//! scope exits (normal exit, `throw`, `return`, `break`, or `continue`), and
//! the expression evaluates to the array of its children's results in spawn
//! order.
//!
//! Verified on both green-task engines (scheduler VM + `PortableVm`), and
//! confirmed to be refused loudly (never a silent no-op) on `FastVM`.

use crush_vm::{PortableVm, Quotas};

fn run_both_output(source: &str) -> String {
    let casm = crush_frontend::compile_crush_source(source)
        .unwrap_or_else(|e| panic!("compile failed: {e}\nsource:\n{source}"));
    let prog = crush_lang_sdk::compile::casm_to_vm(&casm).expect("casm_to_vm");

    let sched = crush_vm::run(&prog, &Quotas::default())
        .unwrap_or_else(|e| panic!("scheduler failed: {e}\nsource:\n{source}"))
        .output;
    let portable = PortableVm::new(prog)
        .run()
        .unwrap_or_else(|e| panic!("portable VM failed: {e}\nsource:\n{source}"))
        .output;
    assert_eq!(
        portable, sched,
        "PortableVm and scheduler disagreed on:\n{source}"
    );
    sched
}

#[test]
fn scope_joins_children_in_spawn_order_and_blocks_until_done() {
    let src = r#"
fn worker(n) {
    yield
    print(n)
    return n * 2
}

fn main() {
    let results = scope {
        let h1 = spawn worker(10)
        let h2 = spawn worker(20)
        let h3 = spawn worker(30)
    }
    print("after")
    print(len(results))
    print(results[0])
    print(results[1])
    print(results[2])
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "10\n20\n30\nafter\n3\n20\n40\n60\n");
}

#[test]
fn scope_tracks_dynamic_spawns_inside_loop() {
    let src = r#"
fn double(x) {
    yield
    return x * 2
}

fn main() {
    let results = scope {
        for i in 0..4 {
            spawn double(i)
        }
    }
    print(len(results))
    for v in results {
        print(v)
    }
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "4\n0\n2\n4\n6\n");
}

#[test]
fn scope_empty_evaluates_to_empty_array() {
    let src = r#"
fn main() {
    let r = scope {}
    print(len(r))
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "0\n");
}

#[test]
fn scope_already_awaited_child_is_idempotent() {
    let src = r#"
fn work(x) {
    yield
    return x + 1
}

fn main() {
    let r = scope {
        let h1 = spawn work(5)
        let h2 = spawn work(9)
        let first = await h1
        print(first)
    }
    print(r[0])
    print(r[1])
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "6\n6\n10\n");
}

#[test]
fn scope_nested_isolates_inner_and_outer_children() {
    let src = r#"
fn tag(x) {
    yield
    return x
}

fn main() {
    let outer = scope {
        spawn tag(1)
        let inner = scope {
            spawn tag(10)
            spawn tag(20)
        }
        print(len(inner))
        print(inner[0])
        print(inner[1])
        spawn tag(2)
    }
    print(len(outer))
    print(outer[0])
    print(outer[1])
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "2\n10\n20\n2\n1\n2\n");
}

#[test]
fn scope_joins_children_before_propagating_throw() {
    let src = r#"
fn child() {
    yield
    yield
    print("child-done")
    return 1
}

fn main() {
    try {
        scope {
            spawn child()
            throw "boom"
        }
    } catch e {
        print("caught")
    }
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "child-done\ncaught\n");
}

#[test]
fn scope_joins_children_on_early_return() {
    let src = r#"
fn child() {
    yield
    yield
    print("child-done")
    return 1
}

fn run_scoped() {
    scope {
        spawn child()
        return 42
    }
}

fn main() {
    let v = run_scoped()
    print("after")
    print(v)
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "child-done\nafter\n42\n");
}

#[test]
fn scope_joins_children_on_break_from_enclosing_loop() {
    let src = r#"
fn child(n) {
    yield
    yield
    print(n)
    return n
}

fn main() {
    for i in 0..3 {
        scope {
            spawn child(i)
            if i == 1 {
                break
            }
        }
    }
    print("loop-done")
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "0\n1\nloop-done\n");
}

#[test]
fn scope_remains_valid_as_identifier() {
    let src = r#"
fn f(scope) {
    return scope + 1
}

fn main() {
    let scope = 41
    print(f(scope))
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "42\n");
}

#[test]
fn scope_with_spawn_is_refused_on_fastvm() {
    let src = r#"
fn worker(x) {
    return x + 1
}

fn main() {
    let r = scope {
        spawn worker(1)
    }
    print(len(r))
}
"#;
    let casm = crush_frontend::compile_crush_source(src).expect("compile");
    let err = crush_vm::run_fastvm(&casm).expect_err("FastVM must refuse scope with spawn");
    let msg = err.to_string();
    assert!(
        msg.contains("spawn") || msg.contains("green") || msg.contains("FastVM"),
        "expected clear refusal naming spawn/green tasks, got: {msg}"
    );
}

#[test]
fn scope_with_async_sleep_overlaps_on_scheduler() {
    let src = r#"
fn sleeper(n) {
    async.sleep(60)
    return n
}

fn main() {
    let r = scope {
        spawn sleeper(1)
        spawn sleeper(2)
    }
    print(r[0])
    print(r[1])
}
"#;
    let casm = crush_frontend::compile_crush_source(src).expect("compile");
    let prog = crush_lang_sdk::compile::casm_to_vm(&casm).expect("casm_to_vm");
    let caps = crush_lang_sdk::host_caps::HostCapsBuilder::new()
        .time(true)
        .build();
    let start = std::time::Instant::now();
    let res = crush_vm::run_with_caps(&prog, &Quotas::default(), Some(&caps)).expect("run");
    let elapsed = start.elapsed();
    assert_eq!(res.output, "1\n2\n");
    assert!(
        elapsed < std::time::Duration::from_millis(115),
        "two 60ms async.sleep tasks in a scope should overlap (<115ms), took {elapsed:?}"
    );
}

/// The dynamic (runtime) scope stack (#176): a `spawn` inside a helper
/// function called by the scope IS joined — the scope's result array holds
/// the helper-spawned child's result. This flips the old lexical v1 limit
/// (which asserted `len(r) == 0` here); membership is tracked at runtime, so
/// the helper's spawn registers in the scope's frame.
#[test]
fn scope_joins_helper_spawn_via_dynamic_scope() {
    let src = r#"
fn slow() {
    yield
    yield
    return 99
}

fn launch() {
    spawn slow()
}

fn main() {
    let r = scope {
        launch()
    }
    print(len(r))
    print(r[0])
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "1\n99\n");
}

#[test]
fn scope_joins_lambda_spawn_via_dynamic_scope() {
    let src = r#"
fn worker(x) {
    yield
    return x * 10
}

fn main() {
    let launch = |x| {
        spawn worker(x)
    }
    let r = scope {
        launch(7)
    }
    print(len(r))
    print(r[0])
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "1\n70\n");
}

#[test]
fn scope_joins_helper_chain_spawn() {
    let src = r#"
fn worker(x) {
    yield
    return x * 3
}

fn inner_launch(x) {
    spawn worker(x)
}

fn outer_launch(x) {
    inner_launch(x)
}

fn main() {
    let r = scope {
        outer_launch(5)
    }
    print(len(r))
    print(r[0])
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "1\n15\n");
}

#[test]
fn scope_joins_spawns_in_loop_inside_helper() {
    let src = r#"
fn worker(x) {
    yield
    return x * 2
}

fn launch_many() {
    for i in 0..3 {
        spawn worker(i)
    }
}

fn main() {
    let r = scope {
        launch_many()
    }
    print(len(r))
    for v in r {
        print(v)
    }
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "3\n0\n2\n4\n");
}

#[test]
fn scope_nested_dynamic_scopes_isolate() {
    let src = r#"
fn inner_work(x) {
    yield
    return x
}

fn helper() {
    let inner = scope {
        spawn inner_work(10)
        spawn inner_work(20)
    }
    return inner
}

fn outer_work(x) {
    yield
    return x
}

fn main() {
    let outer = scope {
        spawn outer_work(1)
        let inner = helper()
        print(len(inner))
        print(inner[0])
        print(inner[1])
        spawn outer_work(2)
    }
    print(len(outer))
    print(outer[0])
    print(outer[1])
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "2\n10\n20\n2\n1\n2\n");
}

#[test]
fn scope_child_throw_propagates_to_surrounding_try() {
    let src = r#"
fn boom() {
    yield
    throw "child-boom"
}

fn main() {
    try {
        let r = scope {
            spawn boom()
        }
        print("unreached")
        print(len(r))
    } catch e {
        print("caught")
        print(e)
    }
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "caught\nchild-boom\n");
}

#[test]
fn scope_first_failure_in_spawn_order_wins() {
    let src = r#"
fn first() {
    yield
    throw "first"
}

fn second() {
    yield
    throw "second"
}

fn main() {
    try {
        scope {
            spawn first()
            spawn second()
        }
        print("unreached")
    } catch e {
        print(e)
    }
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "first\n");
}

#[test]
fn scope_joins_other_children_before_propagating_failure() {
    let src = r#"
fn fast_fail() {
    throw "first"
}

fn slow_ok() {
    yield
    yield
    print("slow-done")
    return 2
}

fn main() {
    try {
        scope {
            spawn fast_fail()
            spawn slow_ok()
        }
        print("unreached")
    } catch e {
        print(e)
    }
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "slow-done\nfirst\n");
}

#[test]
fn scope_body_throw_wins_over_child_failure() {
    let src = r#"
fn child() {
    yield
    print("child-ran")
    throw "child-boom"
}

fn main() {
    try {
        scope {
            spawn child()
            throw "body-boom"
        }
        print("unreached")
    } catch e {
        print(e)
    }
}
"#;
    let out = run_both_output(src);
    // Both a body throw and a child's throw reach the catch as the raw
    // thrown value; here the body's throw wins over the child's.
    assert_eq!(out, "child-ran\nbody-boom\n");
}

#[test]
fn scope_child_vm_fault_propagates_to_surrounding_try() {
    let src = r#"
fn faulty() {
    yield
    let x = 1 / 0
    return x
}

fn main() {
    try {
        scope {
            spawn faulty()
        }
        print("unreached")
    } catch e {
        print(e)
    }
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "error(division by zero)\n");
}

#[test]
fn scope_await_on_failed_child_yields_null_and_scope_still_throws() {
    // A direct `await` on a failed child does NOT propagate the failure
    // (plain `await` never propagates — it yields `Null`, as for any dead
    // task). The scope join is the propagation point: it still throws the
    // child's error at scope exit.
    let src = r#"
fn boom() {
    yield
    throw "child-boom"
}

fn main() {
    try {
        let r = scope {
            let h = spawn boom()
            let v = await h
            print(v)
        }
        print("unreached")
        print(len(r))
    } catch e {
        print("caught")
        print(e)
    }
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "null\ncaught\nchild-boom\n");
}

#[test]
fn scope_uncaught_child_throw_fails_the_run() {
    let src = r#"
fn boom() {
    yield
    throw "child-boom"
}

fn main() {
    let r = scope {
        spawn boom()
    }
    print(len(r))
}
"#;
    let casm = crush_frontend::compile_crush_source(src).expect("compile");
    let prog = crush_lang_sdk::compile::casm_to_vm(&casm).expect("casm_to_vm");
    let sched_err = crush_vm::run(&prog, &Quotas::default()).expect_err("scheduler must fail");
    let portable_err = PortableVm::new(prog)
        .run()
        .expect_err("portable VM must fail");
    assert!(
        sched_err.to_string().contains("child-boom"),
        "scheduler error should name the child's throw, got: {sched_err}"
    );
    assert!(
        portable_err.to_string().contains("child-boom"),
        "portable VM error should name the child's throw, got: {portable_err}"
    );
}

#[test]
fn scope_child_throw_keeps_original_map_value() {
    // A child's `throw {code: 7}` reaches the catch after scope end as the
    // same map, not `Value::Error(text)`.
    let src = r#"
fn boom() {
    yield
    throw {code: 7, msg: "bad"}
}

fn main() {
    try {
        scope {
            spawn boom()
        }
        print("unreached")
    } catch e {
        print(e.code == 7)
        print(e.code)
        print(e.msg)
    }
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "true\n7\nbad\n");
}

#[test]
fn scope_child_throw_keeps_string_value() {
    let src = r#"
fn boom() {
    yield
    throw "plain"
}

fn main() {
    try {
        scope {
            spawn boom()
        }
    } catch e {
        print(e)
        print(e == "plain")
    }
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "plain\ntrue\n");
}

#[test]
fn scope_first_thrown_value_in_spawn_order_wins_even_if_later_throws_first() {
    // `second` (spawned later) throws without yielding; `first` throws after
    // a yield. Spawn order, not completion order, decides: first's map wins.
    let src = r#"
fn first() {
    yield
    yield
    throw {who: "first"}
}

fn second() {
    throw {who: "second"}
}

fn main() {
    try {
        scope {
            spawn first()
            spawn second()
        }
    } catch e {
        print(e.who)
    }
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "first\n");
}

#[test]
fn scope_uncaught_child_map_throw_fails_both_engines() {
    // With no handler the run fails with the (text form of the) child's
    // throw; the original value only survives where a `catch` can bind it.
    let src = r#"
fn boom() {
    yield
    throw {code: 7}
}

fn main() {
    scope {
        spawn boom()
    }
}
"#;
    let casm = crush_frontend::compile_crush_source(src).expect("compile");
    let prog = crush_lang_sdk::compile::casm_to_vm(&casm).expect("casm_to_vm");
    assert!(crush_vm::run(&prog, &Quotas::default()).is_err());
    assert!(PortableVm::new(prog).run().is_err());
}

#[test]
fn scope_without_spawn_is_refused_on_fastvm() {
    // No lexical `spawn`, but the scope ops still need the scheduler's
    // runtime scope stack: refused by name, not run as a silent no-op.
    let casm = crush_frontend::compile_crush_source("fn main() {\n  let r = scope { }\n}\n")
        .expect("compile");
    let err = crush_vm::run_fastvm(&casm).expect_err("FastVM must refuse a scope program");
    assert!(err.to_string().contains("scope_"), "{err}");
}

// ---- nested scope boundaries (review F1/F2): a scoped child whose OWN
// nested scope fails is captured by the enclosing scope, with the original
// thrown value intact, identically on both engines. A grandchild spawned
// outside ANY scope still aborts the run (existing rule).

#[test]
fn nested_scope_fault_in_scoped_child_is_captured_by_outer_scope() {
    let src = r#"
fn g() {
    yield
    let z = 1 / 0
    return z
}
fn c() {
    yield
    scope { spawn g() }
    return 1
}
fn main() {
    try {
        scope { spawn c() }
    } catch e {
        print(e)
    }
    print("end")
}
"#;
    assert_eq!(run_both_output(src), "error(division by zero)\nend\n");
}

#[test]
fn nested_scope_string_throw_in_scoped_child_is_captured_by_outer_scope() {
    let src = r#"
fn g() {
    yield
    throw "inner"
}
fn c() {
    yield
    scope { spawn g() }
    return 1
}
fn main() {
    try {
        scope { spawn c() }
    } catch e {
        print(e)
    }
    print("end")
}
"#;
    assert_eq!(run_both_output(src), "inner\nend\n");
}

#[test]
fn map_throw_survives_two_scope_boundaries() {
    let src = r#"
fn g() {
    yield
    throw {code: 7}
}
fn c() {
    yield
    scope { spawn g() }
    return 1
}
fn main() {
    try {
        scope { spawn c() }
    } catch e {
        print(e.code)
    }
}
"#;
    assert_eq!(run_both_output(src), "7\n");
}

#[test]
fn map_throw_survives_three_scope_boundaries() {
    let src = r#"
fn g() {
    yield
    throw {code: 7, who: "g"}
}
fn b() {
    yield
    scope { spawn g() }
    return 1
}
fn c() {
    yield
    scope { spawn b() }
    return 1
}
fn main() {
    try {
        scope { spawn c() }
    } catch e {
        print(e.code)
        print(e.who)
    }
}
"#;
    assert_eq!(run_both_output(src), "7\ng\n");
}

#[test]
fn nested_scope_failure_with_try_in_middle_is_caught_there() {
    // The middle task catches the inner scope's failure itself, so the
    // outer scope sees a normal result.
    let src = r#"
fn g() {
    yield
    throw {code: 9}
}
fn c() {
    yield
    try {
        scope { spawn g() }
    } catch e {
        print(e.code)
    }
    return 5
}
fn main() {
    let r = scope { spawn c() }
    print(r[0])
}
"#;
    assert_eq!(run_both_output(src), "9\n5\n");
}

#[test]
fn grandchild_spawned_outside_any_scope_still_aborts_the_run() {
    // `c` is scoped, but the task it spawns outside any scope is not: its
    // unhandled throw aborts the run on both engines.
    let src = r#"
fn g() {
    throw "loose"
}
fn c() {
    spawn g()
    yield
    yield
    return 1
}
fn main() {
    scope { spawn c() }
}
"#;
    let casm = crush_frontend::compile_crush_source(src).expect("compile");
    let prog = crush_lang_sdk::compile::casm_to_vm(&casm).expect("casm_to_vm");
    assert!(crush_vm::run(&prog, &Quotas::default()).is_err());
    assert!(PortableVm::new(prog).run().is_err());
}

fn assert_both_err_contains(source: &str, expected: &str) {
    let casm = crush_frontend::compile_crush_source(source)
        .unwrap_or_else(|e| panic!("compile failed: {e}\nsource:\n{source}"));
    let prog = crush_lang_sdk::compile::casm_to_vm(&casm).expect("casm_to_vm");

    let sched = crush_vm::run(&prog, &Quotas::default())
        .expect_err("scheduler should fail")
        .to_string();
    let portable = PortableVm::new(prog)
        .run()
        .expect_err("portable VM should fail")
        .to_string();
    assert!(
        sched.contains(expected),
        "scheduler error {sched:?} missing {expected:?}"
    );
    assert!(
        portable.contains(expected),
        "portable VM error {portable:?} missing {expected:?}"
    );
}

#[test]
fn break_inside_try_does_not_leak_handler_while() {
    let src = r#"
fn main() {
    let i = 0
    while i < 5 {
        try {
            if i == 1 { break }
            i = i + 1
        } catch e {
            print("ZOMBIE")
            return
        }
    }
    throw "should-be-uncaught"
}
"#;
    assert_both_err_contains(src, "should-be-uncaught");
}

#[test]
fn continue_inside_try_does_not_leak_handlers() {
    let src = r#"
fn main() {
    let i = 0
    let caught = 0
    while i < 3 {
        i = i + 1
        try {
            if i <= 3 { continue }
        } catch e {
            caught = caught + 1
            if caught > 0 { throw "ZOMBIE" }
        }
    }
    throw "boom"
}
"#;
    assert_both_err_contains(src, "boom");
}

#[test]
fn break_inside_try_does_not_leak_handler_for() {
    let src = r#"
fn main() {
    for i in 0..3 {
        try {
            if i == 1 { break }
        } catch e {
            print("ZOMBIE")
            return
        }
    }
    throw "after-for-uncaught"
}
"#;
    assert_both_err_contains(src, "after-for-uncaught");
}

#[test]
fn break_inside_scope_then_try_unwinds_in_lifo_order() {
    let src = r#"
fn main() {
    for i in 0..1 {
        scope {
            try { break } catch e { throw "ZOMBIE" }
        }
    }
    throw "after-scope-try"
}
"#;
    assert_both_err_contains(src, "after-scope-try");
}

#[test]
fn break_inside_try_then_scope_unwinds_in_lifo_order() {
    let src = r#"
fn main() {
    for i in 0..1 {
        try {
            scope { break }
        } catch e {
            throw "ZOMBIE"
        }
    }
    throw "after-try-scope"
}
"#;
    assert_both_err_contains(src, "after-try-scope");
}

#[test]
fn return_inside_scope_then_try_unwinds_and_joins_children() {
    let src = r#"
fn child() {
    yield
    print("child-done")
    return 1
}
fn work() {
    scope {
        spawn child()
        try {
            return 42
        } catch e {
            return -1
        }
    }
}
fn main() {
    print(work())
}
"#;
    assert_eq!(run_both_output(src), "child-done\n42\n");
}
