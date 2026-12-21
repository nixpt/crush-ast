//! CRUSH-345 — map literals must be able to span lines. `{` … newline …
//! `key: value,` … `}` parses in every expression position, a trailing comma
//! before `}` is accepted (as in arrays), and the single-line form is
//! unchanged.

use crush_frontend::compile_crush_source;

#[test]
fn multiline_map_in_return_position() {
    // The ticket's repro, verbatim shape.
    let src = "fn f() {\n    return {\n        ok: true,\n        n: 1\n    }\n}\nfn main() { print(f().ok) }\n";
    let result = compile_crush_source(src);
    assert!(
        result.is_ok(),
        "a multi-line map in return position must parse, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn multiline_map_in_let_position() {
    let src = "fn main() {\n    let m = {\n        ok: true,\n        n: 1\n    }\n    print(m.n)\n}\n";
    let result = compile_crush_source(src);
    assert!(
        result.is_ok(),
        "a multi-line map in let position must parse, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn multiline_map_as_call_argument() {
    let src = "fn take(m) { return m.a }\nfn main() {\n    print(take({\n        a: 7,\n        b: 8\n    }))\n}\n";
    let result = compile_crush_source(src);
    assert!(
        result.is_ok(),
        "a multi-line map as a call argument must parse, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn multiline_maps_nested_in_a_multiline_array() {
    // The criterion's regression case: an array of maps, both spanning lines.
    let src = concat!(
        "fn main() {\n",
        "    let specs = [\n",
        "        {\n",
        "            name: \"a\",\n",
        "            n: 1\n",
        "        },\n",
        "        {\n",
        "            name: \"b\",\n",
        "            n: 2\n",
        "        }\n",
        "    ]\n",
        "    print(specs[1].name)\n",
        "}\n"
    );
    let result = compile_crush_source(src);
    assert!(
        result.is_ok(),
        "multi-line maps nested in a multi-line array must parse, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn trailing_comma_before_closing_brace_is_accepted() {
    let src = "fn main() {\n    let m = {\n        a: 1,\n        b: 2,\n    }\n    print(m.b)\n}\n";
    let result = compile_crush_source(src);
    assert!(
        result.is_ok(),
        "a trailing comma before }} must parse, as in arrays, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn single_line_map_is_unchanged() {
    let src = "fn f() {\n    return { ok: true, n: 1 }\n}\nfn main() { print(f().n) }\n";
    let result = compile_crush_source(src);
    assert!(
        result.is_ok(),
        "the single-line form must keep parsing, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn empty_map_spanning_lines_is_accepted() {
    let src = "fn main() {\n    let m = {\n    }\n    print(m)\n}\n";
    let result = compile_crush_source(src);
    assert!(
        result.is_ok(),
        "an empty map across lines must parse, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn multiline_array_of_scalars() {
    let src = "fn main() {\n    let a = [\n        1,\n        2\n    ]\n    print(a[1])\n}\n";
    let result = compile_crush_source(src);
    assert!(
        result.is_ok(),
        "a multi-line array must parse, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn multiline_array_trailing_comma() {
    let src = "fn main() {\n    let a = [\n        1,\n        2,\n    ]\n    print(a[1])\n}\n";
    let result = compile_crush_source(src);
    assert!(
        result.is_ok(),
        "a multi-line array with a trailing comma must parse, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}

#[test]
fn single_line_array_is_unchanged() {
    let src = "fn main() {\n    let a = [1, 2,]\n    print(a[1])\n}\n";
    let result = compile_crush_source(src);
    assert!(
        result.is_ok(),
        "the single-line array form must keep parsing, got: {:?}",
        result.err().map(|e| e.to_string())
    );
}
