use crush_lang_rust::{RustFrontend, rust_to_cast};
use crush_walker_core_no_tree_sitter::Frontend;

fn test_analyze(source: &str) -> crush_walker_core_no_tree_sitter::FeatureReport {
    let frontend = RustFrontend;
    let ast = frontend.parse(source).unwrap();
    frontend.analyze(&ast).unwrap()
}

/// xps-12 review matrix, final row: the serialized CAST carries no unresolved
/// private walker helpers. Every compiler-intrinsic *call* left in it must be
/// one the shared contract knows; lowering must not leave a synthetic let,
/// return or value helper behind.
///
/// `__crush_rust_binding_N` names are not helpers: they are the xps-6 binding
/// identities (each Var carries its `rust_binding` metadata), so they may name
/// storage but must never be called.
#[test]
fn serialized_cast_has_no_unresolved_private_walker_helpers() {
    let cast = rust_to_cast(
        r#"
fn main() {
    let mut sum = 0;
    for i in 0..4 {
        sum = sum + i;
    }
    let add = |x: i32| x + 1;
    let y = if sum > 0 { add(sum) } else { 0 };
    println(y);
    let z = { sum };
    println(z);
}
"#,
    )
    .expect("lowers to CAST");
    let json = serde_json::to_value(&cast).expect("serializes");

    /// Every call target the CAST carries, with whether the walker marked it as
    /// a call to a source binding (a closure held in a variable).
    fn helper_calls(value: &serde_json::Value, out: &mut Vec<(String, bool)>) {
        match value {
            serde_json::Value::Object(map) => {
                if let Some(f) = map
                    .get("function")
                    .and_then(|v| v.as_str())
                    .filter(|f| f.starts_with("__crush_"))
                {
                    let source_call = map
                        .get("meta")
                        .and_then(|m| m.get("rust_source_call"))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    out.push((f.to_string(), source_call));
                }
                for inner in map.values() {
                    helper_calls(inner, out);
                }
            }
            serde_json::Value::Array(items) => {
                for inner in items {
                    helper_calls(inner, out);
                }
            }
            _ => {}
        }
    }

    let mut called: Vec<(String, bool)> = Vec::new();
    helper_calls(&json, &mut called);
    let sanctioned = [
        "__crush_assign__",
        "__crush_ternary__",
        "__crush_rust_int_cast__",
    ];
    assert!(
        called.iter().any(|(c, _)| c == "__crush_assign__")
            && called.iter().any(|(c, _)| c == "__crush_ternary__"),
        "the fixture must lower through the assignment and ternary helpers: {called:?}"
    );
    for (name, source_call) in &called {
        // Sanctioned intrinsics, or a source-level call to a closure that
        // lives in a binding identity (xps-6): those are variables, not
        // helpers, and the walker marks them as source calls.
        let closure_call = *source_call && name.starts_with("__crush_rust_binding_");
        assert!(
            sanctioned.contains(&name.as_str()) || closure_call,
            "unresolved private helper call {name} (source call: {source_call}) in the serialized CAST"
        );
    }
    assert!(
        called
            .iter()
            .any(|(name, source_call)| *source_call && name.starts_with("__crush_rust_binding_")),
        "the fixture's closure call must go through its binding identity: {called:?}"
    );

    let text = json.to_string();
    for marker in ["__crush_let__", "__crush_return__", "__crush_value_"] {
        assert!(
            !text.contains(marker),
            "{marker} survived lowering into CAST"
        );
    }
}

#[test]
fn test_rust_frontend_detects_functions() {
    let report = test_analyze("fn hello() { println!(\"world\"); }");
    assert!(report.uses_functions);
    assert_eq!(report.estimated_complexity, 1);
}

#[test]
fn test_rust_frontend_detects_classes() {
    let report = test_analyze("struct Point { x: i32, y: i32 }");
    assert!(report.uses_classes);
    assert!(!report.uses_functions);
}

#[test]
fn test_rust_frontend_detects_imports() {
    let report = test_analyze("use std::io;");
    assert!(!report.uses_imports.is_empty());
}

#[test]
fn test_rust_frontend_detects_ffi() {
    let report = test_analyze("extern \"C\" { fn abs(x: i32) -> i32; }");
    assert!(report.uses_ffi);
}

#[test]
fn test_rust_frontend_pipeline_run() {
    let source = "fn main() { let x = 42; println!(\"value: {}\", x); }";
    let frontend = RustFrontend;
    let (report, program) =
        crush_walker_core_no_tree_sitter::frontend_pipeline(&frontend, source).unwrap();
    assert!(report.uses_functions);
    assert!(program.functions.contains_key("main"));
}

// A destructuring closure parameter used to become a placeholder `_param`, so
// the body's names were free variables (captured from an enclosing scope if
// one had them: silently wrong). It is refused until destructuring exists.
#[test]
fn destructuring_closure_parameters_fail_loudly() {
    let err = crush_lang_rust::rust_to_cast(
        "fn main() { let f = |(a, b): (i32, i32)| a + b; println!(\"{}\", f((1, 2))); }",
    )
    .expect_err("must not lower");
    assert!(format!("{err:#}").contains("destructuring"), "{err:#}");
}
