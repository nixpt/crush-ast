//! CRUSH-191: functions with a builtin's name (`fn len`) across imports. A
//! bare call beside such a function in the entry file is an error
//! (`crush-frontend/tests/builtin_name_shadowing.rs`); a module's function has
//! a name of its own, and a module's call of the builtin is not the entry
//! file's business.

fn run_with_lib(lib: &str, main: &str) -> Result<String, String> {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("lib.crush"), lib).expect("write lib");
    let entry = dir.path().join("main.crush");
    std::fs::write(&entry, main).expect("write main");
    let program = crush_lang_sdk::compile::compile_crush_file(
        &entry,
        &Default::default(),
        &Default::default(),
    )
    .map_err(|e| e.to_string())?;
    crush_vm::run(&program, &crush_vm::Quotas::default())
        .map(|r| r.output)
        .map_err(|e| e.to_string())
}

#[test]
fn a_modules_function_is_called_by_its_qualified_and_its_bare_name() {
    let lib = "fn len(x) { return 77 }\nfn go(x) { return len(x) }\n";
    let out = run_with_lib(
        lib,
        "import lib\nprint(lib.len([1]))\nprint(lib.go([1]))\nprint(len([1]))\n",
    );
    assert_eq!(out.as_deref(), Ok("77\n77\n1\n"));
    let out = run_with_lib(lib, "import lib { len }\nprint(len([1]))\n");
    assert_eq!(out.as_deref(), Ok("77\n"));
}

/// The module's `len(xs)` used to be checked against the entry file's `fn len`:
/// "Function 'len' expects 2 arguments, found 1", in a file with no mistake.
#[test]
fn a_modules_builtin_call_is_not_the_entry_files_function() {
    let out = run_with_lib(
        "fn go(xs) {\n  let n = 0\n  for i in range(0, len(xs)) { n = n + arr_get(xs, i) }\n  print(n)\n  return n + len(xs)\n}\n",
        "import lib\nfn len(a, b) { return \"mine\" }\nfn range() { return 0 }\n\
         fn arr_get() { return 0 }\nfn print(a, b) { return 0 }\nlet r = lib.go([4, 5])\n\
         let show = print\nio.print(r)\n",
    );
    assert_eq!(out.as_deref(), Ok("9\n11\n"));
}

#[test]
fn a_modules_parallel_map_is_not_the_entry_files_function() {
    let out = run_with_lib(
        "fn go(xs) { return parallel_map(xs, |x| x * 2) }\n",
        "import lib\nfn parallel_map(xs, f) { return \"mine\" }\nprint(lib.go([1, 2]))\n\
         print(parallel_map([1], 0))\n",
    );
    assert_eq!(out.as_deref(), Ok("[2, 4]\nmine\n"));
}

#[test]
fn a_modules_builtin_value_is_not_the_entry_files_function() {
    let err = run_with_lib(
        "fn go(xs) {\n  let f = len\n  return f(xs)\n}\n",
        "import lib\nfn len(x) { return 9 }\nprint(lib.go([1]))\n",
    )
    .unwrap_err();
    assert!(
        err.contains("`len` is a built-in, not a function value"),
        "{err}"
    );
}

#[test]
fn a_call_in_the_entry_file_is_refused_with_an_import_too() {
    let err = run_with_lib(
        "fn go(xs) { return len(xs) }\n",
        "import lib\nfn len(x) { return 9 }\nprint(lib.go([1]))\nprint(len([1]))\n",
    )
    .unwrap_err();
    assert!(
        err.contains("line 4, column 7") && err.contains("`len` is a builtin"),
        "{err}"
    );
}
