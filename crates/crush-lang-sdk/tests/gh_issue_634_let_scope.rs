//! GitHub issue #634: a `let` belongs to the block or closure it is written
//! in. After that ends, the name means what it meant before: an outer
//! variable, a function, an imported function or a stdlib module.
//!
//! Every case runs on the scheduler and PortableVm, optimized and not (the
//! optimizer folds `if true { … }` into the block around it). The AOT backends
//! are covered in `crush-aot/tests/let_scope_parity.rs`.

use crush_vm::{InputSource, PortableVm, Quotas};

fn engines(source: &str) -> Vec<(&'static str, Result<String, String>)> {
    let parsed = crush_frontend::parse_source(source).unwrap_or_else(|e| panic!("parse: {e}"));
    let optimized = crush_frontend::compile_cast(&parsed).unwrap_or_else(|e| panic!("{e}"));
    let plain = crush_frontend::compiler::Compiler::new()
        .compile(parsed)
        .unwrap_or_else(|e| panic!("{e}"));
    let vm = |casm: &casm::Program| {
        crush_lang_sdk::compile::casm_to_vm(casm).unwrap_or_else(|e| panic!("{e}"))
    };
    let scheduler = |casm| {
        crush_vm::run(&vm(casm), &Quotas::default())
            .map(|result| result.output)
            .map_err(|e| e.to_string())
    };
    vec![
        ("scheduler, optimized", scheduler(&optimized)),
        ("scheduler, plain", scheduler(&plain)),
        ("PortableVm, optimized", portable(vm(&optimized))),
        ("PortableVm, plain", portable(vm(&plain))),
    ]
}

fn portable(program: crush_vm::Program) -> Result<String, String> {
    let mut vm = PortableVm::new(program);
    vm.set_input(InputSource::supplied(""));
    while !vm.is_halted() {
        match vm.step() {
            Ok(None) => {}
            Ok(Some(pause)) => panic!("unexpected pause {pause:?}"),
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(vm.take_output())
}

/// `source` prints exactly `expected`, one value a line, on every engine.
fn prints(source: &str, expected: &[&str]) {
    for (engine, output) in engines(source) {
        let output = output.unwrap_or_else(|e| panic!("{engine}: {e}\n{source}"));
        assert_eq!(
            output.lines().collect::<Vec<_>>(),
            expected,
            "{engine}\n{source}"
        );
    }
}

#[test]
fn a_block_local_named_like_a_function_ends_with_its_block() {
    // The issue's second repro.
    prints(
        "fn helper(x) { return x + 1 }
         fn main() {
             if true { let helper = 5; print(helper) }
             print(helper(1))
         }",
        &["5", "2"],
    );
}

#[test]
fn an_inner_let_leaves_the_outer_variable_alone() {
    prints(
        "fn main() {
             let x = 1
             if x == 1 { let x = 2; print(x) } else { let x = 3; print(x) }
             print(x)
             if x == 2 { let x = 4; print(x) } else { let x = 5; print(x) }
             print(x)
         }",
        &["2", "1", "5", "1"],
    );
}

#[test]
fn nested_blocks_each_have_their_own() {
    prints(
        "fn main() {
             let x = 1
             if true {
                 let x = 2
                 if true { let x = 3; print(x) }
                 print(x)
                 x = 20
                 print(x)
             }
             print(x)
         }",
        &["3", "2", "20", "1"],
    );
}

#[test]
fn an_initializer_reads_the_previous_binding() {
    prints(
        "fn main() {
             let x = 1
             if true { let x = x + 10; let x = x + 100; print(x) }
             print(x)
             let read = || { let x = x + 1; return x }
             print(read())
             print(x)
         }",
        &["111", "1", "2", "1"],
    );
}

#[test]
fn an_assignment_still_writes_the_outer_variable() {
    prints(
        "fn main() {
             let total = 0
             for i in 0..4 { if i > 1 { total = total + i } }
             print(total)
             let bump = || { total = total + 1 }
             bump()
             print(total)
         }",
        &["5", "6"],
    );
}

#[test]
fn loop_bodies_and_loop_variables() {
    prints(
        "fn main() {
             let i = 9
             let n = 0
             while n < 2 { let i = n; n = n + 1; print(i) }
             print(i)
             for i in 0..2 { print(i) }
             print(i)
             for i in [7, 8] { print(i) }
             print(i)
         }",
        &["0", "1", "9", "0", "1", "9", "7", "8", "9"],
    );
}

#[test]
fn a_let_over_the_loop_variable_does_not_change_the_count() {
    prints(
        "fn main() { for i in 0..3 { let i = i * 10; print(i) } }",
        &["0", "10", "20"],
    );
}

#[test]
fn catch_variables_and_match_patterns() {
    prints(
        "fn main() {
             let x = 1
             try { throw \"e\" } catch x { print(x) }
             print(x)
             print(match 5 { x => x + 1 })
             print(x)
             match 3 { 3 => { let x = 4; print(x) } }
             print(x)
         }",
        &["e", "1", "6", "1", "4", "1"],
    );
}

#[test]
fn a_structured_scope_is_a_block() {
    prints(
        "fn work(n) { return n }
         fn main() {
             let q = 1
             print(scope { let q = 5; spawn work(q) })
             print(q)
         }",
        &["[5]", "1"],
    );
}

#[test]
fn parameters_are_outer_variables() {
    prints(
        "fn f(n) { if n > 0 { let n = 100; print(n) } return n }
         fn main() {
             print(f(3))
             let g = |n| { if n > 0 { let n = 200; print(n) } return n }
             print(g(4))
         }",
        &["100", "3", "200", "4"],
    );
}

#[test]
fn closures_keep_the_binding_they_captured() {
    prints(
        "fn main() {
             let x = 1
             let outer = || x
             let fs = []
             for i in 0..2 { let x = i * 10; fs.push(|| x) }
             if true { let x = 50; fs.push(|| x) }
             print(outer())
             print(fs[0]())
             print(fs[1]())
             print(fs[2]())
         }",
        &["1", "0", "10", "50"],
    );
}

#[test]
fn a_closure_local_does_not_hide_the_captured_name_before_it() {
    prints(
        "fn main() {
             let x = 1
             let f = || { if true { let x = 5; print(x) } return x }
             print(f())
             print(x)
         }",
        &["5", "1", "1"],
    );
}

#[test]
fn a_recursive_closure_calls_itself_not_the_outer_one() {
    prints(
        "fn main() {
             let f = |n| 100
             if true {
                 let f = |n| { if n < 2 { return 1 } return n * f(n - 1) }
                 print(f(5))
             }
             print(f(5))
         }",
        &["120", "100"],
    );
}

#[test]
fn module_names_and_receivers_come_back() {
    prints(
        "fn main() {
             let m = {n: 1}
             if true { let str = 5; print(str); let m = [1, 2]; m.push(3); print(m) }
             print(str.contains(\"ab\", \"b\"))
             print(m.n)
         }",
        &["5", "[1, 2, 3]", "true", "1"],
    );
}

#[test]
fn a_name_that_looks_like_a_storage_name_is_not_taken() {
    prints(
        "fn x__2() { return \"fn\" }
         fn main() {
             let x = 1
             let x__3 = 3
             if true { let x = 2; print(x); print(x__3); print(x__2()) }
             print(x)
         }",
        &["2", "3", "fn", "1"],
    );
}

#[test]
fn a_block_local_is_undefined_after_its_block() {
    let error = crush_frontend::compile_crush_source(
        "fn main() { if true { let y = 1; print(y) } print(y) }",
    )
    .expect_err("`y` is gone");
    assert_eq!(error.to_string(), "Undefined variable: y");
}

/// A `@lang` block's text names variables as the source does, so a renamed
/// one must still reach it, and take its output, under the source name.
#[cfg(feature = "polyglot-python")]
#[test]
fn a_polyglot_block_reads_and_writes_the_variable_in_scope() {
    let source = "fn main() {
        let x = 1
        let y = 0
        if x == 1 {
            let x = 41
            let y = 0
            @python -> y { y = x + 1 }
            print(y)
        }
        print(x)
        print(y)
    }";
    let mut program = crush_frontend::parse_source(source).expect("parse");
    crush_lang_sdk::compile::prepare_polyglot_blocks(&mut program).expect("prepare");
    let casm = crush_frontend::compile_cast(&program).expect("compile");
    let body = &casm.functions["main"].body;
    let at = body
        .iter()
        .position(|i| i.op == "exec_lang")
        .expect("the block");
    let arg = |i: usize, key: &str| body[i].args[key].as_str().unwrap_or_default().to_string();
    assert_eq!(
        (arg(at, "var_0"), arg(at, "out_0")),
        ("x".into(), "y".into())
    );
    assert_eq!(arg(at - 1, "name"), "x__2");
    assert_eq!(arg(at + 1, "name"), "y__2");

    // Lowered inline, the block runs as Crush and needs no interpreter.
    let options = crush_lang_sdk::compile::CompileOptions {
        polyglot: crush_lang_sdk::compile::PolyglotMode::Lower,
    };
    let (casm, _) = crush_lang_sdk::compile::compile_crush_to_casm_with_options(source, &options)
        .expect("lower");
    let program = crush_lang_sdk::compile::casm_to_vm(&casm).expect("vm");
    let result = crush_vm::run(&program, &Quotas::default()).expect("run");
    assert_eq!(result.output, "42\n1\n0\n");
}
