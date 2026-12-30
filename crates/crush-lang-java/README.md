# crush-lang-java

Parses a subset of Java with tree-sitter-java 0.23 and lowers it to CAST.

## Run

```sh
cargo run -p crush-lang-java --bin crush-lang-java -- Main.java > Main.cast.json
cargo run -p crush-lang-sdk --bin crush-run -- run Main.cast.json
```

In Rust, use `JavaFrontend` (or `JavaWalker`) from the crate.

## Supported subset

- One class holding `static` methods, with `static void main(String[] args)`.
  A `package` line is allowed. `args` cannot be read.
- Types `int`, `long`, `double`, `boolean`, `String`, one-dimensional arrays of
  these, and `var`. Locals need an initializer.
- `+ - * / %`, `< > <= >=`, `== !=` (numbers and booleans), `&& || !`,
  `=`, `+= -= *= /= %=`, and `++` / `--` as statements.
- `if` / `else`, `while`, `for`, enhanced `for` over arrays, `return`.
- Calls to the class's own static methods (no overloading).
- String concatenation; `System.out.println` and `System.out.print`.
- `new T[n]`, `new T[] {...}`, `{...}` initializers, indexing, `.length`.

Anything else is a compile error naming the construct and the line. That
includes `break`, `continue`, `switch`, the ternary operator, `char`, `float`,
`null`, objects, imports and library calls. An array index below 0 or at or past
the length is a run-time error naming the index, and assigning a `final` local
is a compile error, both as in Java. A `String` array starts out holding `null`,
which prints and concatenates as `null`.

## Differences from Java

- `int` arithmetic wraps at 32 bits, as in Java. `long` overflow is a run-time
  error instead of wrapping.
- `x / 0.0` and `x % 0.0` on a `double` are run-time errors, not `Infinity` or
  `NaN`.
- A `double` that overflows prints as `inf`, not `Infinity`.
- Very large and very small `double` values print without an exponent.
- `int += long` and other compound assignments that would narrow are refused;
  Java casts silently.
- Call arguments, and the array and index of an indexed read such as
  `g()[f("i")]`, are evaluated right to left today (Crush issue #830), so side
  effects in two arguments run in reverse order; the fix comes after 0.16.0.
