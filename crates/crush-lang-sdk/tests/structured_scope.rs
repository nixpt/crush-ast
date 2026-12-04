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

/// Pins the lexical v1 limit of `scope { ... }` (part of #176):
/// only `spawn` calls written directly inside the `scope { ... }` block are
/// joined. A `spawn` inside a helper function called by the scope is NOT
/// recorded in the scope's result array.
///
/// NOTE: A future dynamic (runtime) scope-stack implementation MUST flip this
/// test to assert `len(r) == 1` and `r[0] == 99`.
#[test]
fn scope_lexical_limit_helper_spawn_not_joined_until_dynamic_scope() {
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
}
"#;
    let out = run_both_output(src);
    assert_eq!(out, "0\n");
}
