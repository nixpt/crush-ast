# CRUSH-801 — two modules under one import path fail with "duplicate function"

| Field | Value |
|-------|-------|
| **ID** | CRUSH-801 |
| **Priority** | P1 |
| **Status** | Done |
| **Phase** | Imports (CRUSH-110) |

## Problem

Packages `a` and `b` each have a `src/util.crush` and `import util`. A program using both stops:

```
crush-pkg[E-BUILDER]: line 21: duplicate function "util"
```

No package manager is needed: `x/x.crush` and `y/y.crush`, each importing the `util.crush` next to it,
fail the same way under `crush-run`.

## Cause

The import resolver gave the second file the merge prefix `util#2`. `casm_to_vm` writes function names
into CVM1 assembly text, and there `#` starts a comment, so `.func util#2::one` and
`.func util#2::two` both read as `.func util`. A second file with one function compiled, but under the
name `util`.

## Resolution

The number is its own segment, `util::2`: a name the assembler reads whole, and one no import path can
spell. Compiled names change for the second and later files under one path, and for nothing else.
