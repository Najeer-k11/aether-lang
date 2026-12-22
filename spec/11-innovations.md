# 11: What Distinguishes AETHER from Rust

Few individual ideas here are new. What is new is the combination, and leaving out what the combination makes unnecessary. The prior art column names where each idea has been explored.

| # | AETHER | Rust | Benefit | Price | Prior art |
|---|---|---|---|---|---|
| 1 | **Second-class views**: references can't be stored in ordinary types | References can be stored anywhere, tracked by lifetimes | No lifetime annotations at all | Some zero-copy designs need regions or spans | Hylo, Swift |
| 2 | **Regions in the language**, tracked by the type system | Arena crates | Cheap bulk memory and safe cycles without `Pin` | Region values can't move freely between regions | Cyclone, MLKit, Odin |
| 3 | **`view type`** for borrowed aggregates | `struct S<'a>` | Zero-copy parsers without annotations | They can't go into heap collections | C# `ref struct` |
| 4 | **Effects** for allocation, blocking, suspension, panics and I/O | Partial: `async`, `const`, `unsafe` | `forbids alloc, panic` is checked across the whole call graph | More compiler work; one more concept to learn | Koka, Nim |
| 5 | **No async coloring**: one body, two lowerings | `async fn` is separate from `fn` | No duplicated sync and async libraries | A function used both ways is compiled twice | Zig (earlier design), Koka |
| 6 | **Branded indices** remove bounds checks by proof | Relies on LLVM, or `get_unchecked` | Fast and safe indexing | The indexed container is frozen meanwhile | Ghost-cell and branded-type research |
| 7 | **Integer range types** checked by a bounded solver | Library types | Bugs caught at compile time; fewer checks | Proofs sometimes fail and need a guard | Ada, Liquid Haskell |
| 8 | **Overflow traps in every build** | Traps in debug, wraps in release by default | One behavior everywhere | Some speed in arithmetic-heavy code | Swift |
| 9 | **Ordinary code at compile time**, with reflection | `const fn`, macros and proc macros | One language to learn | Slower than native build scripts for heavy work | Zig, D |
| 10 | **Guaranteed** iterator fusion, in-place construction and `simd for` | Usually happens, not promised | Performance doesn't change with inliner decisions | Compile errors where Rust would silently run slower | ISPC, Futhark |
| 11 | **Structured concurrency by default** | Library-level, tasks detach by default in popular runtimes | No leaked tasks or lost errors | Detaching takes explicit effort | Trio, Kotlin, Swift |
| 12 | **Pinned public API facts** in `api.lock` | Semver by convention | Accidental breaking changes are detected | One more file to review | Swift module interfaces, Elm |
| 13 | **Capability approval** for dependencies | External tools | A library that starts using the network stops the build | Approvals to maintain | Capability-based languages |
| 14 | **`trust "reason"`** is an auditable statement | `unsafe` with an optional comment | Every unchecked obligation is listed with its reason | Slightly more typing | |
| 15 | **Word-based syntax**: `edit`, `move`, `can`, `when` | `&mut`, `impl`, `match` | The same words at definition and call | Slightly longer in places | Swift, Kotlin |

## Where Rust remains the better choice

- **Today, for everything.** AETHER is a design, and Rust is a proven tool.
- Libraries built around long-lived borrowed data in arbitrary structures.
- Projects that depend on a large ecosystem or on formally qualified toolchains.
- Release-mode arithmetic where wrapping is acceptable and every percent counts.
