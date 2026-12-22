//! #719: a name assigned inside `if` / `for` / `while` / `try` belongs to the
//! function (or module), so it is readable after the block on the CLI route.

use crush_lang_sdk::compile::{CompileOptions, compile_cast_program};

fn run_cli_route(source: &str) -> anyhow::Result<String> {
    let cast = crush_lang_python::python_to_cast(source)?;
    let cast = serde_json::from_str(&serde_json::to_string(&cast)?)?;
    let vm = compile_cast_program(cast, &CompileOptions::default())?;
    Ok(crush_vm::run_with_caps(&vm, &crush_vm::Quotas::default(), None)?.output)
}

fn assert_prints(source: &str, expected: &str) {
    match run_cli_route(source) {
        Ok(out) => assert_eq!(out, expected, "source:\n{source}"),
        Err(e) => panic!("{e:#}\nsource:\n{source}"),
    }
}

const BLOCKS: &[&str] = &[
    "if True:\n    y = 1\n",
    "if False:\n    pass\nelse:\n    y = 1\n",
    "for i in [1]:\n    y = i\n",
    "i = 0\nwhile i < 1:\n    y = 1\n    i = i + 1\n",
    "try:\n    y = 1\nexcept ValueError:\n    pass\n",
    "try:\n    raise ValueError(\"x\")\nexcept ValueError:\n    y = 1\n",
    "try:\n    pass\nfinally:\n    y = 1\n",
    "if True:\n    if True:\n        y = 1\n",
    "if True:\n    for i in [1]:\n        y = 1\n",
];

fn in_def(body: &str) -> String {
    let body: String = body.lines().map(|l| format!("    {l}\n")).collect();
    format!("def f():\n{body}f()\n")
}

#[test]
fn a_name_assigned_in_a_block_is_readable_after_it() {
    for block in BLOCKS {
        let source = format!("{block}print(y + 1)\n");
        assert_prints(&source, "2\n");
        assert_prints(&in_def(&source), "2\n");
    }
}

#[test]
fn a_for_target_is_readable_after_the_loop() {
    let source = "for i in [1, 2, 3]:\n    pass\nprint(i)\n";
    assert_prints(source, "3\n");
    assert_prints(&in_def(source), "3\n");
}

#[test]
fn the_value_can_be_used_as_what_it_is() {
    assert_prints(
        "if True:\n    n = 2\n    s = [1, 2]\n    ok = True\n\
         print(n > 1)\nprint(len(s))\nprint(s[1])\n\
         for v in s:\n    print(v)\n\
         if ok:\n    print(n * 3)\n",
        "True\n2\n2\n1\n2\n6\n",
    );
}

#[test]
fn a_block_can_read_what_an_earlier_iteration_assigned() {
    assert_prints(
        "for i in [1, 2, 3]:\n    if i > 1:\n        print(prev)\n    prev = i\n",
        "1\n2\n",
    );
}

#[test]
fn a_name_returned_from_a_def_keeps_its_value() {
    assert_prints(
        "def f(a):\n    if a:\n        r = 5\n    else:\n        r = 6\n    return r\n\
         print(f(True) + f(False))\n",
        "11\n",
    );
}

#[test]
fn a_parameter_assigned_in_a_block_keeps_its_argument() {
    assert_prints(
        "def f(a):\n    if False:\n        a = 0\n    return a\nprint(f(7))\n",
        "7\n",
    );
}

#[test]
fn a_nonlocal_assigned_in_a_block_writes_the_outer_name() {
    assert_prints(
        "def f():\n    n = 1\n    def g():\n        nonlocal n\n        if False:\n            n = 0\n        print(n)\n        if True:\n            n = 2\n    g()\n    print(n)\nf()\n",
        "1\n2\n",
    );
}

#[test]
fn a_nested_def_and_a_lambda_see_the_name() {
    assert_prints(
        "def f():\n    if True:\n        y = 1\n    def g():\n        return y\n    print(g())\nf()\n",
        "1\n",
    );
    assert_prints(
        "if True:\n    h = lambda x: x + 1\n    print(h(1))\nprint(h(2))\n",
        "2\n3\n",
    );
}

#[test]
fn a_name_that_is_never_assigned_is_still_undefined() {
    for source in [
        "if True:\n    y = 1\nprint(z)\n",
        "try:\n    raise ValueError(\"x\")\nexcept ValueError as e:\n    pass\nprint(e)\n",
        "def f():\n    if True:\n        y = 1\nf()\nprint(y)\n",
    ] {
        let err = run_cli_route(source).expect_err(source);
        assert!(err.to_string().contains("Undefined variable"), "{err}");
    }
}

/// The checker knows the name, so these compile; CPython raises `NameError`
/// when they run, and so must the VM.
#[test]
fn a_read_before_an_assignment_has_run_fails_instead_of_reading_as_none() {
    for source in [
        "if False:\n    y = 1\nprint(y)\n",
        "print(y)\nif True:\n    y = 1\n",
        "if True:\n    y += 1\nprint(y)\n",
        "for i in []:\n    pass\nprint(i)\n",
        "def f(a):\n    if a:\n        y = 1\n    return y\nprint(f(False))\n",
    ] {
        let cast = crush_lang_python::python_to_cast(source).unwrap();
        let vm = compile_cast_program(cast, &CompileOptions::default()).expect(source);
        let run = crush_vm::run_with_caps(&vm, &crush_vm::Quotas::default(), None);
        assert!(run.is_err(), "{source}: {:?}", run.map(|r| r.output));
    }
}

#[test]
fn a_read_written_before_its_assignment_works_once_it_has_run() {
    let source =
        "i = 0\nwhile i < 3:\n    if i > 0:\n        print(prev)\n    prev = i\n    i = i + 1\n";
    assert_prints(source, "0\n1\n");
    assert_prints(&in_def(source), "0\n1\n");
    let call = "for i in [0, 1]:\n    if i > 0:\n        print(g(i))\n    g = lambda x: x + 1\n";
    assert_prints(call, "2\n");
    assert_prints(&in_def(call), "2\n");
}
