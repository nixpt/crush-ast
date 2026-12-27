# crush-lang-kotlin

Kotlin source to CAST (CRUSH-38), with the `tree-sitter-kotlin-ng` 1.1.0
grammar (MIT, [tree-sitter-grammars](https://github.com/tree-sitter-grammars/tree-sitter-kotlin)).

## Run

```sh
cargo run -p crush-lang-kotlin -- prog.kt > prog.cast.json
cargo run -p cli --bin crush-run -- prog.cast.json
```

`can_handle` accepts `.kt`. It does not accept `.kts`: a script runs top-level
statements, which are outside the subset.

## Subset

- Top-level functions, with `fun main()` as the entry point. A `package` line.
- `val` / `var`: `Int`, `Long`, `Double`, `Boolean`, `String`, stated or
  inferred; `IntArray`, `LongArray`, `DoubleArray`, `BooleanArray`, `Array<T>`.
- Arithmetic, comparison, logic; assignment, `op=`, `++` / `--` as statements.
- `if` / `else` as a statement and as an expression; `while`; `return`.
- `for` over `a..b`, `a..<b`, `a until b`, `a downTo b`, and over arrays.
- Calls to top-level functions; expression bodies (`fun f(x: Int) = x + 1`).
- String templates `"$x ${a + b}"`; `print`, `println`.
- `intArrayOf` and friends, `arrayOf`, `IntArray(n)` and friends, indexing,
  `.size`.
- `.toLong()` and `.toDouble()`, since Kotlin has no implicit widening.

Anything else is a compile error naming the construct and the line.

## Meaning

- `Int` wraps at 32 bits; `Long` overflow is a runtime error, as in the Java
  walker.
- Nothing converts implicitly. Only an integer literal takes an expected `Long`
  (`val x: Long = 1`, but not `= 1 + 2`).
- `==` needs both sides of one type.
- A binary operator other than `&&` / `||` may not start a line outside
  brackets: Kotlin ends the expression at the line break there, and the grammar
  does not. Put the operator at the end of the line above.
- Shadowing a visible name is refused.
- An array index below 0 or at or past the size is a runtime error naming the
  index, as on the JVM.
- Division by zero raises the VM's error, not a JVM exception. That includes
  `1.0 / 0`, which is `Infinity` on the JVM. Very large and very small `Double`s
  print as the VM prints them, which may differ from the JVM.
- Call arguments, and the array and index of an indexed read such as
  `g()[f("i")]`, are evaluated right to left today (Crush issue #830), so side
  effects in two arguments run in reverse order; the fix comes after 0.16.0.
