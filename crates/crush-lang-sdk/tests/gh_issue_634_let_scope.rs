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

/// `source` with real `@python` semantics but no interpreter: every declared
/// output of every block becomes 6. On the scheduler and PortableVm.
#[cfg(feature = "polyglot-python")]
fn prints_with_blocks_giving_six(source: &str, expected: &[&str]) {
    let caps = || {
        let mut caps = crush_lang_sdk::HostCaps::new();
        caps.grant_polyglot(&["python"]);
        caps.set_polyglot_executor(crush_lang_sdk::polyglot_executor_fn(
            |request: &crush_lang_sdk::PolyglotRequest<'_>| {
                let outputs: serde_json::Map<String, serde_json::Value> = request
                    .outputs
                    .iter()
                    .map(|name| (name.clone(), 6.into()))
                    .collect();
                Ok(format!(
                    "{}{}\n",
                    crush_vm::scheduler::CRUSH_RESULT_SENTINEL,
                    serde_json::Value::Object(outputs)
                ))
            },
        ));
        caps
    };
    let program = crush_lang_sdk::compile::compile_crush_source(source).expect("compile");
    let quotas = Quotas {
        max_steps: 10_000,
        ..Quotas::default()
    };
    let result = crush_lang_sdk::Runtime::with_quotas(quotas.clone())
        .with_host_caps(caps())
        .run(&program)
        .expect("scheduler");
    assert_eq!(
        result.output.lines().collect::<Vec<_>>(),
        expected,
        "{source}"
    );

    let mut vm = PortableVm::new(program);
    vm.set_quotas(quotas);
    vm.set_host_caps(caps());
    while !vm.is_halted() {
        vm.step().expect("PortableVm");
    }
    assert_eq!(
        vm.take_output().lines().collect::<Vec<_>>(),
        expected,
        "{source}"
    );
}

/// The optimizer took the block's output for the outer `x`, so the inner one
/// kept its first value: the loop never ended.
#[cfg(feature = "polyglot-python")]
#[test]
fn a_renamed_polyglot_output_is_not_folded_to_its_old_value() {
    prints_with_blocks_giving_six(
        "let x = 0
         for k in [1] {
             let x = 1
             while x < 3 { @python -> x { x = 6 } }
             print(x)
         }
         print(x)",
        &["6", "0"],
    );
    prints_with_blocks_giving_six(
        "let x = 0
         for k in [1, 2] {
             let x = 1
             if k == 2 { @python -> x { x = 6 } }
             print(x)
         }
         print(x)",
        &["1", "6", "0"],
    );
}

/// Scopes are resolved before the optimizer and again before code generation;
/// the second run dropped the first one's names for a `@lang` block.
#[cfg(feature = "polyglot-python")]
#[test]
fn a_polyglot_output_named_like_a_function_keeps_its_storage_name() {
    prints_with_blocks_giving_six(
        "fn helper(n) { return n + 1 }
         if len([1]) == 1 {
             let helper = 5
             @python -> helper { helper = 6 }
             print(helper)
         }
         print(helper(1))",
        &["6", "2"],
    );
    // One the block declares is a variable too, not the function.
    prints_with_blocks_giving_six(
        "fn helper(n) { return n + 1 }
         @python -> helper { helper = 6 }
         print(helper)",
        &["6"],
    );
}

#[cfg(feature = "polyglot-python")]
#[test]
fn a_closure_captures_a_polyglot_output() {
    prints_with_blocks_giving_six(
        "let y = 0
         if y == 0 {
             let y = 7
             let f = || y
             @python -> y { y = 6 }
             print(f())
         }
         print(y)
         @python -> z { z = 6 }
         let g = || z
         print(g())",
        &["6", "0", "6"],
    );
}

/// A value from a `@lang` block can be of any type, so a member call on it
/// must keep the run-time checks, under a storage name too.
#[cfg(feature = "polyglot-python")]
#[test]
fn a_renamed_polyglot_output_is_not_taken_for_an_array() {
    let push = |outer: &str| {
        let source = format!(
            "{outer}
             if len([1]) == 1 {{
                 let x = [1]
                 @python -> x {{ x = 6 }}
                 x.push(2)
             }}"
        );
        let mut program = crush_frontend::parse_source(&source).expect("parse");
        crush_lang_sdk::compile::prepare_polyglot_blocks(&mut program).expect("prepare");
        let casm = crush_frontend::compile_cast(&program).expect("compile");
        let body = &casm.functions["main"].body;
        let block = body
            .iter()
            .position(|i| i.op == "exec_lang")
            .expect("block");
        let ops = body[block..].iter().map(|i| i.op.clone());
        ops.collect::<Vec<_>>()
    };
    assert_eq!(push("let x = 0"), push(""));
}

/// The block would find no `x`: `NameError` in Python, but an empty string in
/// a shell.
#[cfg(feature = "polyglot-python")]
#[test]
fn a_polyglot_block_reading_a_block_local_after_its_block_is_an_error() {
    let lower = crush_lang_sdk::compile::CompileOptions {
        polyglot: crush_lang_sdk::compile::PolyglotMode::Lower,
    };
    let compile = |source: &str| {
        let exec = crush_lang_sdk::compile::compile_crush_source(source)
            .map(drop)
            .map_err(|e| e.to_string());
        let lowered = crush_lang_sdk::compile::compile_crush_to_casm_with_options(source, &lower)
            .map(drop)
            .map_err(|e| e.to_string());
        assert_eq!(exec, lowered, "{source}");
        exec
    };
    for (lang, read) in [("python", "print(x)"), ("bash", "echo \"[$x]\"")] {
        for block in [
            "if 1 == 1 { let x = 5 }",
            "for x in [1] { }",
            "while 1 == 2 { let x = 5 }",
        ] {
            let error = compile(&format!("{block}\n@{lang} {{ {read} }}")).expect_err("no x");
            assert!(
                error.starts_with(&format!("line 2: @{lang} block reads `x`, but")),
                "{error}"
            );
        }
        compile(&format!(
            "let x = 1\nif x == 1 {{ let x = 5 }}\n@{lang} {{ {read} }}"
        ))
        .expect("the outer x is in scope");
    }
    // The guest has its own `len`, and the script its own `i`.
    compile("for len in [1] { }\n@python { print(len([1])) }").expect("Python's len");
    compile("for i in [1] { }\n@bash { for i in 1 2; do echo $i; done }").expect("the shell's i");
    // So is a name that a `use @lang` import binds.
    for import in [r#""math" as np"#, r#""math" { "np" }"#] {
        crush_lang_sdk::compile::compile_crush_source(&format!(
            "use @lang python {import}\nfor np in [1] {{ }}\n@python {{ print(np) }}"
        ))
        .expect("the import's np");
    }
    // An output of that name is a new variable.
    compile("if 1 == 1 { let x = 5 }\n@python -> x { x = 1 }\nprint(x)").expect("a new x");
}

#[test]
fn closures_capture_catch_and_match_variables() {
    // `e` over an outer `e` used to share its cell; without an outer one it
    // was refused ("lambdas can't capture variables yet").
    prints(
        "fn main() {
             let e = 0
             let fs = []
             for i in 1..3 {
                 try { throw i } catch e { fs.push(|| e) }
                 match i * 10 { e => { fs.push(|| e) } }
                 match i * 100 { m => { fs.push(|| m) } }
             }
             print(fs[0]())
             print(fs[1]())
             print(fs[2]())
             print(fs[3]())
             print(fs[4]())
             print(fs[5]())
             print(e)
         }",
        &["1", "10", "100", "2", "20", "200", "0"],
    );
}

#[test]
fn a_let_in_a_loop_body_ends_with_each_iteration() {
    prints(
        "fn helper(n) { return n + 1 }
         fn main() {
             let x = 1
             let k = 0
             while k < 3 {
                 print(helper(k))
                 let helper = 9
                 if k == 1 { let x = 50; x = x + k; print(x) }
                 x = x + 1
                 k = k + 1
             }
             print(x)
             print(helper(x))
         }",
        &["1", "2", "51", "3", "4", "5"],
    );
}

/// CRUSH-772: the initializer read the new, empty cell of a captured `x`.
#[test]
fn a_relet_of_a_captured_variable_reads_the_old_value() {
    prints(
        "fn f(x) { let x = x + 1; return || x }
         fn main() {
             print(f(1)())
             let y = 1
             let old = || y
             let y = y + 10
             let now = || y
             print(old())
             print(now())
             let fact = |n| { if n < 2 { return 1 } return n * fact(n - 1) }
             print(fact(5))
         }",
        &["2", "1", "11", "120"],
    );
}

/// `for helper in 0..2` read the function `helper` in its body: only the array
/// form made the loop variable a local.
#[test]
fn a_range_loop_variable_named_like_a_function_is_the_variable() {
    prints(
        "fn helper(n) { return n + 1 }
         fn main() {
             for helper in 0..2 { print(helper) }
             print(helper(5))
         }",
        &["0", "1", "6"],
    );
}

/// The function's own scope: until `let helper`, `helper` is the function.
#[test]
fn a_function_level_let_named_like_a_function_starts_at_the_let() {
    prints(
        "fn helper(n) { return n + 1 }
         fn main() {
             let call = || helper(1)
             print(helper(2))
             let helper = helper(3)
             print(helper)
             print(call())
         }",
        &["3", "4", "2"],
    );
}
