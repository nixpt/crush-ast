//! The Kotlin walker end to end: Kotlin source to CAST to CVM1 stdout, the same
//! `compile_cast_program` path `crush-run` takes for a `.cast.json` file.

use crush_walker_core::{LanguageAdapter, TreeSitterFrontend};

fn walk_kotlin(source: &str) -> anyhow::Result<crush_cast::Program> {
    let walker = crush_lang_kotlin::KotlinWalker {
        file_name: "T.kt".to_string(),
    };
    TreeSitterFrontend::new(walker, "kotlin", &["kt"])
        .walk(source, "T.kt")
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

fn source(functions: &str, body: &str) -> String {
    format!("{functions}\nfun main() {{\n{body}\n}}\n")
}

/// Run `body` as `main`, with `functions` beside it.
#[track_caller]
fn kotlin(functions: &str, body: &str) -> String {
    let source = source(functions, body);
    let program = walk_kotlin(&source).unwrap_or_else(|e| panic!("{e}\n{source}"));
    run(program).unwrap_or_else(|e| panic!("{e}\n{source}"))
}

#[test]
fn differential_kotlin_and_java_print_the_same() {
    let fixtures = [
        (
            include_str!("fixtures/fib.kt"),
            include_str!("fixtures/Fib.java"),
        ),
        (
            include_str!("fixtures/primes.kt"),
            include_str!("fixtures/Primes.java"),
        ),
        (
            include_str!("fixtures/arrays.kt"),
            include_str!("fixtures/Arrays.java"),
        ),
        (
            include_str!("fixtures/mean.kt"),
            include_str!("fixtures/Mean.java"),
        ),
        (
            include_str!("fixtures/grades.kt"),
            include_str!("fixtures/Grades.java"),
        ),
    ];
    for (kotlin_source, java_source) in fixtures {
        let kotlin_out = run(walk_kotlin(kotlin_source).unwrap()).unwrap();
        let walker = crush_lang_java::JavaWalker {
            file_name: "T.java".to_string(),
        };
        let (_, java) = TreeSitterFrontend::new(walker, "java", &["java"])
            .walk(java_source, "T.java")
            .unwrap();
        assert!(!kotlin_out.is_empty());
        assert_eq!(kotlin_out, run(java).unwrap(), "{kotlin_source}");
    }
}

#[test]
fn package_and_top_level_functions() {
    let program = walk_kotlin(
        "package a.b\n// c\nfun main() { println(len(2)) }\nprivate fun len(x: Int): Int { return x }\n",
    )
    .unwrap();
    assert_eq!(run(program).unwrap(), "2\n");
}

#[test]
fn val_var_and_types() {
    let out = kotlin(
        "",
        "val a: Int = 1; var b = 2L; val c: Double = 1.5; val d: Boolean = true\n\
         val e: String = \"s\"; val f: Long = 5; val g: Long = -5; val h = 3000000000\n\
         b += a; b = 7\n\
         println(a); println(b); println(c); println(d); println(e)\n\
         println(f + g); println(h); println(1_000L * 1_000)",
    );
    assert_eq!(out, "1\n7\n1.5\ntrue\ns\n0\n3000000000\n1000000\n");
}

#[test]
fn int_wraps_and_long_does_not() {
    let out = kotlin(
        "",
        "var max = 2147483647; max++; println(max); max--; println(max)\n\
         println(100000 * 100000); println(100000L * 100000); println(-2147483648)\n\
         var m = -2147483648; println(-m); println(m / -1)\n\
         val a = intArrayOf(2147483647); a[0] += 1; a[0]++; println(a[0])",
    );
    assert_eq!(
        out,
        "-2147483648\n2147483647\n1410065408\n10000000000\n-2147483648\n-2147483648\n-2147483648\n-2147483647\n"
    );
    let source = source("", "var x = 9223372036854775807L; x += 1; println(x)");
    assert!(run(walk_kotlin(&source).unwrap()).is_err());
}

#[test]
fn arithmetic_comparison_and_logic() {
    let out = kotlin(
        "fun say(): Boolean { println(\"said\"); return true }",
        "println(7 / 2); println(-7 % 3); println(7.0 / 2); println(1 + 2 * 3 - 4)\n\
         println(1 < 2 && 2 <= 2); println(3 > 4 || 4 >= 5); println(!(1 == 2))\n\
         println(\"a\" == \"a\"); println(\"a\" != \"b\")\n\
         val a = false && say(); val b = true || say(); println(a || !b)\n\
         println(\"x\" + 1 + 2)",
    );
    assert_eq!(
        out,
        "3\n-1\n3.5\n3\ntrue\nfalse\ntrue\ntrue\ntrue\nfalse\nx12\n"
    );
}

#[test]
fn prefix_operators_bind_looser_than_postfix() {
    let out = kotlin(
        "fun yes(): Boolean = true",
        "val a = intArrayOf(5, 6); val f = booleanArrayOf(false)\n\
         println(-a[0]); println(- -a[1]); println(!f[0]); println(!yes())\n\
         println(-a.size); println(!yes() || !f[0]); println(-a.size.toLong())\n\
         println(+a[0] * -a[1])",
    );
    assert_eq!(out, "-5\n6\ntrue\nfalse\n-2\ntrue\n-2\n-30\n");
}

#[test]
fn if_statement_and_while() {
    let out = kotlin(
        "fun sign(x: Int): Int { if (x > 0) return 1 else if (x < 0) { return -1 } else { return 0 } }",
        "println(sign(5)); println(sign(-5)); println(sign(0))\n\
         var i = 3; while (i > 0) i--\n\
         while (i < 2) { i += 1 }\n\
         if (i == 2) println(\"two\")\n\
         if (i != 2) println(\"no\")\n\
         else println(\"yes\")",
    );
    assert_eq!(out, "1\n-1\n0\ntwo\nyes\n");
}

#[test]
fn if_expression() {
    let out = kotlin(
        "fun t(n: Int): Int { println(\"t$n\"); return n }\n\
         fun pick(x: Int) = if (x > 0) { println(\"p\"); x } else -x",
        "val c = true\n\
         println(if (c) 1 else 2)\n\
         println(t(1) + if (c) t(2) else t(3))\n\
         var x = 10; println(x + if (c) { x = 100; 1 } else 2); println(x)\n\
         x += if (c) { x = 0; 5 } else 0; println(x)\n\
         val a = intArrayOf(1, 2); a[if (c) 1 else 0] += if (c) 40 else 0; println(a[1])\n\
         println(false && if (c) t(9) > 0 else false)\n\
         println(true || if (c) t(9) > 0 else false)\n\
         println(true && if (c) t(8) > 0 else false)\n\
         var n = 0; while (n < if (c) 2 else 0) n++; println(n)\n\
         val l: Long = if (c) 1 else 2; println(l + 3000000000)\n\
         println(\"r=${if (c) \"y\" else \"n\"}\"); println(pick(-4)); println(pick(4))",
    );
    assert_eq!(
        out,
        "1\nt1\nt2\n3\n11\n100\n105\n42\nfalse\ntrue\nt8\ntrue\n2\n3000000001\nr=y\n4\np\n4\n"
    );
}

#[test]
fn for_ranges() {
    let out = kotlin(
        "fun first(n: Int): Int { for (i in 0..n) { if (i * i > n) return i }\nreturn -1 }",
        "for (i in 1..3) print(i); println()\n\
         for (i in 0 until 3) print(i); println()\n\
         for (i in 0..<3) print(i); println()\n\
         for (i in 3 downTo 1) print(i); println()\n\
         for (i in 1..0) print(i); for (i in 0 until 0) print(i); for (i in 0 downTo 1) print(i)\n\
         for (i in 2147483646..2147483647) println(i)\n\
         for (i in -2147483647 downTo -2147483648) println(i)\n\
         for (i: Long in 9223372036854775806L..9223372036854775807L) println(i)\n\
         var n = 2; for (i in 0..n) n = 9; println(n)\n\
         val a = intArrayOf(1, 2); for (i in 0..a.size - 1) print(a[i]); println()\n\
         for (i in 0 until a.size) for (j in i until a.size) print(\"$i$j \"); println()\n\
         println(first(10))",
    );
    assert_eq!(
        out,
        "123\n012\n012\n321\n2147483646\n2147483647\n-2147483647\n-2147483648\n\
         9223372036854775806\n9223372036854775807\n9\n12\n00 01 11 \n4\n"
    );
}

#[test]
fn arrays() {
    let out = kotlin(
        "fun bump(a: IntArray) { a[0] += 7 }\nfun total(a: Array<Long>): Long { var t = 0L; for (x in a) t += x; return t }",
        "val a = IntArray(3); val b = a; bump(a); b[1]++; b[2] = a[0] * 2\n\
         for (x in b) println(x); println(a.size)\n\
         val d = doubleArrayOf(1.0, 2.5); println(d[1]); println(DoubleArray(1)[0])\n\
         val s = arrayOf(\"x\", \"y\"); println(s[1]); println(BooleanArray(1)[0])\n\
         val l: Array<Long> = arrayOf(1, 2); println(total(l)); println(total(arrayOf(3, 4)))\n\
         val e: IntArray = intArrayOf(); println(e.size); println(longArrayOf(4)[0])\n\
         val len = a.size; println(len)",
    );
    assert_eq!(out, "7\n1\n14\n3\n2.5\n0.0\ny\nfalse\n3\n7\n0\n4\n3\n");
    let source = source("", "val a = IntArray(-1)");
    let error = run(walk_kotlin(&source).unwrap()).unwrap_err().to_string();
    assert!(error.contains("NegativeArraySizeException"), "{error}");
}

#[test]
fn functions_and_returns() {
    let out = kotlin(
        "fun sq(x: Long) = x * x\n\
         fun twice(x: Int) = later(x) + later(x)\n\
         fun later(x: Int) = x + 1\n\
         fun down(n: Int): Int = if (n == 0) 0 else down(n - 1)\n\
         fun hello() { println(\"hello\"); return }\n\
         fun again() = hello()\n\
         fun print2(s: String): Unit = println(s + s)",
        "println(sq(3)); println(twice(1)); println(down(3)); again(); print2(\"a\")",
    );
    assert_eq!(out, "9\n4\n0\nhello\naa\n");
}

#[test]
fn string_templates_and_print() {
    let out = kotlin(
        "fun f(n: Int): String = \"<$n>\"",
        "val x = 1; val name_2 = \"n\"\n\
         println(\"$x ${x + 2}\")\n\
         println(\"$x$x-$name_2.size ${f(x)}${f(2)}\")\n\
         println(\"\\$x $ $1 $$x \\\"q\\\" \\t. \\u0041 // no /* no */\")\n\
         println(\"${x}\"); println(\"\"); println(); print(\"a\"); print(1); print(2.0); println(false)\n\
         println(\"é $x é ${\"in$x\"}\")",
    );
    assert_eq!(
        out,
        "1 3\n11-n.size <1><2>\n$x $ $1 $1 \"q\" \t. A // no /* no */\n1\n\n\na12.0false\né 1 é in1\n"
    );
}

#[test]
fn conversions_are_explicit() {
    let out = kotlin(
        "",
        "val i = 3; val l: Long = i.toLong(); println(l + 3000000000)\n\
         println(i.toDouble() / 2); println(l.toDouble()); println(1 + 2.5)",
    );
    assert_eq!(out, "3000000003\n1.5\n3.0\n3.5\n");
}

#[test]
fn run_time_strings_and_reused_names() {
    let out = kotlin(
        "fun f(print: Int, len: Int): Int = print + len",
        "var a = \"x\"; a += 1; val b = \"x\" + 1\n\
         println(a == b); println(a != b); println(\"d=\" + 1.5 + true + 2L)\n\
         if (a == b) { val t = 1; println(t) }\n\
         if (a == b) { val t = \"s\"; println(t + t) }\n\
         for (io in 1..1) { val array = io + 1; println(f(array, io)) }",
    );
    assert_eq!(out, "true\nfalse\nd=1.5true2\n1\nss\n3\n");
}

/// Kotlin reads a leading `-` as a new expression; the grammar joins it to the
/// line above, which would change the result without a word.
#[test]
fn an_operator_starting_a_line() {
    for op in ["-", "+", "*", "<", "=="] {
        let source = source("", &format!("val a = 5\nval x = a\n {op} 1"));
        let error = walk_kotlin(&source).unwrap_err().to_string();
        assert!(error.contains("at the start of a line"), "{op}: {error}");
    }
    let source = source("", "var a = 5\na\n += 1");
    assert!(walk_kotlin(&source).is_err());
    let out = kotlin(
        "",
        "val a = 5\nval x = (a\n - 1)\nval y = a -\n 1\nprintln(x + y)\n\
         println(a > 0\n && a < 9\n || false)\nif (a\n > 1) println(a\n - 2)\n\
         println(\"${a\n + 1}\")",
    );
    assert_eq!(out, "8\ntrue\n3\n6\n");
}

#[test]
fn an_index_out_of_bounds_fails_on_read_and_write() {
    let array = "val a = intArrayOf(1, 2, 3); val i = 0";
    for (body, index) in [
        ("println(a[i - 1])", -1),
        ("println(a[3])", 3),
        ("a[i - 1] = 9", -1),
        ("a[3] = 9", 3),
        ("a[i - 3] += 1", -3),
        ("a[i - 1]++", -1),
    ] {
        let source = source("", &format!("{array}\n{body}"));
        let error = run(walk_kotlin(&source).unwrap()).unwrap_err().to_string();
        let expected = format!("Index {index} out of bounds for length 3");
        assert!(error.contains(&expected), "{body}: {error}");
    }
}

/// The bounds of `a[i] = v` are checked after `v`, and of `a[i] += v` before:
/// here `v` fails with an index of its own, so the error says which came first.
#[test]
fn the_bounds_check_is_ordered_as_in_kotlin() {
    for (body, index) in [("a[-1] = f(a)", 7), ("a[-1] += f(a)", -1)] {
        let source = source(
            "fun f(b: IntArray): Int = b[7]",
            &format!("val a = IntArray(1)\n{body}"),
        );
        let error = run(walk_kotlin(&source).unwrap()).unwrap_err().to_string();
        let expected = format!("Index {index} out of bounds");
        assert!(error.contains(&expected), "{body}: {error}");
    }
}

#[test]
fn increment_and_decrement_come_from_the_operator() {
    let out = kotlin(
        "fun at(s: String): Int = 0",
        "var x = 5; x /* ++ */ --; println(x); x /* -- */ ++; println(x)\n\
         val a = intArrayOf(5); a[at(\"++\")]--; println(a[0]); a[at(\"--\")]++; println(a[0])",
    );
    assert_eq!(out, "4\n5\n4\n5\n");
}

#[test]
fn outside_the_subset_is_a_loud_error_with_a_line() {
    for (body, what) in [
        ("when (1) { else -> println() }", "`when`"),
        ("while (true) { break }", "`break`"),
        ("while (true) { continue }", "`continue`"),
        ("do { } while (false)", "`do`/`while`"),
        ("val x = 1; val y = x ?: 2", "`?:`"),
        ("val x = null", "`null`"),
        ("val x: Int? = 1", "nullable type"),
        ("val s = \"a\"; println(s?.length)", "`?.`"),
        ("val s = \"a\"; println(s.length)", "`.length`"),
        ("val x = 1; val y = x!!", "`!!`"),
        ("val c = 'a'", "`Char`"),
        ("val f = 1.5f", "`Float`"),
        ("val f: Float = 1.0", "type `Float`"),
        ("val x = 0x10", "`0x10`"),
        ("val x = 1u", "`1u`"),
        ("val x: Int = 3000000000", "incompatible types"),
        ("val x = 99999999999999999999", "too large"),
        ("val d: Double = 5", "incompatible types"),
        ("val i = 1; val l: Long = i", "incompatible types"),
        ("var i = 1; i += 1.5", "incompatible types"),
        ("var i = 1; i += 1L", "incompatible types"),
        ("val l = 1L; println(l == 1)", "`==` on Long and Int"),
        ("println(1 + \"a\")", "`+` on Int and String"),
        ("println(\"a\" === \"a\")", "`===`"),
        ("val x = 1; x = 2", "cannot be reassigned"),
        ("val x = 1; x++", "cannot be reassigned"),
        ("for (i in 0..1) i = 2", "cannot be reassigned"),
        ("var x = 1; val y = x++", "`++` used as a value"),
        ("val a = intArrayOf(1); ++a[0]", "`++`"),
        ("var x: Int", "without a value"),
        ("val x = 1; if (x == 1) { val x = 2 }", "shadowing"),
        ("val (a, b) = 1", "destructuring"),
        ("val x = run { 1 }", "a lambda"),
        ("val x = { 1 }", "lambda"),
        ("val x = listOf(1)", "calling `listOf`"),
        ("val x = arrayOf<Int>(1)", "kotlin"),
        ("val x = arrayOf()", "element type is unknown"),
        ("val x = arrayOf(1, 2L)", "incompatible types"),
        ("val x = IntArray(2) { it }", "lambda"),
        ("val x = maxOf(a = 1, b = 2)", "named or spread"),
        ("val x = 1.toString()", "`.toString`"),
        ("val x = Int.MAX_VALUE", "unknown variable `Int`"),
        ("val a = intArrayOf(1); println(a)", "printing IntArray"),
        (
            "val a = intArrayOf(1); println(\"$a\")",
            "template of IntArray",
        ),
        ("val a = intArrayOf(1); println(a == a)", "`==` on IntArray"),
        ("val a: IntArray = arrayOf(1)", "incompatible types"),
        ("val a = intArrayOf(1)\nval x = a\n[0]", "`[` on a new line"),
        ("for (i in 0 until 4 step 2) {}", "`step`"),
        ("for (c in \"ab\") {}", "`for` over String"),
        ("for (i in 0.0..1.0) {}", "a range of Double"),
        ("val r = 0..1", "a range outside `for`"),
        ("println(1 in 0..1)", "`in`"),
        ("val x = 1 as Long", "`as`"),
        ("try { } finally { }", "`try`"),
        ("throw 1", "`throw`"),
        ("return 1", "`return` with a value"),
        ("loop@ for (i in 0..1) {}", "label"),
        ("{ println(1) }", "a lambda"),
        ("if (true) println(1)\n{ println(2) }", "a lambda"),
        ("fun g() {}", "local function"),
        ("class A", "class"),
        ("1 + 1", "unused"),
        ("val x = if (true) 1", "both branches"),
        (
            "val x = if (true) 1 else \"a\"",
            "branches of Int and String",
        ),
        ("val x = if (true) { } else 2", "without a value"),
        ("val x = if (true) 1 else return", "return_expression"),
        ("if (1) { }", "not Boolean"),
        ("y = 1", "unknown variable"),
        ("println(\"$nope\")", "unknown variable"),
        ("val x = main()", "calling `main`"),
        ("val x = println()", "Unit"),
        ("val x = \"\"\"raw\"\"\"", "raw string"),
        ("val `a b` = 1", "the name"),
        ("val __x = 1", "`__`"),
        ("val x = 1 val y = 2", "syntax error"),
        ("val x = ", "syntax error"),
    ] {
        let source = source("", body);
        let error = match walk_kotlin(&source) {
            Ok(_) => panic!("accepted: {body}"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains(what), "{body}: {error}");
        assert!(error.contains("line "), "{body}: {error}");
    }
}

#[test]
fn declarations_outside_the_subset_are_refused() {
    for (declaration, what) in [
        ("import a.b.C", "`import`"),
        ("val top = 1", "top-level property"),
        ("class U", "class"),
        ("data class P(val x: Int)", "class"),
        ("object O", "`object`"),
        ("typealias N = Int", "`typealias`"),
        ("fun <T> g(x: T) {}", "generic"),
        ("fun Int.g() = 1", "extension"),
        ("fun g(a: Int = 1) {}", "default argument"),
        ("fun g(vararg a: Int) {}", "`vararg`"),
        ("suspend fun g() {}", "`suspend`"),
        ("inline fun g() {}", "`inline`"),
        ("@A fun g() {}", "`@A`"),
        ("fun g(): Int { }", "missing return"),
        ("fun g(): Int { return }", "without a value"),
        ("fun g(n: Int) = g(n)", "needs a return type"),
        ("fun g(): Unit = 1", "incompatible types"),
        ("fun g() {}\nfun g(a: Int) {}", "overloading"),
        ("fun g(a: Int) { a = 1 }", "cannot be reassigned"),
    ] {
        let source = format!("{declaration}\nfun main() {{}}\n");
        let error = match walk_kotlin(&source) {
            Ok(_) => panic!("accepted: {declaration}"),
            Err(error) => error.to_string(),
        };
        assert!(error.contains(what), "{declaration}: {error}");
        assert!(error.contains("line "), "{declaration}: {error}");
    }
    let error = walk_kotlin("fun other() {}").unwrap_err().to_string();
    assert!(error.contains("line 1: no `fun main()`"), "{error}");
    assert!(walk_kotlin("fun main(args: Array<String>) {}").is_err());
}
