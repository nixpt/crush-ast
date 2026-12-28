//! What a raised exception carries. Expected text is CPython's.

fn run(source: &str) -> anyhow::Result<String> {
    let cast = crush_lang_python::python_to_cast(source)?;
    let casm = crush_frontend::compiler::Compiler::new()
        .compile(cast)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let vm = crush_lang_sdk::compile::casm_to_vm(&casm)?;
    Ok(crush_vm::run_with_caps(&vm, &crush_vm::Quotas::default(), None)?.output)
}

#[test]
fn printing_a_caught_exception_shows_its_message() {
    let out = run("\
try:
    raise ValueError('bad')
except ValueError as e:
    print('caught', e)
    print(e, end='!\\n')
try:
    raise ValueError()
except ValueError as e:
    print('[', e, ']', sep='')
try:
    raise TypeError(41 + 1)
except (TypeError, ValueError) as e:
    try:
        raise ValueError('inner')
    except ValueError as f:
        print(e, f)
e = 5
print(e)
")
    .unwrap();
    assert_eq!(out, "caught bad\nbad!\n[]\n42 inner\n5\n");
}

#[test]
fn a_raise_evaluates_its_argument_once() {
    let out = run("\
def text():
    print('once')
    return 'm'
try:
    raise ValueError(text())
except ValueError as e:
    print(e)
")
    .unwrap();
    assert_eq!(out, "once\nm\n");
}

/// Python prints `'k'` and `('a', 'b')` here.
#[test]
fn text_with_no_equal_is_refused() {
    for source in [
        "try:\n    raise KeyError('k')\nexcept KeyError as e:\n    print(e)\n",
        "try:\n    raise ValueError('a', 'b')\nexcept ValueError as e:\n    print(e)\n",
    ] {
        assert!(run(source).is_err(), "{source}");
    }
}
