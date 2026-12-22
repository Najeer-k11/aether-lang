# 01: Philosophy and Vision

## 1. Identity

> **AETHER is a systems language built on values, regions and effects.**
> A variable *is* its value. Memory lives in regions that die all at once. Everything a function might do, such as allocate, block, suspend, panic or touch the OS, is tracked as an effect.

Rust's founding idea is *"references are allowed anywhere, and the compiler proves they are safe."* AETHER's founding idea is *"most code doesn't need stored references; give it value semantics, and give the rest explicit, cheap tools."*

## 2. Principles

Each principle includes the rule it produces, so the principles are testable.

| # | Principle | Concrete rule |
|---|---|---|
| P1 | **Values first** | Assignment moves. Copies of non-trivial types are written `copy`. References are second-class. |
| P2 | **Costs are visible, ceremony isn't** | Call-site markers for mutation (`edit`), moves (`move`), placement (`at r`), dynamic dispatch (`any`), tasks (`spawn`). No lifetimes. |
| P3 | **Inferred privately, pinned publicly** | Effects, error sets, view dependencies and return types are inferred inside a package and frozen in `api.lock` for `export` items. |
| P4 | **One language at every stage** | `comptime` runs ordinary AETHER. There is no macro sub-language. |
| P5 | **Predictable by default** | No GC, no hidden allocation, no implicit deep copy, no unwinding unless opted in, no debug/release semantic split. |
| P6 | **Safety by construction, then by proof, then by audit** | MVS prevents aliasing bugs. Range/brand proofs remove checks. `trust` covers the rest and is inventoried. |
| P7 | **Every feature earns its place** | A feature needs (a) a workload it measurably helps, or (b) a class of bugs it removes. Features that duplicate an existing mechanism are rejected. |
| P8 | **Design for 30 years** | Stable C ABI. Editions for syntax evolution. A formal core calculus. No dependence on a single backend vendor (LLVM is replaceable behind the backend IR). |

### Features deliberately left out, with reasons

| Feature | Reason |
|---|---|
| Lifetime annotations | Replaced by second-class views and regions (C2) |
| Inheritance | Abilities plus composition cover the use cases. Virtual-heavy hierarchies hurt cache behavior |
| Exceptions | Hidden control flow and unwind costs. Error unions are explicit and zero-cost |
| Implicit conversions | A source of bugs. Only lossless widening is implicit (`u8` → `u32`) |
| Function overloading by type | Conflicts with inference and UFCS. Use abilities or named arguments |
| Operator overloading for arbitrary symbols | Only the fixed operator set maps to abilities (`Add`, `Mul`, `Index`, ...) |
| Global mutable variables in safe code | They break data-race freedom. Use `Atomic`, `Mutex` or thread-locals |
| Multi-shot continuations | Not zero-cost. Effects are one-shot only |
| Garbage collector | Excluded by the vision. `Rc`/`Shared` exist as library types |
| Null | `T?` instead, with niche packing |

## 3. Where performance comes from, honestly

All mainstream systems languages reach similar peak performance on hand-tuned kernels because they share backends (LLVM, GCC). The realistic levers are **information**, **defaults** and **layout**.

### 3.1 Mechanisms and the workloads they affect

| Mechanism | Why it helps | Workloads that benefit | Expected effect vs. idiomatic Rust (hypothesis, to be measured) |
|---|---|---|---|
| Non-aliasing of every `edit` parameter, by construction | Enables load/store forwarding, LICM and vectorization without runtime alias checks | Numeric kernels, codecs, image processing | Parity with Rust (Rust also emits `noalias`). **Wins vs. C/C++** without `restrict` |
| Guaranteed fusion of iterator pipelines (second-class generators fused at MIR) | No reliance on LLVM inlining heuristics, so no intermediate allocations | Data transformation, query engines | Small wins when Rust's inliner gives up (deep adapter chains, large closures) |
| Region allocation as a first-class feature | Bump allocation, freed in bulk, no per-object free | Compilers, parsers, request handling, game frames | **Large wins vs. code that uses the general-purpose heap**, parity vs. expert Rust with `bumpalo` |
| `layout(soa)` and hot/cold splitting | Better cache-line utilization and streaming access | ECS games, physics, analytics, columnar scans | **Large wins vs. naive AoS** in any language, parity vs. hand-written SoA |
| Branded indices and range types | Bounds checks removed by proof | Index-heavy algorithms, graph traversal, DP tables | Wins where LLVM can't eliminate checks today |
| Guaranteed in-place construction (`out`, `move` returns) | No stack copies of large values, no stack overflow when boxing large arrays | Large state structs, embedded buffers | Small, but removes a class of Rust footguns |
| Internal calling convention with errors in a flag register | Error unions return without memory traffic | Error-heavy parsing and I/O paths | Small wins on hot fallible calls |
| Stackless, compiler-sized task frames | Small memory per task | Millions of connections | Parity with Rust; **wins vs. Go** on memory per task (no growable stacks) |
| Thread-per-core runtime option | Shared-nothing, no cross-core synchronization | Databases, proxies | Parity with Rust (glommio/monoio-style) |
| Overflow checks on in release | *Costs* performance | All arithmetic | **Loss** vs. Rust release builds where proofs fail. Must be measured. `wrap` types mitigate |

### 3.2 Where AETHER will *not* be faster

- Hand-vectorized intrinsics code: every language emits the same instructions.
- Code that is memory-bandwidth or I/O bound: the language barely matters.
- Expert Rust or C++ that already uses arenas, SoA and `unsafe` indexing: expect parity. The AETHER advantage there is **safety and ergonomics at equal speed**, not speed.
- Compile time vs. C and Go: monomorphization and optimization cost real time. The goal is to be **faster than Rust to compile**, not faster than Go.

## 4. Target domains and why the design fits them

| Domain | Key needs | AETHER features |
|---|---|---|
| Embedded | No heap, no panics, tiny binaries | `forbids alloc, panic`, fixed-buffer regions, `u1…u127`, `--opt=size`, `panic = abort`, no runtime |
| Operating systems | Freestanding code, inline asm, precise layout | `core`-only builds, `asm`, `@repr(C)`, `@naked`, typed MMIO via comptime |
| Game engines | Cache layout, frame arenas, parallelism | `layout(soa)`, `region frame { }`, `Pool`/`Handle`, `par for`, SIMD types |
| Databases | Predictable latency, NUMA/core affinity, async disk I/O | `ThreadPerCore`, `Isolated[T]`, `align(cache_line)`, `forbids block` on hot paths |
| AI infrastructure | Low-precision numerics, SIMD, zero-copy FFI | `f16`/`bf16`/`f8e4m3`, `simd[T, N]`, comptime tensor shapes, C ABI |
| High-performance servers | Millions of connections, tail latency | Stackless tasks, structured cancellation, per-request regions, io_uring runtime |

## 5. Cross-platform stance

- Tier 1 (tested on every commit): `x86_64-linux-{gnu,musl}`, `aarch64-linux-{gnu,musl}`, `x86_64-windows-msvc`, `aarch64-macos`.
- Tier 2 (built on every commit, tested nightly): `riscv64-linux`, `wasm32-wasi`, `wasm32-freestanding`, `thumbv7em-none`, `thumbv8m-none`, `riscv32imac-none`.
- Tier 3: community-maintained targets.
- Cross-compilation works out of the box: a bundled linker (LLD), bundled libc headers and stubs, and `core`/`std` built from source and cached per target ([06 §9](06-compiler.md)).
