//! The Java walker end to end: Java source to CAST to CVM1 stdout, the same
//! `compile_cast_program` path `crush-run` takes for a `.cast.json` file.

use crush_walker_core::{LanguageAdapter, TreeSitterFrontend};

fn walk_java(source: &str) -> anyhow::Result<crush_cast::Program> {
    let walker = crush_lang_java::JavaWalker {
        file_name: "T.java".to_string(),
    };
    TreeSitterFrontend::new(walker, "java", &["java"])
        .walk(source, "T.java")
        .map(|(_, program)| program)
}

fn run(program: crush_cast::Program) -> anyhow::Result<String> {
    let program = crush_lang_sdk::compile::compile_cast_program(program, &Default::default())?;
    let quotas = crush_vm::Quotas {
        max_steps: 10_000_000,
        ..Default::default()
    };
    Ok(crush_vm::run(&program, &quotas)?.output)
}

/// Run `body` as `main`, with `methods` beside it.
fn java(methods: &str, body: &str) -> String {
    let source =
        format!("class T {{ {methods} public static void main(String[] args) {{ {body} }} }}");
    run(walk_java(&source).unwrap()).unwrap()
}

#[test]
fn differential_java_and_go_print_the_same() {
    let fixtures = [
        (
            include_str!("fixtures/Fib.java"),
            include_str!("fixtures/fib.go"),
        ),
        (
            include_str!("fixtures/Primes.java"),
            include_str!("fixtures/primes.go"),
        ),
        (
            include_str!("fixtures/Arrays.java"),
            include_str!("fixtures/arrays.go"),
        ),
        (
            include_str!("fixtures/Mean.java"),
            include_str!("fixtures/mean.go"),
        ),
    ];
    for (java_source, go_source) in fixtures {
        let java_out = run(walk_java(java_source).unwrap()).unwrap();
        let (_, go) = crush_lang_go::GoAdapter.walk(go_source, "t.go").unwrap();
        assert!(!java_out.is_empty());
        assert_eq!(java_out, run(go).unwrap(), "{java_source}");
    }
}

#[test]
fn print_and_println_differ() {
    let out = java(
        "",
        r#"System.out.print("a"); System.out.print(1); System.out.println(); System.out.println("t\tx");"#,
    );
    assert_eq!(out, "a1\nt\tx\n");
}

#[test]
fn types_follow_java() {
    let out = java(
        "",
        "int max = 2147483647; max++; System.out.println(max); \
         System.out.println(100000 * 100000); System.out.println(100000L * 100000); \
         double d = 5; System.out.println(d / 2); System.out.println(7 / 2); \
         System.out.println(-7 % 3); System.out.println(1 + 2 + \"x\" + 1 + 2); \
         System.out.println(-2147483648);",
    );
    assert_eq!(
        out,
        "-2147483648\n1410065408\n10000000000\n2.5\n3\n-1\n3x12\n-2147483648\n"
    );
}

#[test]
fn array_elements() {
    let out = java(
        "static void bump(int[] a) { a[0] += 7; }",
        "int[] a = new int[3]; int[] b = a; bump(a); b[1]++; b[2] = a[0] * 2; \
         for (int x : b) { System.out.println(x); } System.out.println(a.length); \
         double[] d = {1, 2}; for (double x : d) { System.out.println(x); } \
         boolean[] f = new boolean[1]; System.out.println(f[0]); \
         int len = a.length; System.out.println(len);",
    );
    assert_eq!(out, "7\n1\n14\n3\n1.0\n2.0\nfalse\n3\n");
}

#[test]
fn control_flow_and_names() {
    let out = java(
        "static int len(int x) { if (x > 0) { return x; } else if (x < 0) { return -x; } else { return 0; } } \
         static void print() { System.out.println(\"p\"); }",
        "int print = len(-4); print(); System.out.println(T.len(print)); \
         for (int i = 0, j = 3; i < j; i++, j--) { System.out.println(i + \":\" + j); } \
         int i = 9; while (i > 7) i--; System.out.println(i);",
    );
    assert_eq!(out, "p\n4\n0:3\n1:2\n7\n");
}

#[test]
fn logic_short_circuits() {
    let out = java(
        "static boolean say() { System.out.println(\"said\"); return true; }",
        "boolean a = false && say(); boolean b = true || say(); System.out.println(a || !b);",
    );
    assert_eq!(out, "false\n");
}

#[test]
fn an_index_out_of_bounds_fails_on_read_and_write() {
    let array = "int[] a = {1, 2, 3}; int i = 0;";
    for (body, index) in [
        ("System.out.println(a[i - 1]);", -1),
        ("System.out.println(a[3]);", 3),
        ("a[i - 1] = 9;", -1),
        ("a[3] = 9;", 3),
        ("a[i - 3] += 1;", -3),
        ("a[i - 1]++;", -1),
    ] {
        let source =
            format!("class T {{ public static void main(String[] args) {{ {array} {body} }} }}");
        let error = run(walk_java(&source).unwrap()).unwrap_err().to_string();
        let expected = format!("Index {index} out of bounds for length 3");
        assert!(error.contains(&expected), "{body}: {error}");
    }
}

/// Java checks the bounds of `a[i] = v` after `v`, and of `a[i] += v` before:
/// here `v` fails with an index of its own, so the error says which came first.
#[test]
fn the_bounds_check_is_ordered_as_in_java() {
    for (body, index) in [("a[-1] = f(a);", 7), ("a[-1] += f(a);", -1)] {
        let source = format!(
            "class T {{ static int f(int[] b) {{ return b[7]; }} \
             public static void main(String[] args) {{ int[] a = new int[1]; {body} }} }}"
        );
        let error = run(walk_java(&source).unwrap()).unwrap_err().to_string();
        let expected = format!("Index {index} out of bounds");
        assert!(error.contains(&expected), "{body}: {error}");
    }
}

#[test]
fn increment_and_decrement_come_from_the_operator() {
    let out = java(
        "static int at(String s) { return 0; }",
        "int x = 5; x /* ++ */ --; System.out.println(x); \
         x /* -- */ ++; System.out.println(x); \
         int[] a = {5}; a[at(\"++\")]--; System.out.println(a[0]); \
         a[at(\"--\")]++; System.out.println(a[0]); \
         --x; ++x; ++x; System.out.println(x);",
    );
    assert_eq!(out, "4\n5\n4\n5\n6\n");
}

#[test]
fn null_strings_concatenate_as_java_does() {
    let out = java(
        "",
        "String[] s = new String[2]; System.out.println(s[0] + s[1]); \
         System.out.println(s[0] + 1); System.out.println(1 + s[0]); \
         System.out.println(\"a\" + s[0]); System.out.println(s[0]); \
         String t = s[0]; t += s[1]; System.out.println(t);",
    );
    assert_eq!(out, "nullnull\nnull1\n1null\nanull\nnull\nnullnull\n");
}

#[test]
fn a_callee_does_not_change_its_callers_locals() {
    let out = java(
        "static int f(int n) { int i = 100; int[] a = {n}; a[0] += i; return a[0]; }",
        "int[] a = {1, 2}; for (int i = 0; i < 2; i++) { a[i] = f(a[i]); System.out.println(i + \":\" + a[i]); }",
    );
    assert_eq!(out, "0:101\n1:102\n");
}

#[test]
fn assigning_a_final_local_is_an_error_with_a_line() {
    for (methods, body) in [
        ("", "final int x = 1;\n x = 2;"),
        ("", "final int x = 1;\n x += 2;"),
        ("", "final var x = 1;\n x++;"),
        ("", "for (final int x = 0; x < 2;\n x++) { }"),
        ("", "int[] a = {1}; for (final int x : a) {\n x = 2; }"),
        ("static void f(final int x) {\n x--; }", ""),
    ] {
        let source =
            format!("class T {{ {methods} static void main(String[] args) {{ {body} }} }}");
        let error = walk_java(&source).unwrap_err().to_string();
        assert!(error.contains("final `x`"), "{source}: {error}");
        assert!(error.contains("line 2"), "{source}: {error}");
    }
    // The elements of a `final` array are not final.
    let out = java(
        "",
        "final int[] a = {1}; a[0] = 2; a[0]++; System.out.println(a[0]);",
    );
    assert_eq!(out, "3\n");
}

#[test]
fn a_missing_class_or_main_names_a_line() {
    for (source, what) in [
        ("// empty\n", "no class"),
        ("\nclass T { }", "no `static void main"),
    ] {
        let error = walk_java(source).unwrap_err().to_string();
        assert!(error.contains(what), "{error}");
        assert!(error.contains("line "), "{error}");
    }
}

#[test]
fn outside_the_subset_is_a_loud_error_with_a_line() {
    for (body, what) in [
        ("switch (1) { }", "switch"),
        ("while (true) { break; }", "break_statement"),
        ("int x = 1; int y = x > 0 ? 1 : 2;", "ternary_expression"),
        ("char c = 'a';", "type `char`"),
        ("float f = 1;", "type `float`"),
        ("int x = 1.5;", "incompatible types"),
        ("int x = 1; x += 1.5;", "incompatible types"),
        ("int x;", "without a value"),
        ("var a = 1, b = 2;", "compound declaration"),
        ("String a = \"a\"; boolean b = a == a;", "`==` on String"),
        ("int x = Math.abs(1);", "Math.abs"),
        ("int[][] g = new int[2][2];", "int[][]"),
        ("int x = 1; int y = x++;", "update_expression"),
        ("Object o = null;", "type `Object`"),
        ("int x = 3000000000;", "too large"),
        ("if (1) { }", "not boolean"),
        ("y = 1;", "unknown variable"),
        ("args[0] = \"\";", "unknown variable"),
        ("int x = 1", "syntax error"),
    ] {
        let source = format!("class T {{\n static void main(String[] args) {{\n {body}\n }}\n}}\n");
        let error = walk_java(&source).unwrap_err().to_string();
        assert!(error.contains(what), "{body}: {error}");
        assert!(error.contains("line "), "{body}: {error}");
    }
}

#[test]
fn declarations_outside_the_subset_are_refused() {
    let main = "static void main(String[] args) {}";
    for source in [
        format!("import java.util.List; class T {{ {main} }}"),
        format!("class T {{ int f; {main} }}"),
        format!("class T {{ void f() {{}} {main} }}"),
        format!("class T extends U {{ {main} }}"),
        format!("class T {{ static int f() {{ }} {main} }}"),
        format!("class T {{ static void f(int a) {{}} static void f() {{}} {main} }}"),
        format!("class T {{ {main} }} class U {{ }}"),
        "class T { }".to_string(),
    ] {
        assert!(walk_java(&source).is_err(), "{source}");
    }
}
