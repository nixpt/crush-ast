//! Boa-specific frontend tests.
//! These exercise the `js-boa` parse path (JS-only, no ES module imports).

#![cfg(feature = "js-boa")]

use crush_walker_core::Frontend;

fn test_analyze(source: &str, ext: &str) -> crush_walker_core::FeatureReport {
    let frontend = crush_lang_js::JsFrontend::with_lowering(ext, crush_lang_js::JsLowering::Boa);
    let ast = frontend.parse(source).unwrap();
    frontend.analyze(&ast).unwrap()
}

fn test_lower(source: &str) -> crush_cast::Program {
    let frontend = crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa);
    let (_report, program) = crush_walker_core::frontend_pipeline(&frontend, source).unwrap();
    program
}

/// What the lowering refuses: a typed error naming the construct, at walk time.
fn loud(source: &str) -> String {
    let err = crush_walker_core::frontend_pipeline(
        &crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa),
        source,
    )
    .unwrap_err();
    let msg = format!("{err:#}");
    assert!(
        err.chain().any(|e| e
            .downcast_ref::<crush_lang_js::lower::Unsupported>()
            .is_some()),
        "not an Unsupported error: {msg}"
    );
    msg
}

#[test]
fn test_boa_var_decl_and_arithmetic() {
    let source = "const x = 42;\nlet y = x + 1;\n";
    let (_report, program) = crush_walker_core::frontend_pipeline(
        &crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa),
        source,
    )
    .unwrap();
    let main = program.functions.get("main").unwrap();
    assert!(
        main.body
            .iter()
            .any(|s| matches!(s, crush_cast::Statement::VarDecl { name, .. } if name == "x"))
    );
    assert!(
        main.body
            .iter()
            .any(|s| matches!(s, crush_cast::Statement::VarDecl { name, .. } if name == "y"))
    );
}

#[test]
fn test_boa_if_else() {
    let source = "if (true) { console.log('yes'); } else { console.log('no'); }";
    let (_report, program) = crush_walker_core::frontend_pipeline(
        &crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa),
        source,
    )
    .unwrap();
    assert!(program.functions.contains_key("main"));
}

#[test]
fn test_boa_while_loop() {
    let source = "let i = 0;\nwhile (i < 10) { i++; }\n";
    let (_report, program) = crush_walker_core::frontend_pipeline(
        &crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa),
        source,
    )
    .unwrap();
    assert!(program.functions.contains_key("main"));
}

#[test]
fn test_boa_for_loop() {
    let source = "for (let i = 0; i < 10; i++) { console.log(i); }";
    let (_report, program) = crush_walker_core::frontend_pipeline(
        &crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa),
        source,
    )
    .unwrap();
    assert!(program.functions.contains_key("main"));
}

#[test]
fn test_boa_for_in_loop() {
    let source = "const obj = { a: 1, b: 2 };\nfor (let k in obj) { console.log(k); }\n";
    let (_report, program) = crush_walker_core::frontend_pipeline(
        &crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa),
        source,
    )
    .unwrap();
    assert!(program.functions.contains_key("main"));
}

#[test]
fn test_boa_for_of_loop() {
    let source = "const arr = [1, 2, 3];\nfor (let v of arr) { console.log(v); }\n";
    let (_report, program) = crush_walker_core::frontend_pipeline(
        &crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa),
        source,
    )
    .unwrap();
    assert!(program.functions.contains_key("main"));
}

#[test]
fn test_boa_try_catch() {
    let source = "function x() { throw 1; }\ntry { x(); } catch(e) { console.log(e); }";
    let report = test_analyze(source, "js");
    assert!(report.uses_exceptions);
    let (_report, program) = crush_walker_core::frontend_pipeline(
        &crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa),
        source,
    )
    .unwrap();
    assert!(program.functions.contains_key("main"));
}

/// CRUSH-zorro-7: walker-level `try…finally` for JS completions (return /
/// throw / break / continue / fall-through). Runtime `VmError`s still bypass
/// finally — same as try/catch today (CRUSH-zorro-34).
#[test]
fn test_boa_try_finally_completions() {
    // return runs finally, then yields the captured value (node: fin\n1)
    assert_eq!(
        run_js(
            "function f() { try { return 1; } finally { console.log('fin'); } } console.log(f());"
        ),
        "fin\n1\n"
    );
    // finally's return overrides the pending one
    assert_eq!(
        run_js("function f() { try { return 1; } finally { return 2; } } console.log(f());"),
        "2\n"
    );
    // value captured before finally mutates the binding
    assert_eq!(
        run_js(
            "let x = 1; function f() { try { return x; } finally { x = 9; } } console.log(f()); console.log(x);"
        ),
        "1\n9\n"
    );
    // fall-through
    assert_eq!(
        run_js("try { console.log('try'); } finally { console.log('fin'); }"),
        "try\nfin\n"
    );
    // explicit throw: finally then propagate
    assert_eq!(
        run_js(
            "try { try { throw 7; } finally { console.log('fin'); } } catch (e) { console.log(e); }"
        ),
        "fin\n7\n"
    );
    // catch runs before finally
    assert_eq!(
        run_js(
            "try { throw 3; } catch (e) { console.log('c'+e); } finally { console.log('fin'); }"
        ),
        "c3\nfin\n"
    );
    // throw from catch still runs finally
    assert_eq!(
        run_js(
            "try { try { throw 1; } catch (e) { throw 2; } finally { console.log('fin'); } } catch (e) { console.log(e); }"
        ),
        "fin\n2\n"
    );
    // nested finallys: inner then outer
    assert_eq!(
        run_js(
            "try { try { console.log('t'); } finally { console.log('i'); } } finally { console.log('o'); }"
        ),
        "t\ni\no\n"
    );
    // break across try runs finally once; loop-internal break does not
    // (no Array.join — CRUSH-zorro-15; log each push instead)
    assert_eq!(
        run_js(
            "for (const n of [1, 2, 3]) { try { if (n == 2) break; console.log(n); } finally { console.log('f'+n); } }"
        ),
        "1\nf1\nf2\n"
    );
    assert_eq!(
        run_js(
            "try { for (const n of [1, 2]) { if (n == 2) break; console.log(n); } } finally { console.log('fin'); }"
        ),
        "1\nfin\n"
    );
    // continue across try
    assert_eq!(
        run_js(
            "for (const n of [1, 2, 3]) { try { if (n == 2) continue; console.log(n); } finally { console.log('f'+n); } }"
        ),
        "1\nf1\nf2\n3\nf3\n"
    );
    // nested function return does not run the outer finally
    assert_eq!(
        run_js(
            "function outer() { try { function inner() { return 5; } return inner(); } finally { console.log('fin'); } } console.log(outer());"
        ),
        "fin\n5\n"
    );
}

#[test]
fn test_boa_function_decl() {
    let source = "function greet(name) { return 'hello ' + name; }";
    let (_report, program) = crush_walker_core::frontend_pipeline(
        &crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa),
        source,
    )
    .unwrap();
    assert!(program.functions.contains_key("greet"));
}

#[test]
fn test_boa_arrow_function() {
    let source = "const add = (a, b) => a + b;";
    let (_report, program) = crush_walker_core::frontend_pipeline(
        &crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa),
        source,
    )
    .unwrap();
    assert!(program.functions.contains_key("main"));
}

#[test]
fn test_boa_array_object() {
    let source = "const arr = [1, 2, 3];\nconst obj = { a: 1, b: 'hello' };\n";
    let program = test_lower(source);
    let main = program.functions.get("main").unwrap();
    assert!(
        main.body
            .iter()
            .any(|s| matches!(s, crush_cast::Statement::VarDecl { name, .. } if name == "arr"))
    );
}

#[test]
fn test_boa_template_literal() {
    let source = "const name = 'x';\nconst msg = `hello ${name}`;";
    let program = test_lower(source);
    assert!(program.functions.contains_key("main"));
}

#[test]
fn test_boa_eval_detection() {
    let report = test_analyze("eval('1+1');", "js");
    assert!(!report.can_lower_safely());
}

#[test]
fn test_boa_async_await() {
    let report = test_analyze("async function foo() { await bar(); }", "js");
    assert!(report.uses_async);
}

#[test]
fn test_boa_generator_rejected() {
    let source = "function* gen() { yield 1; }";
    let frontend = crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa);
    let result = frontend.parse(source);
    assert!(result.is_ok());
}

#[test]
fn test_boa_property_access() {
    let source =
        "const obj = {prop: 1};\nconst arr = [2];\nconst val = obj.prop;\nconst idx = arr[0];\n";
    let program = test_lower(source);
    assert!(program.functions.contains_key("main"));
}

// `this`, `new` and classes wait for the COSM object model.
#[test]
fn test_boa_this_keyword_is_loud() {
    let msg = loud("function f() { return this; }");
    assert!(
        msg.contains("`this`") && msg.contains("line 1, column 23"),
        "{msg}"
    );
}

#[test]
fn test_boa_dowhile_loop() {
    let source = "let i = 0;\ndo { i++; } while (i < 5);\n";
    let program = test_lower(source);
    assert!(program.functions.contains_key("main"));
}

// A labeled jump would act on the innermost loop (CRUSH-zorro-6).
#[test]
fn test_boa_labeled_break_is_loud() {
    let msg = loud("loop1: for (let i = 0; i < 3; i++) { break loop1; }");
    assert!(msg.contains("labeled `break`"), "{msg}");
}

// The ticket's program (CRUSH-zorro-6): node prints `0 0` then `1 0`. Both
// jumps name `outer`; the label is refused (never dropped onto the inner
// loop), and the error names the jump.
#[test]
fn test_boa_labeled_continue_is_loud() {
    let msg = loud(
        "outer: for (let i = 0; i < 3; i++) { for (let j = 0; j < 3; j++) { \
         if (j == 1) continue outer; if (i == 2) break outer; console.log(i, j); } }",
    );
    assert!(
        msg.contains("labeled `continue` (`continue label`)"),
        "{msg}"
    );
    // A labeled block (not a loop) can't be a jump target either: CAST has no
    // labeled jump, so it must stay loud rather than break the inner loop.
    let msg = loud("l: { console.log(1); break l; }");
    assert!(msg.contains("labeled `break` (`break label`)"), "{msg}");
}

#[test]
fn test_boa_switch() {
    let source = "const x = 1;\nswitch (x) { case 1: break; default: break; }\n";
    let program = test_lower(source);
    assert!(program.functions.contains_key("main"));
}

#[test]
fn test_boa_throw() {
    let program = test_lower("throw 'bad';");
    assert!(program.functions.contains_key("main"));
    // `Error` isn't a class this module declares: `new` stays loud.
    assert!(loud("throw new Error('bad');").contains("`new Error`"));
}

#[test]
fn test_boa_class() {
    let report = test_analyze("class Foo { constructor(x) { this.x = x; } }", "js");
    assert!(report.uses_classes);
}

#[test]
fn test_boa_logical_operators() {
    let source = "let a = 1, b = 0, c = 1;\nconst r = a && b || !c;";
    let program = test_lower(source);
    assert!(program.functions.contains_key("main"));
}

#[test]
fn test_boa_conditional_operator() {
    let source = "const x = 1;\nconst r = x > 0 ? 'pos' : 'neg';";
    let program = test_lower(source);
    assert!(program.functions.contains_key("main"));
}

#[test]
fn test_boa_compound_assignment() {
    let source = "let x = 1;\nx += 2;\nx -= 1;\n";
    let program = test_lower(source);
    assert!(program.functions.contains_key("main"));
}

#[test]
fn test_boa_update_operators() {
    let source = "let i = 0;\ni++;\n++i;\ni--;\n";
    let (_report, program) = crush_walker_core::frontend_pipeline(
        &crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa),
        source,
    )
    .unwrap();
    assert!(program.functions.contains_key("main"));
}

#[test]
fn test_boa_tagged_template_is_loud() {
    assert!(loud("const r = String.raw`hello\nworld`;").contains("tagged template"));
}

#[test]
fn test_boa_nested_functions() {
    let source = "function outer() { function inner() { return 1; } return inner(); }";
    let (_report, program) = crush_walker_core::frontend_pipeline(
        &crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa),
        source,
    )
    .unwrap();
    assert!(program.functions.contains_key("outer"));
}

// CRUSH-zorro-13, option (a): an integer literal an `i64` can't hold lowers to
// a float; one it can stays an int (indexing, loops).
#[test]
fn test_boa_integer_literals_past_i64_are_floats() {
    let program = test_lower(
        "const big = 1e19;\nconst edge = 9223372036854775807;\nconst ok = 9007199254740993;\n",
    );
    let main = program.functions.get("main").unwrap();
    let value = |n: &str| {
        main.body
            .iter()
            .find_map(|s| match s {
                crush_cast::Statement::VarDecl { name, value, .. } if name == n => {
                    Some(value.clone())
                }
                _ => None,
            })
            .unwrap()
    };
    assert!(
        matches!(value("big"), crush_cast::Expression::FloatLiteral { .. }),
        "{:?}",
        value("big")
    );
    // 9223372036854775807 is 2^63 as a double: past i64::MAX.
    assert!(
        matches!(value("edge"), crush_cast::Expression::FloatLiteral { .. }),
        "{:?}",
        value("edge")
    );
    assert!(
        matches!(
            value("ok"),
            crush_cast::Expression::IntLiteral {
                value: 9007199254740992,
                ..
            }
        ),
        "{:?}",
        value("ok")
    );
}

// CRUSH-250 scope pass: a block binding that shadows an outer one gets its own
// crush local; the outer name is untouched.
#[test]
fn test_boa_block_shadowing_renames_the_inner_binding() {
    let program = test_lower("let x = 1;\n{ let x = 2; console.log(x); }\nconsole.log(x);\n");
    let main = program.functions.get("main").unwrap();
    let names: Vec<&str> = main
        .body
        .iter()
        .filter_map(|s| match s {
            crush_cast::Statement::VarDecl { name, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    assert_eq!(names[0], "x");
    assert_ne!(names[1], "x");
    assert!(names[1].starts_with("x__"), "{names:?}");
}

// A nested function that uses no binding of an enclosing function is lifted to
// a crush function of its own (direct calls; AOT compiles them); one that does
// stays a closure.
#[test]
fn test_boa_capture_free_nested_functions_are_lifted() {
    let program = test_lower(
        "function outer(k) {\n  function sq(x) { return x * x; }\n  function addK(n) { return n + k; }\n  return sq(addK(1));\n}\nconsole.log(outer(2));\n",
    );
    let lifted: Vec<&String> = program
        .functions
        .keys()
        .filter(|n| n.starts_with("sq__"))
        .collect();
    assert_eq!(
        lifted.len(),
        1,
        "{:?}",
        program.functions.keys().collect::<Vec<_>>()
    );
    assert!(!program.functions.keys().any(|n| n.starts_with("addK")));
    let outer = &program.functions["outer"];
    assert!(
        outer.body.iter().any(|s| matches!(
            s,
            crush_cast::Statement::VarDecl { name, value: crush_cast::Expression::Lambda { .. }, .. } if name == "addK"
        )),
        "addK captures `k`, so it stays a closure"
    );
}

// CRUSH-250 step 3: calls go through the builtin/method table. What isn't a
// user binding or a row fails at walk time, naming what isn't supported.
#[test]
fn test_boa_builtin_table_refusals() {
    // A planned row names the ticket that adds it.
    assert!(loud("console.log(parseInt('4'));").contains("`parseInt()` (CRUSH-zorro-17"));
    assert!(
        loud("let a = [1];\nconsole.log(a.map((x) => x));").contains("`.map()` (CRUSH-zorro-20")
    );
    // A callback-free String/Array method is a `js.method` call (CRUSH-zorro-14/15).
    let cast =
        serde_json::to_string(&test_lower("let s = 'a';\nconsole.log(s.toUpperCase());")).unwrap();
    assert!(
        cast.contains("js.method") && cast.contains("toUpperCase"),
        "{cast}"
    );
    // Its arity is checked like any row's.
    assert!(loud("console.log('a'.repeat());").contains("`.repeat()` with 0 argument(s)"));
    // A Set is an array at run time; `concat` would splice its values in.
    assert!(
        loud("const s = new Set([1, 2]);\nconsole.log([0].concat(s).length);")
            .contains("`.concat()` of a Map or Set")
    );
    // Not a row and not defined: refused here, not as an unknown function later.
    assert!(loud("nope(1);").contains("calling `nope`, which is not defined"));
    assert!(loud("console.log(Math.cbrt(8));").contains("`Math.cbrt()`"));
    let o = loud("const o = {f: 1};\no.f();");
    assert!(o.contains("`.f()`") && o.contains("CRUSH-277"), "{o}");
    // Arity is checked; `push`'s result (the array, not JS's new length) can't be used.
    assert!(loud("console.log(Math.max(1, 2, 3));").contains("with 3 argument(s)"));
    // Several values are expanded in statement position only.
    assert!(
        loud("const a = [];\nconsole.log(a.push(1, 2));")
            .contains("using the result of `.push()` with 2 arguments")
    );
}

// A user binding shadows a builtin name: it's called, not looked up.
#[test]
fn test_boa_user_bindings_shadow_builtins() {
    let program = test_lower(
        "function parseInt(s) { return 7; }\nconst Math = {floor: 1};\nconsole.log(parseInt('1'));\n",
    );
    assert!(program.functions.contains_key("parseInt"));
    let msg = loud("const Math = {floor: (x) => x};\nconsole.log(Math.floor(2));");
    assert!(
        msg.contains("`.floor()`"),
        "a user `Math` is a receiver, not the namespace: {msg}"
    );
}

// A name no scope binds is refused at walk time (never "uninitialised slot"
// at run time, or `null` on AOT).
#[test]
fn test_boa_unbound_names_are_loud() {
    assert!(loud("console.log(undefined);").contains("`undefined` as a value (CRUSH-zorro-12"));
    assert!(loud("console.log(Math.PI);").contains("`Math.PI` (CRUSH-zorro-17"));
    assert!(loud("console.log(nothing);").contains("`nothing`, which is not defined"));
}

// CRUSH-250 step 4: a top-level function that uses a script variable is a
// closure in `main` over it; one that doesn't stays a crush function of its
// own (calls are direct; AOT compiles it).
#[test]
fn test_boa_top_level_functions_capture_script_variables() {
    let program = test_lower(
        "let total = 3;\nfunction f() { return total + g(); }\nfunction g() { return 1; }\nconsole.log(f());\n",
    );
    assert!(program.functions.contains_key("g"), "g captures nothing");
    assert!(!program.functions.contains_key("f"), "f captures `total`");
    let main = &program.functions["main"];
    assert!(main.body.iter().any(|s| matches!(
        s,
        crush_cast::Statement::VarDecl { name, value: crush_cast::Expression::Lambda { .. }, .. } if name == "f"
    )));
}

// `push`: several values in statement position become hidden locals (all
// evaluated first, as in JS) and one `push` each; as a value, `push` is
// `len` of the returned array (JS's new length).
#[test]
fn test_boa_push_forms() {
    let program = test_lower("const xs = [];\nxs.push(1, 2, 3);\nconst n = xs.push(4);\n");
    let main = &program.functions["main"];
    let pushes = main
        .body
        .iter()
        .filter(|s| {
            matches!(s, crush_cast::Statement::ExprStmt {
            expr: crush_cast::Expression::Call { function, args, .. }, ..
        } if function == "xs.push" && args.len() == 1)
        })
        .count();
    assert_eq!(pushes, 3, "{:#?}", main.body);
    let temps = main
        .body
        .iter()
        .filter(|s| matches!(s, crush_cast::Statement::VarDecl { name, .. } if name.starts_with("__push_")))
        .count();
    assert_eq!(temps, 3);
    assert!(
        main.body
            .iter()
            .any(|s| matches!(s, crush_cast::Statement::VarDecl {
        name, value: crush_cast::Expression::Call { function, .. }, ..
    } if name == "n" && function == "len"))
    );
}

// CRUSH-zorro-18: a `function` declaration's calls are adapted to its
// parameters. What can't be adapted is refused at walk time.
#[test]
fn test_boa_parameter_adaptation_refusals() {
    // A missing plain argument is `undefined` (CRUSH-zorro-12).
    let msg = loud("function f(a, b) { return a; }\nconsole.log(f(1));");
    assert!(msg.contains("calling `f` without its argument 2"), "{msg}");
    // An extra argument with side effects (pure ones are dropped).
    let msg = loud("let n = 0;\nfunction f(a) { return a; }\nconsole.log(f(1, n++));");
    assert!(
        msg.contains("extra argument that has side effects"),
        "{msg}"
    );
    // Its hidden arguments come from direct calls only.
    let msg = loud("function f(a = 1) { return a; }\nconst g = f;\nconsole.log(g());");
    assert!(msg.contains("using `f` as a value"), "{msg}");
    // A rest/default function remains a blocked value-callee case: applying
    // through CALL_VALUE's exact-arity ABI cannot synthesize its hidden slots.
    let msg = loud("function sum(...xs) { return xs.length; } const g = sum; g(...[1, 2]);");
    assert!(msg.contains("using `sum` as a value"), "{msg}");
    // Arrow functions and function expressions can be called from anywhere.
    assert!(
        loud("const f = (a = 1) => a;\nconsole.log(f());")
            .contains("outside a `function` declaration")
    );
    assert!(
        loud("const f = (...xs) => xs;\nconsole.log(f());")
            .contains("outside a `function` declaration")
    );
}

// ── CRUSH-277 S1: classes lower to COSM ────────────────────────────────────

fn only_kind(source: &str) -> (crush_cast::Program, crush_cosm::KindDecl) {
    let program = test_lower(source);
    let cosm = program.cosm.as_ref().expect("a class emits COSM");
    assert_eq!(cosm.kinds.len(), 1, "one class, one kind: {cosm:?}");
    (program.clone(), cosm.kinds[0].clone())
}

#[test]
fn test_boa_class_emits_a_js_kind() {
    let (program, kind) =
        only_kind("class Counter { constructor(x) { this.x = x; } inc() { return this.x; } }");
    assert_eq!(kind.name, "Counter");
    assert_eq!(kind.home_lang, "javascript");
    assert!(matches!(kind.storage, crush_cosm::Storage::OpenDict));
    assert!(matches!(kind.semantics, crush_cosm::Semantics::Reference));
    assert!(matches!(
        kind.resolution,
        crush_cosm::Resolution::PrototypeChain
    ));
    assert!(matches!(kind.receiver, crush_cosm::Receiver::DynamicThis));
    assert!(matches!(kind.equality, crush_cosm::Equality::Identity));
    assert!(
        matches!(&kind.construct, crush_cosm::Construct::JsNew { ctor_fn } if ctor_fn.as_str() == "Counter::constructor"),
        "construct: {:?}",
        kind.construct
    );
    let inc = kind
        .members
        .iter()
        .find(|m| m.name == "inc")
        .expect("method member");
    assert!(
        matches!(&inc.member, crush_cosm::Member::Method { func, receiver: None } if func.as_str() == "Counter::inc"),
        "member: {:?}",
        inc.member
    );
    // The lifted functions take the receiver as a first parameter `this`.
    let ctor = &program.functions["Counter::constructor"];
    let names: Vec<&str> = ctor.params.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["this", "x"]);
    assert_eq!(program.functions["Counter::inc"].params[0].0, "this");
}

#[test]
fn test_boa_class_without_constructor_gets_an_empty_one() {
    let (program, kind) = only_kind("class Empty { m() { return 1; } }");
    assert!(
        matches!(&kind.construct, crush_cosm::Construct::JsNew { ctor_fn } if ctor_fn.as_str() == "Empty::constructor")
    );
    let ctor = &program.functions["Empty::constructor"];
    assert_eq!(ctor.params.len(), 1);
    assert!(ctor.body.is_empty());
}

#[test]
fn test_boa_extends_records_the_parent_kind() {
    let program = test_lower(
        "class Base { m() { return 1; } } class Child extends Base { constructor(x) { this.x = x; } }",
    );
    let cosm = program.cosm.expect("classes emit COSM");
    assert_eq!(cosm.kinds.len(), 2);
    let child = cosm.kinds.iter().find(|k| k.name == "Child").unwrap();
    assert_eq!(child.parents.len(), 1);
    assert_eq!(child.parents[0].as_str(), "Base");
}

#[test]
fn test_boa_exported_class_emits_kind_and_export() {
    let program = test_lower("export class Foo { m() { return 1; } }");
    let cosm = program.cosm.expect("exported class emits COSM");
    assert_eq!(cosm.kinds[0].name, "Foo");
    let main = &program.functions["main"];
    assert!(
        main.body
            .iter()
            .any(|s| matches!(s, crush_cast::Statement::Export { name, .. } if name == "Foo")),
        "export statement missing: {:?}",
        main.body
    );
}

#[test]
fn test_boa_named_class_expression_emits_a_kind() {
    let (program, kind) = only_kind("const K = class K { m() { return 1; } };");
    assert_eq!(kind.name, "K");
    let main = &program.functions["main"];
    assert!(
        main.body
            .iter()
            .any(|s| matches!(s, crush_cast::Statement::VarDecl { name, .. } if name == "K")),
        "binding missing: {:?}",
        main.body
    );
}

#[test]
fn test_boa_binding_named_class_expression_uses_the_binding_name() {
    // `const K = class { … }`: boa infers the binding as the class's name.
    let (_, kind) = only_kind("const K = class { m() { return 1; } };");
    assert_eq!(kind.name, "K");
}

#[test]
fn test_boa_accessor_pair_merges_into_one_member() {
    let (_, kind) = only_kind("class Box { get v() { return 1; } set v(x) { this.x = x; } }");
    let accessors: Vec<_> = kind.members.iter().filter(|m| m.name == "v").collect();
    assert_eq!(accessors.len(), 1, "get/set merge: {:?}", kind.members);
    match &accessors[0].member {
        crush_cosm::Member::Accessor { get, set } => {
            assert_eq!(get.as_ref().unwrap().as_str(), "Box::get::v");
            assert_eq!(set.as_ref().unwrap().as_str(), "Box::set::v");
        }
        other => panic!("expected an accessor, got {other:?}"),
    }
}

#[test]
fn test_boa_static_method_is_a_static_member() {
    let (_, kind) = only_kind("class Util { static twice(x) { return x; } }");
    let m = kind
        .members
        .iter()
        .find(|m| m.name == "twice")
        .expect("static member");
    assert!(
        matches!(&m.member, crush_cosm::Member::Static { value: crush_cosm::StaticValue::Fn(f) } if f.as_str() == "Util::static::twice"),
        "member: {:?}",
        m.member
    );
}

#[test]
fn test_boa_class_program_compiles() {
    // CRUSH-277 S2: prototype chains run on the COSM VMs, so a class
    // program compiles end to end. Running it does nothing yet — the
    // class name becomes a value, and `new` constructs, with S3.
    let program = test_lower("class Counter { inc() { return 1; } }");
    crush_frontend::compile_cast(&program).unwrap();
}

#[test]
fn test_boa_class_loud_edges() {
    assert!(
        loud("console.log(class { m() { return 1; } });").contains("anonymous class expression"),
        "anonymous class expression"
    );
    assert!(
        loud("class A { #m() { return 1; } }").contains("private class method"),
        "private method"
    );
    assert!(
        loud("class A { static { } }").contains("static {"),
        "static block"
    );
    assert!(
        loud("class A extends B { }").contains("isn't declared in this module"),
        "derived without ctor, parent undeclared"
    );
    // `super.m()` resolves from the parent up; these shapes stay loud.
    assert!(
        loud("class A { m() { return super.m(); } }").contains("no ancestor"),
        "super without parent"
    );
    assert!(
        loud("class B { } class A extends B { m() { return super.m(); } }").contains("no ancestor"),
        "super of nothing"
    );
    assert!(
        loud("class B { x = 1; } class A extends B { m() { return super.x; } }")
            .contains("`super.x` read"),
        "super.x read"
    );
    // `new` of a name that isn't a class declared in this module
    // (`new Map` / `new Set` themselves land with CRUSH-288).
    assert!(
        loud("const s = new WeakMap();").contains("`new WeakMap`"),
        "host constructor"
    );
    assert!(
        loud("class A { } A();").contains("without `new`"),
        "class called bare"
    );
    assert!(
        loud("class A extends ns.Base { constructor() { } }").contains("anything but a name"),
        "expression superclass"
    );
    assert!(
        loud("class A { async m() { return 1; } }").contains("async method"),
        "async method"
    );
    assert!(
        loud("class A { [k]() { return 1; } }").contains("computed member name"),
        "computed name"
    );
    // `this` is bound only directly inside a method.
    assert!(
        loud("class A { m() { function g() { return this; } return g(); } }")
            .contains("`this` outside a class method"),
        "nested fn this"
    );
    assert!(
        loud("class A { m() { const g = () => this; return g(); } }")
            .contains("`this` outside a class method"),
        "arrow this"
    );
}

/// Compile a lowered JS program all the way to a loaded CVM1 program —
/// CASM JSON, `casm_to_vm`, the CVM1 blob — and run it on the scheduler VM.
fn run_js(source: &str) -> String {
    let program = test_lower(source);
    let casm = crush_frontend::compile_cast(&program).unwrap();
    let json = casm.serialize(casm::Format::Json).unwrap();
    let casm = casm::Program::deserialize(&json, casm::Format::Json).unwrap();
    let vm = crush_lang_sdk::compile::casm_to_vm(&casm).unwrap();
    let loaded = crush_vm::Program::from_blob(&vm.to_blob()).unwrap();
    crush_vm::run(&loaded, &crush_vm::Quotas::default())
        .unwrap()
        .output
}

/// Like `run_js`, but the run must fail; returns the error's text.
fn run_js_err(source: &str) -> String {
    let program = test_lower(source);
    let casm = crush_frontend::compile_cast(&program).unwrap();
    let json = casm.serialize(casm::Format::Json).unwrap();
    let casm = casm::Program::deserialize(&json, casm::Format::Json).unwrap();
    let vm = crush_lang_sdk::compile::casm_to_vm(&casm).unwrap();
    let loaded = crush_vm::Program::from_blob(&vm.to_blob()).unwrap();
    crush_vm::run(&loaded, &crush_vm::Quotas::default())
        .unwrap_err()
        .to_string()
}

/// Like `run_js_err`, but execute on the standalone portable VM.
fn run_js_portable_err(source: &str) -> String {
    let program = test_lower(source);
    let casm = crush_frontend::compile_cast(&program).unwrap();
    let vm = crush_lang_sdk::compile::casm_to_vm(&casm).unwrap();
    let mut portable = crush_vm::PortableVm::new(vm);
    portable.set_quotas(crush_vm::Quotas::default());
    portable.run().unwrap_err().to_string()
}

/// Compile like `run_js` but run on the portable VM.
fn run_js_portable(source: &str) -> Result<String, String> {
    let program = test_lower(source);
    let casm = crush_frontend::compile_cast(&program).unwrap();
    let json = casm.serialize(casm::Format::Json).unwrap();
    let casm = casm::Program::deserialize(&json, casm::Format::Json).unwrap();
    let vm = crush_lang_sdk::compile::casm_to_vm(&casm).unwrap();
    let loaded = crush_vm::Program::from_blob(&vm.to_blob()).unwrap();
    let mut vm = crush_vm::PortableVm::new(loaded);
    vm.set_quotas(crush_vm::Quotas::default());
    vm.run().map(|r| r.output).map_err(|e| e.to_string())
}

// CRUSH-285 review #1: accessors run as ordinary calls on the running
// thread — a self-reading getter hits the call-depth quota (a VmError,
// never a native stack overflow), and a getter's throw is caught by the
// program's own `try`/`catch`.
#[test]
fn test_boa_accessor_recursion_and_throw() {
    let err = run_js_err("class C { get x() { return this.x; } } console.log(new C().x);");
    assert!(err.contains("call depth"), "recursive getter: {err}");
    // A getter that never returns burns the program's own step quota.
    let err = run_js_err("class C { get x() { for (;;) { } } } console.log(new C().x);");
    assert!(err.contains("instruction quota"), "looping getter: {err}");
    let source = r#"
class C { get x() { throw "boom"; } }
const c = new C();
try {
  console.log(c.x);
} catch (e) {
  console.log("caught");
}
console.log("after");
"#;
    assert_eq!(run_js(source), "caught\nafter\n");
}

// CRUSH-285 re-review: the same accessor guarantees on the portable VM —
// recursion is a call-depth VmError, a looping getter burns the step
// quota, and a throwing getter is caught by the program's `try`.
#[test]
fn test_boa_accessor_recursion_and_throw_portable() {
    let err = run_js_portable("class C { get x() { return this.x; } } console.log(new C().x);")
        .unwrap_err();
    assert!(
        err.contains("call depth"),
        "portable recursive getter: {err}"
    );
    let err = run_js_portable("class C { get x() { for (;;) { } } } console.log(new C().x);")
        .unwrap_err();
    assert!(
        err.contains("instruction quota"),
        "portable looping getter: {err}"
    );
    let source = r#"
class C { get x() { throw "boom"; } }
const c = new C();
try {
  console.log(c.x);
} catch (e) {
  console.log("caught");
}
console.log("after");
"#;
    assert_eq!(run_js_portable(source).unwrap(), "caught\nafter\n");
}

// CRUSH-285 review #2: an instance bound in a block (a renamed, block
// -scoped binding) calls through its own binding, not an outer one of
// the same JS name.
#[test]
fn test_boa_instance_in_block_calls_own_binding() {
    let source = r#"
class C {
  constructor(x) { this.x = x; }
  get() { return this.x; }
}
const c = new C(1);
for (let i = 0; i < 3; i++) {
  const c = new C(i);
  console.log(c.get());
}
console.log(c.get());
"#;
    assert_eq!(run_js(source), "0\n1\n2\n1\n");
    // No outer binding at all: still a member call, not a host cap call.
    let source = r#"
class C {
  constructor(x) { this.x = x; }
  get() { return this.x; }
}
for (let i = 0; i < 2; i++) {
  const c = new C(i);
  console.log(c.get());
}
"#;
    assert_eq!(run_js(source), "0\n1\n");
}

// CRUSH-285 re-review (statics): the chain walk stops at the first
// class holding the name — a nearer class's own declared static beats
// an ancestor's run-time write, while a class that declares nothing
// still reads the ancestor's write.
#[test]
fn test_boa_statics_declared_shadows_ancestor_write() {
    let source = r#"
class A { static n = 0; }
class B extends A { static n = 1; }
class C extends A { }
A.n = 5;
console.log(B.n);
console.log(C.n);
B.n = 7;
console.log(B.n);
console.log(A.n);
"#;
    assert_eq!(run_js(source), "1\n5\n7\n5\n");
    // Same for a declared static method shadowed by an ancestor write
    // of a data value: the declaration wins.
    let source = r#"
class A { }
class B extends A { static m() { return 42; } }
A.m = 0;
console.log(B.m());
"#;
    assert_eq!(run_js(source), "42\n");
}

// CRUSH-285 review #4: calling a method the class doesn't have is a
// compile-time refusal, never an automatically granted host capability
// named after the method (the pre-review fallback emitted exactly
// that, permissions included).
#[test]
fn test_boa_missing_method_is_compile_error() {
    let program =
        test_lower("class C { m() { return 1; } } const c = new C(); console.log(c.nope());");
    let err =
        crush_frontend::compile_cast(&program).expect_err("a missing method must not compile");
    assert!(err.to_string().contains("no method `nope`"), "{err}");
    // A field holding a value, called through `this.`, is the same refusal.
    let program = test_lower(
        "class C { constructor() { this.f = 1; } m() { return this.f(2); } } console.log(new C().m());",
    );
    let err = crush_frontend::compile_cast(&program).expect_err("calling a field must not compile");
    assert!(err.to_string().contains("no method `f`"), "{err}");
}

// CRUSH-285 review #3: statics written at run time are read through
// the inheritance chain until a nearer class writes its own, a getter
// sees the write (accessors run in the same run, CRUSH-285 #1), and
// statics are not members of instances.
#[test]
fn test_boa_statics_runtime_writes_and_inheritance() {
    let source = r#"
class A { static n = 0; }
class B extends A { }
A.n = 5;
console.log(B.n);
B.n = 7;
console.log(A.n);
console.log(B.n);
class C {
  static n = 0;
  get t() { return C.n; }
}
C.n = 42;
console.log(new C().t);
"#;
    assert_eq!(run_js(source), "5\n5\n7\n42\n");
    // Calling a static through an instance is refused at run time when
    // the call compiles as a member call (another class has an instance
    // method of the name), and at compile time otherwise (CRUSH-285 #4).
    let err = run_js_err(
        "class C { static s() { return 1; } } class D { s() { return 2; } } const c = new C(); console.log(c.s());",
    );
    assert!(err.contains("static method"), "static via instance: {err}");
    // A static's value is not readable on an instance either: it reads
    // as a missing member (crush's null, JS's undefined) — never as the
    // static's value.
    assert_eq!(
        run_js("class C { static n = 3; } const c = new C(); console.log(c.n);"),
        "null\n"
    );
}

// CRUSH-285 review #5: a write inside `new` arguments is a mutation
// the optimizer must see (it folded `n` to its pre-construction value).
#[test]
fn test_boa_construct_args_mutation_seen_by_optimizer() {
    let source = r#"
class C { constructor(x) { this.x = x; } }
class D {
  make() {
    let n = 0;
    const a = new C(n++);
    console.log(n);
    return a;
  }
}
new D().make();
"#;
    assert_eq!(run_js(source), "1\n");
}

// CRUSH-285 review #6: a class field *defines* its own property — a
// parent setter of the same name must not run for the initialiser.
#[test]
fn test_boa_field_defines_not_sets() {
    let source = r#"
class Base {
  set v(x) { this.hidden = x * 100; }
  get v() { return this.hidden; }
}
class Sub extends Base {
  v = 5;
  constructor() { super(); }
}
const s = new Sub();
console.log(s.v);
"#;
    // JS: the field is an own data property (5); through the setter
    // this would read back 500.
    assert_eq!(run_js(source), "5\n");
}

// CRUSH-285 review #6: a field initialiser must see the outer binding
// of a name the constructor also declares (refused, not captured), and
// a branched `super(...)` must not run the fields before the parent
// constructor (refused, not misplaced).
#[test]
fn test_boa_field_init_capture_and_branched_super_refused() {
    assert!(
        loud("const n = 5; class A { v = n; constructor(n) { this.n = n; } }")
            .contains("also declares as a parameter"),
        "field init shadowed by ctor param"
    );
    // Without a collision the initialiser runs (reading a top-level
    // function here; module-level `const` reads from members are the
    // separate CRUSH-110 wall).
    let source = r#"
function base() { return 5; }
class A {
  v = base();
  constructor(x) { this.x = x; }
}
console.log(new A(1).v);
"#;
    assert_eq!(run_js(source), "5\n");
    assert!(
        loud("class B { constructor() { this.y = 1; } } class A extends B { v = 2; constructor(c) { if (c) { super(); } else { super(); } } }")
            .contains("inside a branch"),
        "branched super with fields"
    );
}

// CRUSH-285 review #7: builtin method rows keep first claim on
// member-access receivers (the pre-S5 compile-time behaviour), while
// `new C()` results still resolve their Kind methods at run time.
#[test]
fn test_boa_member_receiver_builtins_and_kind_calls() {
    // A `new` result's Kind method wins over the builtin row of the
    // same name (the Map `get` row must not capture it).
    let source = r#"
class P {
  get() { return 42; }
}
console.log(new P().get());
"#;
    assert_eq!(run_js(source), "42\n");
    // A planned builtin on a call-result receiver refuses at walk time.
    assert!(
        loud("function f() { return 1; } console.log(f().toFixed(2));").contains("zorro-17"),
        "a planned method on a call result stays a walk-time refusal"
    );
    // And a receiver-shaped builtin on a member receiver refuses at
    // walk time too (not as a run-time member error after output).
    assert!(
        loud("class C { items = []; add(x) { this.items.push(x); } }")
            .contains("anything but a plain name"),
        "push on a member receiver stays a walk-time refusal"
    );
}

// CRUSH-277 S3: `new`, `this` and method calls, end to end.
#[test]
fn test_boa_new_this_and_method_calls_run() {
    let source = r#"
class Counter {
  constructor(start) { this.x = start; }
  inc() { this.x = this.x + 1; }
  bump(by) { this.x = this.x + by; }
  get() { return this.x; }
}
const c = new Counter(41);
c.inc();
c.bump(0);
console.log(c.get());
"#;
    assert_eq!(run_js(source), "42\n");
}

#[test]
fn test_boa_super_and_inherited_method_run() {
    let source = r#"
class Box {
  constructor(x) { this.x = x; }
  get() { return this.x; }
}
class BigBox extends Box {
  constructor(x) { super(x); }
}
const b = new BigBox(7);
console.log(b.get());
"#;
    assert_eq!(run_js(source), "7\n");
}

// A derived class without a constructor forwards its arguments to `super`.
#[test]
fn test_boa_derived_default_ctor_forwards_run() {
    let source = r#"
class Box {
  constructor(x) { this.x = x; }
  get() { return this.x; }
}
class BigBox extends Box { }
const b = new BigBox(9);
console.log(b.get());
"#;
    assert_eq!(run_js(source), "9\n");
}

#[test]
fn test_boa_static_method_runs() {
    let source = r#"
class Util { static twice(x) { return x * 2; } }
console.log(Util.twice(21));
"#;
    assert_eq!(run_js(source), "42\n");
    // The lifted static takes its plain parameters only (the VM calls a
    // static with no receiver) — no implicit `this` parameter.
    let program = test_lower("class Util { static twice(x) { return x * 2; } }");
    let params = &program.functions["Util::static::twice"].params;
    assert_eq!(params.len(), 1, "{params:?}");
    assert_eq!(params[0].0, "x");
}

// CRUSH-284: destructuring parameters — the options-object idiom
// (maya's constructors), renames, per-property defaults, a
// parameter-level default, array patterns and nested patterns. The
// destructured parameter is one visible parameter for the signature
// machinery; property defaults run in the callee's prologue.
#[test]
fn test_boa_destructuring_parameters_run() {
    // Maya's shape: an options object with a parameter-level default.
    let source = r#"
class Engine {
  constructor({ width = 960, height = 540 } = {}) {
    this.width = width;
    this.height = height;
  }
  area() { return this.width * this.height; }
}
console.log(new Engine().area());
console.log(new Engine({ width: 100 }).area());
console.log(new Engine({ width: 2, height: 3 }).area());
"#;
    assert_eq!(run_js(source), "518400\n54000\n6\n");
    // Renames, methods, and a default reading an earlier property.
    let source = r#"
class Box {
  volume({ w: width, h, d = h }) { return width * h * d; }
}
console.log(new Box().volume({ w: 2, h: 3 }));
function swap({ a, b }) { return b - a; }
console.log(swap({ a: 1, b: 43 }));
"#;
    assert_eq!(run_js(source), "18\n42\n");
    // Array patterns, holes, nested patterns, parameter defaults in
    // plain functions.
    let source = r#"
function head([first, , third = 40]) { return first + third; }
console.log(head([1, 2]));
function deep({ point: { x, y } }) { return x + y; }
console.log(deep({ point: { x: 20, y: 22 } }));
function pair([a, b] = [30, 12]) { return a + b; }
console.log(pair());
"#;
    assert_eq!(run_js(source), "41\n42\n42\n");
}

// CRUSH-284 review: a per-element default fires on *absence* only —
// a property or element present with value null keeps its null, as
// in JS (the default tests `undefined`, and crush has no undefined;
// absence is a has-key / length question, never `== null`).
#[test]
fn test_boa_destructuring_defaults_skip_explicit_null() {
    let source = r#"
function f({ a = 1 }) { return a; }
console.log(f({}));
console.log(f({ a: null }));
console.log(f({ a: 5 }));
function g([a = 1]) { return a; }
console.log(g([]));
console.log(g([null]));
console.log(g([5]));
"#;
    assert_eq!(run_js(source), "1\nnull\n5\n1\nnull\n5\n");
    // Nested patterns follow the same rule.
    let source = r#"
function h({ p: { q = 7 } = {} }) { return q; }
console.log(h({}));
console.log(h({ p: { q: null } }));
"#;
    assert_eq!(run_js(source), "7\nnull\n");
    // `h({ p: null })`: the nested pattern destructures null — a
    // run-time error in JS, and a loud one here, never a silent 7.
    let err =
        run_js_err("function h({ p: { q = 7 } = {} }) { return q; } console.log(h({ p: null }));");
    assert!(!err.is_empty(), "destructuring null must fail loudly");
}

// CRUSH-284 review: the call-shape machinery (CRUSH-280) sees a
// destructured parameter as one parameter — a missing argument
// refuses, dispatch through an override must match shape, and an
// unknown receiver refuses while a defaulted member of the name
// exists.
#[test]
fn test_boa_destructuring_param_call_shapes() {
    let src = "function f({ a }) { return a; } console.log(f());";
    assert!(
        loud(src).contains("CRUSH"),
        "missing argument: {}",
        loud(src)
    );
    // Destructuring null itself is a run-time error, as in JS.
    let err = run_js_err("function f({ a }) { return a; } console.log(f(null));");
    assert!(
        !err.is_empty(),
        "destructuring null must fail loudly: {err}"
    );
    // An override whose destructured parameter has a different shape
    // (here: no parameter-level default) refuses.
    let src = "class Base { m({ a = 1 } = {}) { return a; } run() { return this.m({ a: 5 }); } } class Sub extends Base { m({ a }) { return a; } } console.log(new Sub().run());";
    assert!(
        loud(src).contains("overrides it with a different"),
        "override shape: {}",
        loud(src)
    );
    // The same shape through an override runs.
    let source = r#"
class Base {
  m({ a = 1 } = {}) { return a; }
  run() { return this.m(); }
}
class Sub extends Base { m({ a = 9 } = {}) { return a; } }
console.log(new Sub().run());
"#;
    assert_eq!(run_js(source), "9\n");
    // An unknown receiver refuses while a defaulted destructured
    // member of the name exists; a plain one runs.
    let src = "class Acc { bump({ by = 1 } = {}) { return by; } } const xs = [new Acc()]; console.log(xs[0].bump({}));";
    assert!(
        loud(src).contains("hidden slots"),
        "unknown receiver: {}",
        loud(src)
    );
    let source = r#"
class Acc { bump({ by }) { return by; } }
const xs = [new Acc()];
console.log(xs[0].bump({ by: 42 }));
"#;
    assert_eq!(run_js(source), "42\n");
}

// CRUSH-287: destructuring declarations — the CRUSH-284 pattern
// machinery over a declaration's initializer, which is evaluated
// once before any binding is written.
#[test]
fn test_boa_destructuring_declarations_run() {
    let source = r#"
const { width, height = 540 } = { width: 100 };
console.log(width + height);
let { x: renamed = 1, y } = { y: 41 };
console.log(renamed + y);
var [first, , third = 40] = [1, 2];
console.log(first + third);
const { p: { q } } = { p: { q: 42 } };
console.log(q);
"#;
    assert_eq!(run_js(source), "640\n42\n41\n42\n");
    // The initializer evaluates once, and a present null keeps null.
    let source = r#"
let calls = 0;
function src() { calls = calls + 1; return { a: 41, b: null }; }
const { a, b: bee = 1 } = src();
console.log(a + calls);
console.log(bee);
"#;
    assert_eq!(run_js(source), "42\nnull\n");
    // Block-scoped pattern bindings shadow like any other `const`.
    let source = r#"
const a = 1;
{
  const { a } = { a: 41 };
  console.log(a + 1);
}
console.log(a);
class Holder {
  read() {
    const { v } = { v: 42 };
    return v;
  }
}
console.log(new Holder().read());
"#;
    assert_eq!(run_js(source), "42\n1\n42\n");
    // No initializer: the names bind null (JS's undefined).
    assert_eq!(run_js("let { a }; console.log(a);"), "null\n");
}

#[test]
fn test_boa_destructuring_declarations_loud() {
    // Destructuring assignment and loop heads stay loud.
    assert!(
        loud("let a; ({ a } = { a: 1 });").contains("destructuring assignment"),
        "assignment"
    );
    assert!(
        loud("for (const { a } of [[1]]) { console.log(a); }")
            .contains("destructuring loop variable"),
        "loop head"
    );
    // Rest elements stay loud in declarations too.
    assert!(
        loud("const { ...rest } = { a: 1 };").contains("rest"),
        "object rest"
    );
    assert!(
        loud("const [head, ...tail] = [1, 2];").contains("rest"),
        "array rest"
    );
}

#[test]
fn test_boa_destructuring_parameters_loud() {
    // Object and array rest elements have no lowering yet.
    assert!(
        loud("function f({ ...rest }) { return 1; } console.log(f({}));").contains("rest"),
        "object rest"
    );
    assert!(
        loud("function f([head, ...tail]) { return head; } console.log(f([1]));").contains("rest"),
        "array rest"
    );
    // A computed property name in a pattern has no lowering yet.
    assert!(
        loud("function f({ [k]: v }) { return v; }").contains("computed"),
        "computed name"
    );
}

// CRUSH-280: default and rest parameters on constructors, methods and
// statics — the zorro-18 hidden-flag ABI, adapted at each call site.
#[test]
fn test_boa_method_default_and_rest_params_run() {
    let source = r#"
class Acc {
  constructor(start = 40) { this.x = start; }
  add(by = 1, extra = by) { this.x = this.x + extra; return this.x; }
  sum(first, ...rest) { return first + rest[0] + rest[1]; }
  viaThis() { return this.add(); }
}
const a = new Acc();
console.log(a.add());
console.log(a.add(5, 100));
console.log(new Acc(1).sum(1, 20, 21));
const b = new Acc();
console.log(b.viaThis());
class Util { static pick(v = 42) { return v; } }
console.log(Util.pick());
console.log(Util.pick(1));
"#;
    // a: 40 +1 (default extra=by=1) = 41; +100 = 141; sum 1+20+21; viaThis 40+1.
    assert_eq!(run_js(source), "41\n141\n42\n41\n42\n1\n");
}

#[test]
fn test_boa_default_params_super_and_forwarding_run() {
    let source = r#"
class Base {
  constructor(x = 7) { this.x = x; }
  get() { return this.x; }
  greet(sep = "B") { return sep; }
}
class Mid extends Base {
  greet() { return super.greet() + "M"; }
}
class Leaf extends Mid { }
console.log(new Leaf().get());
console.log(new Leaf(9).get());
console.log(new Mid(1).greet());
class Sub extends Base {
  constructor() { super(); }
}
console.log(new Sub().get());
"#;
    assert_eq!(run_js(source), "7\n9\nBM\n7\n");
}

// CRUSH-286 review #1: a call adapted for the home class's signature
// must not dispatch to an override with a different one (positionally
// shifted flags/rest would run silently wrong) — refused once the
// whole module is lowered, in both directions. Same-signature
// overrides still run.
#[test]
fn test_boa_override_signature_mismatch_refused() {
    let src = "class Base { m(a, b) { return a; } run() { return this.m(5, 0); } } class Sub extends Base { m(a = 1) { return a; } } console.log(new Sub().run());";
    assert!(
        loud(src).contains("overrides it with a different"),
        "plain->default: {}",
        loud(src)
    );
    let src = "class Base { m(a = 1) { return a; } run() { return this.m(); } } class Sub extends Base { m(a, b) { return a; } } console.log(new Sub().run());";
    assert!(
        loud(src).contains("overrides it with a different"),
        "default->plain: {}",
        loud(src)
    );
    let src = "class Base { m(a) { return a; } run() { return this.m(5); } } class Sub extends Base { m(...xs) { return xs[0]; } } console.log(new Sub().run());";
    assert!(
        loud(src).contains("overrides it with a different"),
        "plain->rest: {}",
        loud(src)
    );
    // A matching override dispatches as written.
    let source = r#"
class Base {
  m(a = 1) { return a; }
  run() { return this.m(); }
}
class Sub extends Base { m(a = 9) { return a; } }
console.log(new Sub().run());
console.log(new Base().run());
"#;
    assert_eq!(run_js(source), "9\n1\n");
    // The check walks grandchildren too: an override two levels down
    // with a different shape refuses; the same shape still runs.
    let src = "class Base { m(a = 1) { return a; } run() { return this.m(); } } class Mid extends Base { } class Sub extends Mid { m(a, b) { return a; } } console.log(new Sub().run());";
    assert!(
        loud(src).contains("overrides it with a different"),
        "grandchild: {}",
        loud(src)
    );
    let source = r#"
class Base {
  m(a = 1) { return a; }
  run() { return this.m(); }
}
class Mid extends Base { }
class Sub extends Mid { m(a = 9) { return a; } }
console.log(new Sub().run());
"#;
    assert_eq!(run_js(source), "9\n");
}

// CRUSH-286 review #2: an unknown-receiver call is refused while any
// member of that name in the module has default/rest parameters (raw
// arguments could land in the hidden slots). Plain members still run.
#[test]
fn test_boa_unknown_receiver_defaulted_member_refused() {
    let src = "class Acc { bump(by = 1) { return by; } } const xs = [new Acc()]; console.log(xs[0].bump(5, 0));";
    assert!(
        loud(src).contains("hidden slots"),
        "defaulted: {}",
        loud(src)
    );
    let src = "class Acc { sum(first, ...rest) { return first; } } const xs = [new Acc()]; console.log(xs[0].sum(1, 2));";
    assert!(loud(src).contains("hidden slots"), "rest: {}", loud(src));
    let source = r#"
class Acc { bump(by) { return by; } }
const xs = [new Acc()];
console.log(xs[0].bump(42));
"#;
    assert_eq!(run_js(source), "42\n");
}

// CRUSH-286 review #4 + friends: `this.m()` with rest parameters, a
// derived default constructor over a rest-parameter parent, and a
// static calling another static (with a default) through `this`.
#[test]
fn test_boa_member_call_shapes_run() {
    let source = r#"
class C {
  collect(...xs) { return xs[0] + xs[1]; }
  run() { return this.collect(20, 22); }
}
console.log(new C().run());
class Base {
  constructor(...xs) { this.total = xs[0] + xs[1]; }
  get() { return this.total; }
}
class Sub extends Base { }
console.log(new Sub(20, 22).get());
class U {
  static a(x = 40) { return x + 2; }
  static b() { return this.a(); }
}
console.log(U.b());
"#;
    assert_eq!(run_js(source), "42\n42\n42\n");
}

// CRUSH-286 review #3: a binding's tracked kind is forgotten when it
// is assigned anything but its `new`, and after any branch or loop
// that assigns it — the tracker must never adapt a call for a class
// the binding no longer provably holds. Straight-line tracking is
// unaffected.
#[test]
fn test_boa_instance_kind_forgetting() {
    let classes = "class A { m(a = 1) { return a; } } class B { m(a, b) { return a; } } ";
    for tail in [
        "let c = new A(); if (true) { c = new B(); } console.log(c.m(5));",
        "let c = new A(); for (let i = 0; i < 1; i++) { c = new B(); } console.log(c.m(5));",
        "let c = new A(); c = new B(); console.log(c.m(5));",
        "let c = new A(); c = 5; console.log(c.m(5));",
    ] {
        let src = format!("{classes}{tail}");
        assert!(
            loud(&src).contains("CRUSH"),
            "{tail} must refuse, not adapt: {}",
            loud(&src)
        );
    }
    let source = r#"
class A {
  constructor(x = 1) { this.x = x; }
  m(a = 2) { return this.x + a; }
}
let c = new A();
c = new A(40);
console.log(c.m());
"#;
    assert_eq!(run_js(source), "42\n");
}

// CRUSH-286 re-review (#3, the shapes plain reassignment didn't
// cover): a logical or compound assignment, an assignment nested in a
// larger expression, an assignment anywhere in a loop body (the
// back-edge), and an assignment inside a nested function all forget
// the binding's kind — the following call is refused rather than
// shaped for a class the binding no longer provably holds.
#[test]
fn test_boa_instance_kind_forgetting_more_shapes() {
    let classes = "class A { m(a = 1) { return a; } } class B { m(a, b) { return a; } } ";
    for tail in [
        // A logical assignment may keep the old value, so it forgets too.
        "let c = new A(); c ||= new B(); console.log(c.m(5));",
        // A compound assignment forgets.
        "let c = new A(); c += 1; console.log(c.m(5));",
        // Assignments nested in larger expressions may never run.
        "let c = new A(); const f = true; f && (c = new B()); console.log(c.m(5));",
        "let c = new A(); const f = true; f ? (c = new B()) : 0; console.log(c.m(5));",
        // The loop back-edge: from the second iteration the call
        // would run on B, shaped for A.
        "let c = new A(); let k = 2; while (k > 0) { console.log(c.m(5)); c = new B(); k = k - 1; }",
        // A nested function can swap the binding whenever it is called.
        "let c = new A(); const g = () => { c = new B(); }; g(); console.log(c.m(5));",
    ] {
        let src = format!("{classes}{tail}");
        // Forgotten, the call is refused — at walk time (the receiver
        // is no longer a known instance) or by the end-of-module
        // shape check — never adapted for A.
        assert!(
            loud(&src).contains("CRUSH"),
            "{tail} must refuse, not adapt: {}",
            loud(&src)
        );
    }
    // The reviewer's closure shape, nested in a method (a top-level
    // `function` body can't `new` a module class yet, CRUSH-281):
    // the nested function swaps `c`, so `c.m(5)` after `g()` refuses.
    let src = "class A { m(a = 1) { return a; } } class B { m(a, b) { return a; } } \
               class Host { run() { let c = new A(); function g() { c = new B(); } g(); return c.m(5); } } \
               console.log(new Host().run());";
    assert!(
        loud(src).contains("CRUSH"),
        "nested function swap must refuse, not adapt: {}",
        loud(src)
    );
    // Control: a nested function that doesn't assign the binding
    // leaves the tracked kind alone.
    let source = r#"
class A { m(a = 1) { return a; } }
class Host {
  run() {
    let c = new A();
    function g() { return 1; }
    g();
    return c.m(5);
  }
}
console.log(new Host().run());
"#;
    assert_eq!(run_js(source), "5\n");
    // A loop that never assigns the binding still adapts its calls.
    let source = r#"
class A { m(a = 40) { return a + 1; } }
let c = new A();
let k = 2;
let total = 0;
while (k > 0) { total = total + c.m(1); k = k - 1; }
console.log(total);
"#;
    assert_eq!(run_js(source), "4\n");
}

// CRUSH-281: `new C()` inside a top-level `function` — the function
// bodies lower before the class items (hoisting), but the calls run
// after the whole module, so the classes are registered by then.
// Both declaration orders work; a module-level `new` before the
// class declaration still refuses (the JS temporal dead zone).
#[test]
fn test_boa_new_inside_top_level_function() {
    let source = r#"
class Counter {
  constructor(x = 40) { this.x = x; }
  val() { return this.x + 2; }
}
function make() { return new Counter(); }
function makeWith(v) { return new Counter(v).val(); }
console.log(make().val());
console.log(makeWith(0));
"#;
    assert_eq!(run_js(source), "42\n2\n");
    // The class declared after the function.
    let source = r#"
function make() { return new Counter(41).get(); }
class Counter {
  constructor(x) { this.x = x; }
  get() { return this.x + 1; }
}
console.log(make());
"#;
    assert_eq!(run_js(source), "42\n");
    // A static called from a top-level function, class after it.
    let source = r#"
function pick() { return Util.pick(); }
class Util { static pick(v = 42) { return v; } }
console.log(pick());
"#;
    assert_eq!(run_js(source), "42\n");
    // The temporal dead zone is still refused at module level.
    let src = "console.log(new Counter(1).get()); class Counter { constructor(x) { this.x = x; } get() { return this.x; } }";
    assert!(
        loud(src).contains("temporal dead zone"),
        "statement-order new: {}",
        loud(src)
    );
    // An exported class constructs from a function too.
    let source = r#"
export class Counter {
  constructor(x) { this.x = x; }
  get() { return this.x; }
}
function make() { return new Counter(42).get(); }
console.log(make());
"#;
    assert_eq!(run_js(source), "42\n");
    // Inside a function body the same pre-registration applies, and a
    // field initialiser (evaluated at construction) may construct a
    // class declared later in the module.
    let source = r#"
function outer() {
  class C {
    constructor(x) { this.x = x; }
    val() { return this.x + 1; }
  }
  function inner() { return new C(41).val(); }
  return inner();
}
console.log(outer());
class Holder {
  child = new Later(42);
  get() { return this.child.val(); }
}
class Later {
  constructor(x) { this.x = x; }
  val() { return this.x; }
}
console.log(new Holder().get());
"#;
    assert_eq!(run_js(source), "42\n42\n");
}

// CRUSH-281 review (kai): the pre-registration must not leak across
// statement lists or name bindings. A class is constructible only
// from a function nested deeper than the list that declares it, only
// through the binding that declares it, and only in the scope that
// declares it; two classes that would share one kind name refuse.
#[test]
fn test_boa_new_pending_class_scope_rules() {
    // A statement of the list itself is still in the temporal dead
    // zone, even inside a function body.
    let src = r#"
function f() { const o = new D(1); class D { constructor(x) { this.x = x; } } return o.x; }
console.log(f());
"#;
    assert!(
        loud(src).contains("temporal dead zone"),
        "TDZ in a function body: {}",
        loud(src)
    );
    // A function nested deeper than the declaring list may construct.
    let source = r#"
function f() {
  function g() { return new D(41).val(); }
  class D { constructor(x) { this.x = x; } val() { return this.x + 1; } }
  return g();
}
console.log(f());
"#;
    assert_eq!(run_js(source), "42\n");
    // The same two rules inside a block.
    let source = r#"
function f() {
  {
    function g() { return new D(41).val(); }
    class D { constructor(x) { this.x = x; } val() { return this.x + 1; } }
    return g();
  }
}
console.log(f());
"#;
    assert_eq!(run_js(source), "42\n");
    let src = "function f() { { const o = new D(1); class D { constructor(x) { this.x = x; } } return o; } } console.log(f());";
    assert!(
        loud(src).contains("temporal dead zone"),
        "TDZ in a block: {}",
        loud(src)
    );
    // A parameter or local named like the class shadows it: `new` on
    // that binding is not construction of the module class.
    let src = r#"
class C { constructor() { this.v = 7; } }
function g(C) { return new C(); }
console.log(g(null));
"#;
    assert!(
        loud(src).contains("not the class"),
        "parameter shadow: {}",
        loud(src)
    );
    let src = r#"
class C { constructor() { this.v = 7; } }
function g() { let C = 5; return new C(); }
console.log(g());
"#;
    assert!(
        loud(src).contains("not the class"),
        "local shadow: {}",
        loud(src)
    );
    // A class local to one function is not visible to a sibling.
    let src = r#"
function f() { class C { constructor(x) { this.v = x; } } return 0; }
function g() { return new C(2); }
console.log(g());
"#;
    assert!(
        loud(src).contains("only a class declared in this module"),
        "sibling leak: {}",
        loud(src)
    );
    // Two classes that would share one kind name refuse loudly
    // (properly scoped kind names are future work).
    let src = r#"
class C { constructor(a, b = 2) { this.v = a + b; } }
function f() { class C { constructor(x) { this.v = x; } } return 0; }
function g() { return new C(1).v; }
console.log(g());
"#;
    assert!(
        loud(src).contains("share one kind name"),
        "module/local duplicate: {}",
        loud(src)
    );
    let src = r#"
function f() { class C { constructor(x) { this.v = x; } } return 0; }
function g() { class C { constructor(x) { this.v = x; } } return 0; }
console.log(f() + g());
"#;
    assert!(
        loud(src).contains("share one kind name"),
        "sibling duplicates: {}",
        loud(src)
    );
    // A class expression's own name is bound only inside the class:
    // `const C = class K { … }` does not make `K` constructible here.
    let src = r#"
const C = class K { constructor() { this.v = 3; } };
function h() { return new K(); }
console.log(h());
"#;
    assert!(
        loud(src).contains("only a class declared in this module"),
        "class-expression name leak: {}",
        loud(src)
    );
    let src = "const C = class K { constructor() { this.v = 3; } }; console.log(new K());";
    assert!(
        loud(src).contains("only a class declared in this module"),
        "class-expression name at statement position: {}",
        loud(src)
    );
    // The same-name shape keeps working.
    let source = r#"
const K = class K { constructor() { this.v = 41; } get() { return this.v + 1; } };
console.log(new K().get());
"#;
    assert_eq!(run_js(source), "42\n");
}

// CRUSH-277 S4: getters and setters run end to end.
#[test]
fn test_boa_accessors_run() {
    let source = r#"
class Meter {
  constructor(x) { this.x = x; }
  get doubled() { return this.x * 2; }
  set doubled(v) { this.x = v / 2; }
}
const m = new Meter(21);
console.log(m.doubled);
m.doubled = 100;
console.log(m.doubled);
"#;
    assert_eq!(run_js(source), "42\n100\n");
}

// CRUSH-277 S5: class fields initialise on the instance — at the top
// of a base constructor's body, after `super(...)` in a derived one.
#[test]
fn test_boa_class_fields_run() {
    let source = r#"
class Counter {
  step = 2;
  total = 0;
  constructor(start) { this.x = start; }
  bump() { this.total = this.total + this.step; return this.x + this.total; }
}
const c = new Counter(40);
console.log(c.bump());
// A derived class's fields run after super(): the body sees them.
class Fast extends Counter {
  step = 10;
  constructor() { super(0); }
}
const f = new Fast();
console.log(f.bump());
"#;
    // c: total 2 -> 40+2; f: x=0, total 10 -> 10.
    assert_eq!(run_js(source), "42\n10\n");
}

#[test]
fn test_boa_super_method_calls_run() {
    let source = r#"
class A {
  hi() { return 'A'; }
}
class B extends A {
  hi() { return 'B' + super.hi(); }
}
console.log(new B().hi());
console.log(new A().hi());
"#;
    assert_eq!(run_js(source), "BA\nA\n");
}

// CRUSH-277 S5: static constants read through the class, static methods
// run through it, and `C.x = v` writes a class-level value.
#[test]
fn test_boa_statics_run() {
    let source = r#"
class Util {
  static factor = 3;
  static scale(x) { return x * Util.factor; }
}
console.log(Util.scale(14));
Util.factor = 2;
console.log(Util.scale(14));
"#;
    assert_eq!(run_js(source), "42\n28\n");
}

#[test]
fn test_boa_chained_calls_run() {
    let source = r#"
class P {
  constructor(x) { this.x = x; }
  get2() { return this.x * 2; }
  spawn() { return new P(this.x + 1); }
}
console.log(new P(4).get2());
console.log(new P(1).spawn().get2());
"#;
    assert_eq!(run_js(source), "8\n4\n");
}

// A class name used as a value loads its kind (D8).
#[test]
fn test_boa_class_as_value_loads_kind() {
    let program = test_lower("class Counter { inc() { return 1; } }\nconst K = Counter;");
    let casm = crush_frontend::compile_cast(&program).unwrap();
    let main = casm
        .functions
        .iter()
        .find(|(name, _)| *name == "main")
        .map(|(_, f)| f)
        .expect("main");
    assert!(
        main.body
            .iter()
            .any(|i| i.op == "load_kind" && i.args["kind"] == "Counter"),
        "load_kind Counter in main: {:?}",
        main.body
    );
    // The class-expression binding is the kind name itself: `new C()` works.
    let source =
        "const C = class { get() { return 3; } };\nconst i = new C();\nconsole.log(i.get());";
    assert_eq!(run_js(source), "3\n");
}

#[test]
fn test_boa_classless_program_has_no_cosm() {
    let program = test_lower("const x = 1;\nconsole.log(x);");
    assert_eq!(program.cosm, None);
}

// The ABI: defaults take a hidden "given" flag after the parameters; a rest
// parameter takes an array.
#[test]
fn test_boa_parameter_abi() {
    let program = test_lower(
        "function f(a, b = a, ...rest) { return rest; }\nconsole.log(f(1), f(1, 2, 3, 4));\n",
    );
    let f = &program.functions["f"];
    let names: Vec<&str> = f.params.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names.len(), 4, "{names:?}");
    assert_eq!(&names[..3], ["a", "b", "rest"]);
    assert!(names[3].starts_with("__has_b_"), "{names:?}");
}

// CRUSH-340 (boa path): an exported `function` declaration hoists like a
// bare one and keeps its body; the export itself refers to it. It used to be
// refused outright ("exporting a function, class, generator or async
// declaration"), so no ES module lowered through boa at all.
#[test]
fn test_boa_exported_function_is_hoisted_with_its_body() {
    let program =
        test_lower("export function double(x) { return x * 2; }\nconsole.log(double(21));");
    let f = program
        .functions
        .get("double")
        .expect("exported function must be hoisted like a bare declaration");
    assert!(
        f.body
            .iter()
            .any(|s| matches!(s, crush_cast::Statement::Return { .. })),
        "exported function body must be lowered: {:?}",
        f.body
    );
    let main = program.functions.get("main").unwrap();
    assert!(
        main.body
            .iter()
            .any(|s| matches!(s, crush_cast::Statement::Export { name, .. } if name == "double")),
        "the Export statement must remain: {:?}",
        main.body
    );
}

// Since CRUSH-277 an exported class lowers (it emits its KindDecl plus
// the export) and runs end-to-end; exported async/generator declarations
// stay loud, matching the bare-declaration refusals.
#[test]
fn test_boa_exported_class_runs_and_async_stays_loud() {
    let program = test_lower("export class Foo {}");
    assert!(program.cosm.is_some(), "exported class emits its kind");
    let source = r#"
export class Counter {
  constructor() { this.n = 41; }
  bump() { return this.n + 1; }
}
console.log(new Counter().bump());
"#;
    assert_eq!(run_js(source), "42\n", "exported class compiles and runs");
    assert!(
        loud("export async function f() {}").contains("exporting a generator or async declaration"),
        "async export refusal names what is refused"
    );
}

// CRUSH-340 (boa path, end-to-end): the exported function is callable from
// the module body and computes the right value through CASM -> CVM1.
#[test]
fn test_boa_exported_function_runs_end_to_end() {
    let frontend = crush_lang_js::JsFrontend::with_lowering("js", crush_lang_js::JsLowering::Boa);
    let (_report, cast) = crush_walker_core::frontend_pipeline(
        &frontend,
        "export function double(x) { return x * 2; }\nconsole.log(double(21));",
    )
    .unwrap();
    let casm = crush_frontend::compiler::Compiler::new()
        .compile(cast)
        .expect("CAST->CASM");
    let vm = crush_lang_sdk::compile::casm_to_vm(&casm).expect("CASM->CVM1");
    let quotas = crush_vm::Quotas {
        max_steps: 10_000_000,
        ..Default::default()
    };
    let out = crush_vm::run_with_caps(&vm, &quotas, None)
        .expect("run")
        .output;
    assert_eq!(out.trim(), "42");
}

// CRUSH-290 (boa path, end-to-end): `===` / `!==` are strict equality — no
// coercion — and compile through the checked path (`compile_cast`, which runs
// the semantics checker that used to reject the bare `BinaryOp "==="`).
#[test]
fn test_boa_strict_equality_runs_end_to_end() {
    assert_eq!(
        run_js("console.log(1 === 1);\nconsole.log(1 === \"1\");\n"),
        "true\nfalse\n"
    );
    let source = r#"
class A { }
class B { }
const a = new A();
const b = new A();
const f = () => 1;
const o = {};
const p = o;
console.log(a === null, a === a, a === b);
console.log(A === A, A === B, a === A, A === null);
console.log(f === f, f === a, o === p, {} === {}, 1 !== '1', 1 !== 1);
"#;
    assert_eq!(
        run_js(source),
        "false true false\ntrue false false false\ntrue false true false true false\n"
    );
}

#[test]
fn test_boa_switch_on_instance_uses_strict_identity() {
    let source = r#"
class A { }
const a = new A();
switch (a) {
  case null: console.log('null'); break;
  case a: console.log('same'); break;
  default: console.log('different');
}
"#;
    assert_eq!(run_js(source), "same\n");
}

// CRUSH-290: a `switch` case test is JS strict equality too — the generated
// comparison is the `js.strict_eq` capability, so the program compiles
// through the checked path. Expected output is what `node` prints.
#[test]
fn test_boa_switch_matches_on_strict_equality() {
    let source = r#"
const n = 2;
switch (n) {
  case 1: console.log('one'); break;
  case 2: console.log('two'); break;
  default: console.log('many');
}
const s = 'b';
switch (s) {
  case 'a': console.log('A');
  case 'b': console.log('B');
  case 'c': console.log('C'); break;
  default: console.log('D');
}
switch ('3') { case 3: console.log('number 3'); break; default: console.log('not coerced'); }
switch (n) { case 9: console.log('nine'); break; default: console.log('default only'); }
"#;
    assert_eq!(run_js(source), "two\nB\nC\nnot coerced\ndefault only\n");
}

// CRUSH-288: host constructors — `new Map()` / `new Set()` on proven
// receivers (a Map is an array of [key, value] pairs under the hood,
// a Set an array of values; operations are synthesized helpers).
#[test]
fn test_boa_host_map_set_run() {
    let source = r#"
const m = new Map();
m.set("a", 1);
m.set("b", 2);
m.set("a", 3);
console.log(m.get("a"), m.size, m.has("b"), m.get("zz"));
console.log(m.delete("b"), m.has("b"), m.size);
console.log(m.keys()[0], m.values()[0], m.entries()[0][1]);
m.clear();
console.log(m.size);
const s = new Set([1, 1, 2]);
s.add(3);
s.add(2);
console.log(s.size, s.has(2), s.has(9));
console.log(s.delete(1), s.size);
let total = 0;
for (const v of s) { total += v; }
console.log(total);
const n = new Map([[7, "seven"], ["k", 9]]);
console.log(n.get(7), n.get("k"));
const src = [5, 5, 6];
const dup = new Set(src);
console.log(dup.size, dup.has(6));
"#;
    assert_eq!(
        run_js(source),
        "3 2 true null\ntrue false 1\na 3 3\n0\n3 true false\ntrue 2\n5\nseven 9\n2 true\n"
    );
    // Maya's shape: collections as class fields, numeric ids as keys.
    let source = r#"
class Registry {
  constructor() { this.entries = new Map(); this.tags = new Set(); }
  add(id, tag) { this.entries.set(id, tag); this.tags.add(tag); return this.entries.get(id); }
  has(id) { return this.entries.has(id); }
  count() { return this.entries.size + this.tags.size; }
}
const r = new Registry();
console.log(r.add(5, "x"), r.has(5), r.has(6), r.count());
console.log(new Map().set("k", 1).get("k"), new Set().add(4).size);
"#;
    assert_eq!(run_js(source), "x true false 2\n1 1\n");
    // The portable VM runs the same helpers.
    assert_eq!(
        run_js_portable(
            "const m = new Map(); m.set(7, \"s\"); const s = new Set([2, 2]);\nconsole.log(m.get(7), m.size, s.size, s.has(2));"
        )
        .unwrap(),
        "s 1 1 true\n"
    );
}

#[test]
fn test_boa_host_map_set_loud() {
    // A parameter receiver is never proven (the zorro-44 problem).
    assert!(loud("function f(m) { return m.get(\"a\"); }").contains("CRUSH-zorro-17"));
    // Subscripts on a proven Map would read the pair array: refused.
    assert!(loud("const m = new Map(); console.log(m[\"a\"]);").contains("use .get()"));
    // Wrong-kind and unsupported methods on a proven receiver.
    assert!(loud("const s = new Set(); s.set(\"a\", 1);").contains("a Set has no method"));
    assert!(loud("const m = new Map(); m.forEach((v) => v);").contains("forEach"));
    // Arity is exact.
    assert!(loud("const m = new Map(); m.get();").contains("expects"));
    // Reassignment forgets the host kind.
    assert!(loud("let m = new Map(); m = []; m.set(\"a\", 1);").contains("CRUSH-zorro-17"));
    // A field reassigned to a non-collection anywhere in the class
    // poisons the proof for the whole hierarchy.
    let msg = loud(
        "class R { constructor() { this.m = new Map(); } \
         f() { return this.m.get(\"a\"); } g() { this.m = []; } }",
    );
    assert!(msg.contains("cannot be proven"), "got: {msg}");
    // A user class named Map shadows the host constructor.
    let source = "class Map { constructor() { this.x = 41; } get() { return this.x + 1; } }\nconsole.log(new Map().get());";
    assert_eq!(run_js(source), "42\n");
}

// CRUSH-289: optional chaining — a chain folds to nested
// `__crush_ternary__` null tests over its pure prefixes.
#[test]
fn test_boa_optional_chaining_run() {
    let source = r#"
const a = { b: { c: 42 } };
console.log(a?.b?.c, a?.x?.y, a?.b.c);
const n = null;
console.log(n?.b, n?.b?.c);
const m = new Map();
m.set("a", 5);
console.log(m?.get("a"), m?.size);
"#;
    assert_eq!(run_js(source), "42 null 42\nnull null\n5 1\n");
    // Maya's shapes: an optional delegate, an optional hook.
    let source = r#"
class Owner { lookup(t) { return t + 1; } }
class Comp {
  constructor(owner) { this.owner = owner; }
  find(t) { return this.owner?.lookup(t); }
}
console.log(new Comp(new Owner()).find(41), new Comp(null).find(41));
class Base { run() { return this.onAttach?.(); } }
class Sub extends Base { onAttach() { return 7; } }
console.log(new Sub().run());
let calls = 0;
function side() { calls = calls + 1; return 1; }
const zip = null;
console.log(zip?.m(side()), calls);
const race = null;
console.log(race?.surface == "vacuum" ? "space" : "rally", (race?.ice || []).length);
"#;
    assert_eq!(run_js(source), "42 null\n7\nnull 0\nrally 0\n");
}

#[test]
fn test_boa_optional_chaining_loud() {
    // A side-effecting prefix would be evaluated twice (the test
    // and the branch), so it refuses instead.
    assert!(
        loud("function f() { return { b: 1 }; } console.log(f()?.b);").contains("side-effecting")
    );
    assert!(
        loud("const a = { b() { return { c: 1 }; } }; console.log(a?.b()?.c);")
            .contains("side-effecting")
    );
    // A private field in a chain.
    assert!(loud("class A { #x = 1; get(o) { return o?.#x; } }").contains("private"));
}

// CRUSH-292: logical assignment (`&&=`, `||=`, `??=`) — the binary
// operator's semantics with the write folded in: keep the current value
// (running nothing of the right side), or assign it. Node prints the same
// for this program.
#[test]
fn test_boa_logical_assignment_runs() {
    let source = r#"
let x = 0;
x ||= 5;
console.log(x);
let y = 3;
y ||= 5;
console.log(y);
let a = 1;
a &&= 7;
console.log(a);
let b = 0;
b &&= 7;
console.log(b);
let n = null;
n ??= 9;
console.log(n);
let m = 0;
m ??= 9;
console.log(m);
const o = { v: 0 };
o.v ||= 6;
console.log(o.v);
const arr = [0, 0];
arr[0] ||= 7;
console.log(arr[0]);
console.log(arr[1] ??= 5);
"#;
    assert_eq!(run_js(source), "5\n3\n7\n0\n9\n0\n6\n7\n0\n");
}

// CRUSH-292: a computed target with side effects stays refused — the
// lowering reads the slot for the condition and writes it on the assign
// branch, so `a[f()] ||= 1` would call `f()` twice.
#[test]
fn test_boa_logical_assignment_computed_target_with_side_effects_is_loud() {
    assert!(
        loud("function f() { return 0; } const a = [1]; a[f()] ||= 2;")
            .contains("computed target with side effects")
    );
}

// CRUSH-292: the expression's value is the kept or newly assigned value, and
// the right side is not evaluated when the current value is kept (the
// `calls` counter stays put). Node prints the same.
#[test]
fn test_boa_logical_assignment_value_and_rhs_laziness() {
    let source = r#"
let x = 0;
console.log(x ||= 4);
console.log(x);
let y = 3;
console.log(y ||= 5);
console.log(y);
let calls = 0;
function bump() { calls = calls + 1; return 9; }
let kept = 3;
kept ||= bump();
console.log(kept);
console.log(calls);
let f = 0;
f &&= bump();
console.log(f);
console.log(calls);
let n = null;
console.log(n ??= bump());
console.log(calls);
let zero = 0;
zero ??= bump();
console.log(zero);
console.log(calls);
"#;
    assert_eq!(run_js(source), "4\n4\n3\n3\n3\n0\n0\n0\n9\n1\n0\n1\n");
}

// CRUSH-293 D2: at a call site whose callee signature the walker knows and
// whose parameters are all plain, a spread argument is expanded in place —
// `f(...xs)` becomes `f(xs[0], …, xs[N-1])` — so the callee receives what node
// passes it. Values below are node's.
#[test]
fn test_boa_spread_argument_at_a_known_signature() {
    let source = r#"
function f(a, b, c) { return a + b + c; }
const xs = [1, 2, 3];
console.log(f(...xs));
// Extra elements are invisible, exactly as node ignores them.
const long = [1, 2, 3, 9];
console.log(f(...long));
"#;
    assert_eq!(run_js(source), "6\n6\n");
}

// Spread first / middle / last / several: the slots an element lands in depend
// on the arrays' lengths only at run time, so the flattened argument list is
// read by slot. node: 6, 10, 73.
#[test]
fn test_boa_spread_argument_first_middle_last_and_two_spreads() {
    let source = r#"
function f(a, b, c) { return a + b + c; }
function g(a, b, c, d) { return a + b + c + d; }
const xs = [1, 2];
const ys = [3, 4];
console.log(f(1, ...[2], 3));
console.log(g(...xs, ...ys));
console.log(g(...[], ...xs, 30, 40));
"#;
    assert_eq!(run_js(source), "6\n10\n73\n");
}

// The same expansion at the other known signatures: `new`, `super(...)` inside
// a derived constructor, an instance method on a known-instance receiver, and
// `this.m(...)`. node: 6, 11, `3 3`.
#[test]
fn test_boa_spread_argument_into_constructors_and_methods() {
    let source = r#"
class B { constructor(a, b, c) { this.n = a + b + c; } }
class P { constructor(a, b) { this.n = a + b; } }
class C extends P { constructor(p) { super(...p); } }
class A { m(a, b) { return a + b; } sum(v) { return this.m(...v); } }
const xs = [1, 2, 3];
const a = new A();
console.log(new B(...xs).n);
console.log(new C([5, 6]).n);
console.log(a.m(...[1, 2]), a.sum([1, 2]));
"#;
    assert_eq!(run_js(source), "6\n11\n3 3\n");
}

// What stays loud, with the message naming the spread: a signature with a
// default or rest parameter (its hidden "given" flag / array slot can't come
// from a run-time length), a source that isn't a plain name or an array
// literal (it would be evaluated once per element slot), a builtin row (no
// signature to expand into), and `arguments` (CRUSH-zorro-18).
#[test]
fn test_boa_spread_argument_stays_loud() {
    let msg =
        loud("function f(a, b = 2) { return a + b; }\nconst xs = [1, 2];\nconsole.log(f(...xs));");
    assert!(
        msg.contains("a spread argument (`f(...args)`)"),
        "default parameter: {msg}"
    );
    let msg =
        loud("function f(...rest) { return rest; }\nconst xs = [1, 2];\nconsole.log(f(...xs));");
    assert!(
        msg.contains("a spread argument (`f(...args)`)"),
        "rest parameter: {msg}"
    );
    let msg = loud(
        "function f(a, b) { return a + b; }\nfunction make() { return [1, 2]; }\nconsole.log(f(...make()));",
    );
    assert!(
        msg.contains("other than a plain name or an array literal"),
        "computed source: {msg}"
    );
    let msg = loud("const xs = [1, 2];\nconsole.log(...xs);");
    assert!(
        msg.contains("a spread argument (`f(...args)`)"),
        "console.log: {msg}"
    );
    let msg = loud(
        "function f(a) { return a; }\nfunction g() { return f(...arguments); }\nconsole.log(g(1));",
    );
    assert!(msg.contains("arguments"), "arguments: {msg}");
}

// A short array must never turn into a value: the slot read is loud at run
// time, where JS would pass `undefined` (CRUSH-zorro-12). A literal source is
// known at walk time, so a short one is refused there, by the plain call's
// missing-argument rule.
#[test]
fn test_boa_spread_argument_short_array_is_loud() {
    let err =
        run_js_err("function f(a, b) { return a + b; }\nconst xs = [1];\nconsole.log(f(...xs));");
    assert!(err.contains("array index out of range"), "{err}");
    let msg = loud("function f(a, b) { return a + b; }\nconsole.log(f(...[1]));");
    assert!(msg.contains("without its argument 2"), "{msg}");
}

// A builtin row counts a spread as one argument; the spread is the real
// blocker, so that is what the refusal must name (CRUSH-293).
#[test]
fn test_boa_spread_argument_math_max_names_the_spread() {
    let msg = loud("const xs = [1, 2];\nconsole.log(Math.max(...xs));");
    assert!(msg.contains("a spread argument (`f(...args)`)"), "{msg}");
    assert!(!msg.contains("argument(s)"), "{msg}");
}

#[test]
fn test_boa_value_callee_spreads_run_on_both_vms() {
    let source = r#"
function add(a, b) { return a + b; }
function relay(fn, xs) { return fn(...xs); }
const value = add;
console.log(relay(add, [1, 2]));
console.log(value(...[20, 22]));
"#;
    assert_eq!(run_js(source), "3\n42\n");
    assert_eq!(run_js_portable(source).unwrap(), "3\n42\n");
}

#[test]
fn test_boa_value_callee_spreads_refuse_mixed_and_multiple_spreads() {
    let mixed = loud("function add(a, b) { return a + b; } const value = add; value(1, ...[2]);");
    assert!(
        mixed.contains("mixed fixed and spread arguments to a value callee"),
        "{mixed}"
    );

    let multiple =
        loud("function add(a, b) { return a + b; } const value = add; value(...[1], ...[2]);");
    assert!(
        multiple.contains("mixed or multiple spread arguments to a value callee"),
        "{multiple}"
    );
}

#[test]
fn test_boa_value_callee_spreads_refuse_bad_inputs_on_both_vms() {
    let cases = [
        (
            "function relay(fn, xs) { return fn(...xs); } relay(3, [1, 2]);",
            "not callable",
        ),
        (
            "function add(a, b) { return a + b; } function relay(fn, xs) { return fn(...xs); } relay(add, \"12\");",
            "expects an array of arguments, got str",
        ),
        (
            "function add(a, b) { return a + b; } function relay(fn, xs) { return fn(...xs); } relay(add, [1]);",
            "takes 2 argument(s), got 1",
        ),
    ];
    for (source, expected) in cases {
        let scheduler_error = run_js_err(source);
        assert!(scheduler_error.contains(expected), "{scheduler_error}");
        let portable_error = run_js_portable_err(source);
        assert!(portable_error.contains(expected), "{portable_error}");
    }
}

/// #425: JS bitwise ops work on ToInt32 (32-bit) values and crush's on i64,
/// so the Boa lowering refuses them in every form, as the swc one does. Once
/// the compiler gained bitwise ops, `1 << 31` printed 2147483648 here (node:
/// -2147483648) and `x <<= 40` printed 1099511627776 (node: 256).
#[test]
fn bitwise_operators_are_refused() {
    for op in ["&", "|", "^", "<<", ">>", ">>>"] {
        for source in [
            format!("let x = 9; let y = x {op} 2;"),
            format!("let x = 9; x {op}= 2;"),
        ] {
            let msg = loud(&source);
            assert!(msg.contains("bitwise"), "`{source}`: {msg}");
        }
    }
    let msg = loud("let x = ~5;");
    assert!(msg.contains("`~`"), "`~5`: {msg}");
}

// ── Callback array methods (CRUSH-zorro-20) ─────────────────────────────

/// Compile as the corpus harness and `crush-walk-run` do, and run on the
/// scheduler or the portable VM.
fn run_harness(source: &str, portable: bool) -> Result<String, String> {
    let casm = crush_frontend::compiler::Compiler::new()
        .compile(test_lower(source))
        .map_err(|e| e.to_string())?;
    let program = crush_lang_sdk::compile::casm_to_vm(&casm).map_err(|e| e.to_string())?;
    let quotas = crush_vm::Quotas {
        max_steps: 10_000_000,
        ..Default::default()
    };
    if portable {
        let mut vm = crush_vm::PortableVm::new(program);
        vm.set_quotas(quotas);
        vm.run()
    } else {
        crush_vm::run_with_caps(&program, &quotas, None)
    }
    .map(|r| r.output)
    .map_err(|e| e.to_string())
}

#[test]
fn test_boa_callback_methods_agree_on_the_portable_vm() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/node_corpus");
    for name in ["hof_basic", "hof_callbacks", "hof_sort", "hof_instances"] {
        let source = std::fs::read_to_string(dir.join(format!("{name}.js"))).unwrap();
        let expected = std::fs::read_to_string(dir.join(format!("{name}.out"))).unwrap();
        assert_eq!(run_harness(&source, true).unwrap(), expected, "{name}");
    }
}

#[test]
fn test_boa_callback_methods_emit_only_the_helpers_used() {
    let program = test_lower("console.log([1].map(x => x));");
    let mut helpers: Vec<&String> = program
        .functions
        .keys()
        .filter(|n| n.starts_with("__js_"))
        .collect();
    helpers.sort();
    assert_eq!(helpers.len(), 1, "{helpers:?}");
    assert!(helpers[0].starts_with("__js_map"), "{helpers:?}");
}

/// Everything JS would show as `undefined`, and every receiver or callback
/// JS throws a TypeError for, stops the program.
#[test]
fn test_boa_callback_methods_are_loud_not_wrong() {
    for (source, needle) in [
        ("console.log([1, 2].find(x => x > 5));", "without a match"),
        ("[1].map((x, i, all, more) => x);", "past the 3"),
        ("[1].reduce((s, x, i, all, more) => s, 0);", "past the 4"),
        ("[2, 1].sort((a, b, c) => 0);", "past the 2"),
        ("[].reduce((s, x) => s);", "Reduce of empty array"),
        ("const s = 'abc'; s.map(x => x);", "not an array"),
        ("const o = { a: 1 }; o.forEach(x => x);", "not an array"),
        ("const f = 3; [1].map(f);", "not callable"),
    ] {
        let err = run_harness(source, false).unwrap_err();
        assert!(err.contains(needle), "`{source}`: {err}");
    }
}

#[test]
fn test_boa_callback_method_refusals_at_walk_time() {
    for (source, needle) in [
        // `forEach` gives `undefined`.
        (
            "const r = [1].forEach(x => x);",
            "using the result of `.forEach()`",
        ),
        ("[1].map();", "0 argument(s)"),
        ("[1].map(x => x, 1);", "2 argument(s)"),
        // A Map or Set is an array at run time, so a `forEach` that could
        // reach one is refused.
        (
            "const m = new Map(); function f(c) { c.forEach(x => x); } f(m);",
            "may be a Map or Set",
        ),
    ] {
        let err = loud(source);
        assert!(err.contains(needle), "`{source}`: {err}");
    }
    // `sort()` without a comparator is the default order (`js.method`):
    // elements compare as strings.
    assert_eq!(
        run_js("const a = [10, 9, 1, 2]; console.log(a.sort(), [3, 1].sort((x, y) => x - y));"),
        "[ 1, 10, 2, 9 ] [ 1, 3 ]\n"
    );
    // A `const` array and a literal are arrays whatever else the file builds.
    assert_eq!(
        run_js(
            "const m = new Map(); m.set('k', 1); const xs = [1, 2]; const ys = xs.map(x => x + 1); let t = 0; xs.forEach(x => { t += x; }); ys.forEach(x => { t += x; }); [5].forEach(x => { t += x; }); console.log(t, m.get('k'));"
        ),
        "13 1\n"
    );
}

/// A class's own `map` is a member call, never the array helper.
#[test]
fn test_boa_class_method_named_like_a_callback_method() {
    let source = r#"
class Box {
  constructor(v) { this.v = v; }
  map(f) { return f(this.v); }
}
const b = new Box(4);
console.log(b.map(x => x + 1), new Box(6).map(x => x * 2));
"#;
    assert_eq!(run_js(source), "5 12\n");
}
