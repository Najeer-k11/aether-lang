# The compiler, written in AETHER

The compiler that builds AETHER programs today is in [`compiler/`](../compiler/) and written in Rust. It is being moved to AETHER, one part at a time. The two are compared after each step: they have to say exactly the same, also about broken code.

| Part | Files | State |
|---|---|---|
| Reading source text: tokens and the syntax tree | `syntax.ae`, `lexer.ae`, `parser.ae` | done |
| What the program says, in lists that are easy to work with | `names.ae`, `ast.ae`, `lower.ae` | done |
| Finding the files, and what the names in declarations mean | `library.ae`, `analysis.ae`, `types.ae`, `program.ae`, `declare.ae`, `resolve.ae` | done |
| Checking types, and all error messages about them | `infer.ae`, `items.ae`, `exhaust.ae`, `facts.ae`, `check.ae`, `patterns.ae`, `exprs.ae`, `paths.ae`, `calls.ae` | done |
| Ownership: where every value goes, what looks at it, and all error messages about that | `mir.ae`, `build.ae`, `values.ae`, `control.ae`, `binds.ae`, `passing.ae`, `tracking.ae`, `ownership.ae` | done |
| Writing C code | | to do |
| Building itself | | to do |

When it can build itself, and the result builds the same program again, the Rust one isn't needed any more. A C compiler still is.

```sh
cd compiler && cargo build --release && cd ..
compiler/target/release/aetherc build aetherc -o own-aetherc
./own-aetherc tree examples/01_hello.ae      # the syntax tree of a file
./own-aetherc tokens examples/01_hello.ae
./own-aetherc ast examples/01_hello.ae       # what the next steps get
AETHER_LIBRARY=compiler/std ./own-aetherc names examples/04_types.ae  # all declarations
AETHER_LIBRARY=compiler/std ./own-aetherc types examples/04_types.ae  # the type of every variable, and type errors
AETHER_LIBRARY=compiler/std ./own-aetherc check examples/04_types.ae  # all errors, also about ownership
AETHER_LIBRARY=compiler/std ./own-aetherc mir examples/04_types.ae    # the steps that each function is made of
```

It reads the library from a directory: the one in `AETHER_LIBRARY`, or `lib/aether` next to the directory that the program is in.

`cargo test --release --test own_compiler` compares both compilers on all AETHER files of this repository, on 3,000 randomly damaged ones, on 600 with a few words exchanged, on 1,000 made of declarations with exchanged names, on 3,000 test programs with moved lines and with `move`, `edit` and `copy` in the wrong places, on 150 versions of the compiler, the editor and the terminal with a few words changed, and on very deep and very long code.
