# 08: Examples

The 15 required programs, and four that open a window, are in [`examples/`](../examples/). They are complete programs, and serve as the first acceptance tests for the parser (Phase 2) and the type checker (Phase 3).

**Status:** all 19 pass `aetherc check`, which covers syntax, types and ownership (`cd compiler && cargo test`). The interpreter (`aetherc run`) and native code (`aetherc build`) run the first 15 except `13_systems`, which is for bare metal. The last four need SDL3 (the last three also the libraries for text) and only run as native code.

| # | Topic | File | What to look at |
|---|---|---|---|
| 1 | Hello World | [01_hello.ae](../examples/01_hello.ae) | No function keyword |
| 2 | Variables and constants | [02_variables.ae](../examples/02_variables.ae) | A table built at compile time; checked `u8(x)` |
| 3 | Functions | [03_functions.ae](../examples/03_functions.ae) | `edit` at both ends, labels, closures |
| 4 | Structs and enums | [04_types.ae](../examples/04_types.ae) | `type`, `has`, `can` |
| 5 | Generics | [05_generics.ae](../examples/05_generics.ae) | Generic vs. `any` dispatch |
| 6 | Error handling | [06_errors.ae](../examples/06_errors.ae) | Error unions, `try`, `catch`, `else` |
| 7 | Pattern matching | [07_patterns.ae](../examples/07_patterns.ae) | Nested patterns; integer range coverage |
| 8 | Memory ownership | [08_ownership.ae](../examples/08_ownership.ae) | Moves, a cyclic structure in a region, stale handles |
| 9 | File operations | [09_files.ae](../examples/09_files.ae) | No allocation per line |
| 10 | Multithreading | [10_threads.ae](../examples/10_threads.ae) | `par for`, channels, `Mutex.with` |
| 11 | Async networking | [11_async_net.ae](../examples/11_async_net.ae) | No `async` or `await` |
| 12 | SIMD | [12_simd.ae](../examples/12_simd.ae) | Portable vectors; `simd for` |
| 13 | Systems programming | [13_systems.ae](../examples/13_systems.ae) | Device registers; an interrupt handler that is checked not to allocate |
| 14 | HTTP server | [14_http_server.ae](../examples/14_http_server.ae) | Zero-copy parsing, pipelining, one thread per core |
| 15 | Memory allocation | [15_allocator.ae](../examples/15_allocator.ae) | A bump allocator with `trust`, and the safe equivalent |
| 16 | C libraries | [16_window.ae](../examples/16_window.ae) | A window with SDL3; C functions with AETHER names and types |
| 17 | User interface | [17_shapes.ae](../examples/17_shapes.ae) | `std.ui`: a button and a circle to drag, without callbacks |
| 18 | Text | [18_counter.ae](../examples/18_counter.ae) | `std.ui`: buttons with labels, several scripts, a paragraph |
| 19 | Layout | [19_chat.ae](../examples/19_chat.ae) | `std.ui`: a list of 100,000 messages, a field for writing, rows and columns that adapt to the window |

The HTTP server is deliberately small: GET only, no TLS, no request bodies, no HTTP/2.
