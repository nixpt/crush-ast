//! #713: a comprehension's hoisted statements must not put the assigned name
//! in a block the semantic checker `crush-run` uses would scope away.

use crush_lang_sdk::compile::{CompileOptions, compile_cast_program};

/// What `crush-run run x.cast.json` does with the walker's output, including
/// the trip through JSON.
fn run_cast_route(source: &str) -> anyhow::Result<String> {
    let cast = crush_lang_python::python_to_cast(source)?;
    let cast = serde_json::from_str(&serde_json::to_string(&cast)?)?;
    let vm = compile_cast_program(cast, &CompileOptions::default())?;
    Ok(crush_vm::run_with_caps(&vm, &crush_vm::Quotas::default(), None)?.output)
}

fn assert_prints(source: &str, expected: &str) {
    match run_cast_route(source) {
        Ok(out) => assert_eq!(out, expected, "source:\n{source}"),
        Err(e) => panic!("{e:#}\nsource:\n{source}"),
    }
}

#[test]
fn list_comprehension_target_is_readable_at_top_level() {
    assert_prints("s = [1, 2]\nt = [x for x in s]\nprint(t)\n", "[1, 2]\n");
}

#[test]
fn list_comprehension_target_is_readable_in_a_def() {
    assert_prints(
        "def f():\n    t = [x for x in [1, 2]]\n    print(t)\nf()\n",
        "[1, 2]\n",
    );
}

#[test]
fn set_comprehension_target_is_readable() {
    assert_prints("t = {x for x in [1, 2]}\nprint(t)\n", "[1, 2]\n");
}

#[test]
fn comprehension_as_call_argument_keeps_the_target_readable() {
    assert_prints("n = len([x for x in [1, 2, 3]])\nprint(n)\n", "3\n");
}

#[test]
fn target_is_readable_later_in_the_same_nested_block() {
    for source in [
        "if True:\n    t = [x for x in [1, 2]]\n    print(t)\n",
        "for i in [0]:\n    t = [x for x in [1, 2]]\n    print(t)\n",
        "i = 0\nwhile i < 1:\n    t = [x for x in [1, 2]]\n    print(t)\n    i = i + 1\n",
        "try:\n    t = [x for x in [1, 2]]\n    print(t)\nexcept ValueError:\n    pass\n",
        "try:\n    pass\nfinally:\n    t = [x for x in [1, 2]]\n    print(t)\n",
    ] {
        assert_prints(source, "[1, 2]\n");
    }
}
