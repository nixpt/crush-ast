//! crush-ast#630: a name in a pure stdlib module that the stdlib does not
//! provide is a compile error with a did-you-mean, while a real host
//! capability (`fs.`, `time.`, `net.`, `env.`, `io.`, `sys.`, a plugin export)
//! keeps compiling to a capability call — the shape whose run-time message is
//! `not available in this host: <name>`.

use crush_frontend::compile_crush_source;

fn error_of(source: &str) -> String {
    match compile_crush_source(source) {
        Ok(_) => panic!("expected a compile error for:\n{source}"),
        Err(err) => err.to_string(),
    }
}

fn program_of(source: &str) -> casm::Program {
    compile_crush_source(source).unwrap_or_else(|err| panic!("{source}\ncompiled to: {err}"))
}

#[test]
fn unknown_stdlib_function_is_a_compile_error_with_a_suggestion() {
    let text = error_of("fn main() {\n    print(str.slice(\"abc\", 0, 1))\n}\n");
    assert_eq!(
        text,
        "unknown function `str.slice`; did you mean `str.substring`?"
    );

    let text = error_of("fn main() {\n    print(collections.has_key({\"a\": 1}, \"a\"))\n}\n");
    assert_eq!(
        text,
        "unknown function `collections.has_key`; did you mean `has_key(map, key)`?"
    );
}

#[test]
fn an_unknown_stdlib_function_with_no_neighbour_still_fails() {
    let text = error_of("fn main() {\n    print(math.frobnicate(1))\n}\n");
    assert_eq!(text, "unknown function `math.frobnicate`");
}

#[test]
fn real_capabilities_keep_their_capability_call() {
    for (name, call) in [
        ("fs.cat", "fs.cat(\"a.txt\")"),
        ("time.now", "time.now()"),
        ("net.fetch", "net.fetch(\"http://example.invalid\")"),
        ("env.get", "env.get(\"PATH\")"),
        ("message_bus.publish", "message_bus.publish(\"topic\", 1)"),
        // `io.` and `sys.` are extended by other hosts in the fleet.
        ("sys.hostname", "sys.hostname()"),
        ("io.input", "io.input(\"name? \")"),
    ] {
        let source = format!("fn main() {{\n    print({call})\n}}\n");
        let program = program_of(&source);
        assert!(
            program.manifest.permissions.contains(&name.to_string()),
            "{name} should still be a capability, got {:?}",
            program.manifest.permissions
        );
    }
}

#[test]
fn a_declared_capability_is_left_to_the_host() {
    // A plugin or a newer stdlib can extend a stdlib-looking namespace; the
    // author says so in the manifest, so the checker must not second-guess it.
    let source = "@capabilities [str.squeeze]\n\nfn main() {\n    print(str.squeeze(\"abc\"))\n}\n";
    let program = program_of(source);
    assert!(
        program
            .manifest
            .permissions
            .contains(&"str.squeeze".to_string()),
        "got {:?}",
        program.manifest.permissions
    );
}

#[test]
fn known_stdlib_functions_still_compile() {
    for call in [
        "str.substring(\"abc\", 0, 2)",
        "str.starts_with(\"abc\", \"a\")",
        "collections.keys({\"a\": 1})",
        "math.round(1.5)",
        "conv.to_str(1)",
        "json.stringify_pretty(1)",
        // Added to the runtime after the table was first written (0.14/0.15).
        "str.byte_len(\"abc\")",
        "math.trunc(1.5)",
        "math.log10(100)",
        "math.log(2)",
        "math.exp(1)",
        "math.atan2(1, 2)",
        "math.is_nan(1.5)",
        "math.is_inf(1.5)",
    ] {
        let source = format!("fn main() {{\n    print({call})\n}}\n");
        program_of(&source);
    }
}
