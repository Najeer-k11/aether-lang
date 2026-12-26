# The compiler, written in AETHER

This compiler checks and builds AETHER programs, also itself. The first one is in [`compiler/`](../compiler/) and written in Rust; it was moved to AETHER one part at a time. The two are compared after each change: they have to give exactly the same C code, and to say the same about broken code.

A program goes through these steps, from the first to the last:

| Part | Files |
|---|---|
| Reading source text: tokens and the syntax tree | `syntax.ae`, `lexer.ae`, `parser.ae` |
| What the program says, in lists that are easy to work with | `names.ae`, `ast.ae`, `lower.ae` |
| Finding the files, and what the names in declarations mean | `library.ae`, `analysis.ae`, `types.ae`, `program.ae`, `declare.ae`, `resolve.ae` |
| Checking types, and all error messages about them | `infer.ae`, `items.ae`, `exhaust.ae`, `facts.ae`, `check.ae`, `patterns.ae`, `exprs.ae`, `paths.ae`, `calls.ae` |
| Ownership: where every value goes, what looks at it, and all error messages about that | `mir.ae`, `build.ae`, `values.ae`, `control.ae`, `binds.ae`, `passing.ae`, `tracking.ae`, `ownership.ae` |
| Writing C code | `native.ae`, `glue.ae`, `convert.ae`, `frames.ae`, `stmts.ae`, `makes.ae`, `closures.ae`, `decide.ae`, `lib_types.ae`, `lib_plain.ae`, `lib_items.ae`, `lib_system.ae` |
| Running the C compiler | `compile.ae` |

It writes exactly the same C code as the Rust one, also for itself. So it can build itself, and the result is the same program again.

It runs on Linux and on Windows. What it asks of the system, such as starting the C compiler and listing a directory, is in [`runtime.h`](../compiler/std/runtime.h) for both, and it reaches that through `extern "c"`.

It has all commands of the Rust one. `run` builds a program in a temporary place and starts it, so it needs a C compiler, and the Rust one doesn't. `check --lines` is what editors use.

[`bootstrap/aetherc.c`](../bootstrap/) is the C code that it writes for itself. With it, a C compiler is all that is needed to build the compiler. [`tests/suite.ae`](../tests/suite.ae) tests it without the Rust one.

```sh
mkdir -p bin && cc -std=gnu2x -O1 -fwrapv -fno-strict-aliasing -w -o bin/aetherc bootstrap/aetherc.c -lm
bin/aetherc build aetherc -o own-aetherc     # it builds itself
./own-aetherc tree examples/01_hello.ae      # the syntax tree of a file
./own-aetherc tokens examples/01_hello.ae
./own-aetherc ast examples/01_hello.ae       # what the next steps get
AETHER_LIBRARY=compiler/std ./own-aetherc names examples/04_types.ae  # all declarations
AETHER_LIBRARY=compiler/std ./own-aetherc types examples/04_types.ae  # the type of every variable, and type errors
AETHER_LIBRARY=compiler/std ./own-aetherc check examples/04_types.ae  # all errors, also about ownership
AETHER_LIBRARY=compiler/std ./own-aetherc build examples/04_types.ae  # a program
AETHER_LIBRARY=compiler/std ./own-aetherc mir examples/04_types.ae    # the steps that each function is made of
```

It reads the library from a directory: the one in `AETHER_LIBRARY`, or `lib/aether` next to the directory that the program is in.

`cargo test --release --test own_compiler` compares both compilers on all AETHER files of this repository, on 3,000 randomly damaged ones, on 600 with a few words exchanged, on 1,000 made of declarations with exchanged names, on 3,000 test programs with moved lines and with `move`, `edit` and `copy` in the wrong places, on 150 versions of the compiler, the editor and the terminal with a few words changed, and on very deep and very long code. Where a program is right, they also have to write the same C code.
