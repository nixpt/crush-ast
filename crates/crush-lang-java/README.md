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
`null`, objects, imports and library calls.

## Differences from Java

- `int` arithmetic wraps at 32 bits, as in Java. `long` overflow is a run-time
  error instead of wrapping.
- Dividing a `double` by zero is a run-time error, not `Infinity` or `NaN`.
- Very large and very small `double` values print without an exponent.
