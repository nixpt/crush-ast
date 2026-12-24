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
