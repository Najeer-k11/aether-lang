# 06: Compiler Architecture (`aetherc`)

## 1. Pipeline

```
 Source (.ae)
   │
   ▼
 Lexer ───────────── incremental, per file; produces tokens plus trivia
   │
   ▼
 Parser ──────────── error-tolerant recursive descent with Pratt expressions → lossless CST
   │                 (the CST backs formatter, IDE and comptime syntax; the AST is a typed view over it)
   ▼
 AST
   │
   ▼
 Name resolution + derive expansion  → HIR (desugared: for→generator, try→when, `?.`→when)
   │
   ▼
 Type checker ────── bidirectional inference, ability resolution, comptime evaluation (on demand),
   │                 exhaustiveness checks
   ▼
 Effect inference ── SCC over the call graph; checks `uses`/`forbids`; pins export signatures
   │
   ▼
 MIR construction ── CFG of basic blocks; places + rvalues; explicit moves, drops and region scopes
   │
   ▼
 Ownership analysis (on MIR)
   │  • definite initialization / move checking
   │  • exclusivity + view liveness (NLL-style dataflow, no lifetime variables)
   │  • region escape (R2–R3) and Send checks
   │  • `from`-set inference for returned views
   │  • range/brand prover (marks checks as proven or residual)
   ▼
 MIR optimization (target-independent, AETHER-specific facts)
   │  see §4
   ▼
 Monomorphization + polymorphization (demand-driven, collected from roots)
   │
   ▼
 Backend IR emission
   ├── Debug: AETHER Fast Backend (AFB): MIR → machine code directly
   └── Release: LLVM IR (with noalias/range/nonnull/dereferenceable metadata) → LLVM -O2/-O3
   │
   ▼
 Object files → bundled LLD (with ThinLTO in release) → executable / library / firmware image
```

The pipeline follows the order in the requirements (lexer → parser → AST → type checker → ownership analysis → IR → optimization → machine code). The one deviation is that ownership analysis runs on **MIR** rather than on the AST, because liveness and moves are control-flow properties. Rust and Swift do the same, for the same reason.

## 2. Observable behavior (the contract optimizations must preserve)

A program's observable behavior is:

1. The sequence of `io` effects (syscalls and volatile accesses), with their arguments and ordering, where the ordering is observable under the memory model.
2. Values written through `Atomic` operations, with their ordering guarantees.
3. Termination and the exit status, including **whether and where a trap occurs**. Traps are ordered with respect to `io`: a trap can't move before an `io` effect that precedes it in program order.
4. Results returned to FFI callers.

These things are **not** observable: allocation count, addresses (outside `trust`), layout of non-`repr` types, timing, stack depth, the number of times a `pure` function is called, and traps of `pure` computations whose results are unused (dead code may be removed *only* if it is proven trap-free, or if its trap would be unreachable in every execution; otherwise the check is kept).

Floating point: strict IEEE semantics, except inside `fast_math` scopes.

## 3. Intermediate representations

| IR | Form | Purpose |
|---|---|---|
| **CST/AST** | Lossless tree | Formatting, IDE, comptime syntax |
| **HIR** | Resolved, desugared tree | Type checking, effect inference |
| **MIR** | CFG; non-SSA *places* plus SSA temporaries; explicit `move`, `copy`, `drop`, `region_enter/exit`, `suspend`, `check(kind, proven?)` | Ownership analysis, AETHER-specific optimization, comptime interpretation, the MIR UB checker |
| **LLVM IR** or **AFB-IR** | SSA | Classical optimization and codegen |

MIR is also the **compile-time execution format**. The comptime interpreter runs MIR with emulated target layout, so compile-time and runtime semantics can't drift apart ([00 C9](00-decisions.md)).

### The interpreter today

`aetherc run file.ae [arguments]` checks a program and then follows its control-flow graphs. The exit status is 0, 1 if `main` returned an error, 2 if the program has errors, and 101 if it was stopped, for example by an overflow or an index out of bounds. The message then names the position and the calls that led there.

Every value has a slot with a generation number, so using data that was freed or moved away is noticed. In a program without `trust`, that is a bug in the ownership checker and is reported as an internal error.

Limits:

- It is a reference, not a fast way to run code: about 100 ns for each simple operation.
- Tasks take turns on one thread. `par for`, `ThreadPerCore` and the like give the right results but no speed. Data races and memory orderings can't be observed.
- Not available yet: `select`, waiting (such as `sleep` or `recv`) inside a closure that a library function calls, addresses of devices, and `u128` values above `i128.MAX`. A program that gets there is stopped with a message.
- It can't call C functions. `aetherc run` builds a program that declares some, and runs the native program instead.
- Code after the `yield` of a `subscript` doesn't run.
- The arguments of `x?.f(a)` are evaluated even if `x` is `None`.

### Native code today

`aetherc build file.ae [-o program] [--emit-c] [--target linux|windows]` turns the same control-flow graphs into one C file and compiles it with `$CC`, clang or gcc. LLVM IR and the debug backend described below don't exist yet. C came first because it is the shortest way to native programs.

- **Generics** are copied for every type they are used with. A closure is a code pointer and an environment.
- **Checks** stay: overflow, bounds, division, stack depth. A failed one ends the program with status 101 and names the position. The interpreter also prints the calls that led there; native programs don't.
- **Loops** over a range count in a form that lets the C compiler prove many checks unnecessary, and use SIMD where they are gone.
- **Memory** of up to 512 bytes comes from an allocator of its own, without locks; the rest comes from `malloc`. An optional `Own[T]` or `^T` is a plain pointer.
- **Recursion**: small functions that call themselves more than once get copies of themselves put into them. Recursion may also become a loop. A function that calls itself forever then runs forever, instead of stopping when the stack is full.
- **Tasks** have their own stacks and take turns on one thread. A task that waits gives the thread to another one, and `epoll` waits for sockets and timers.
- **C functions** ([02 §4.4](02-syntax.md#44-c-functions)) are called directly. Libraries are linked with `-l`; `LIBRARY_PATH` adds places to look for them. While a C function waits, all tasks wait.
- **Agreement**: the tests run each program both ways and compare the output, the exit status and the message. They do the same with randomly changed programs, and `AETHER_SANITIZE=1 cargo test --test native` adds the memory checks of the C compiler.

Limits:

- `par for`, `ThreadPerCore` and the like use one core.
- A loop that never waits keeps the other tasks from running, unless it calls `spin_hint`.
- Rejected with a message, among others: `select`, and closures that take over only a part of a variable.
- Linux only so far.

### Why LLVM, and why not MLIR (yet)

- **LLVM** for release builds: mature vectorizers, register allocation and backends for every tier-1/2 target. Rewriting that would take decades. AETHER's advantage comes from what it does *before* LLVM: precise aliasing, ranges, fusion and layout.
- **Own debug backend (AFB)**: LLVM is slow at `-O0`. A direct MIR → machine code backend (using a copy-and-patch/Cranelift-class design, with a single-pass linear-scan allocator) targets **5–10× faster codegen than LLVM -O0**. That is a design target, to be measured.
- **MLIR** is reserved for the post-1.0 GPU/accelerator subset (`@kernel`), where its dialect system pays off. For CPU code it adds a layer without a clear benefit over MIR → LLVM.
- **Backend abstraction**: codegen goes through a narrow `Backend` interface, so a 30-year language isn't locked to LLVM.

## 4. Optimization passes

### 4.1 MIR level (AETHER-specific, run before monomorphization where possible)

| Pass | What it does | Justification |
|---|---|---|
| Generator fusion | Fuses iterator pipelines and `for` loops into a single loop | Guaranteed, so performance doesn't depend on inliner luck |
| Inlining | Cost model aware of effects and call-site constants | Enables later passes |
| SROA / scalar replacement | Breaks aggregates into registers | Value semantics makes it safe almost everywhere |
| Copy/move elision | Eliminates moves and constructs in the destination | Guarantees in-place construction |
| Check elimination | Removes checks the range engine proved, and hoists loop-invariant checks to the preheader (one check instead of n) | Safety at near-zero cost |
| Generation-check hoisting | For `Pool` accesses in loops with no `remove` effect | Cheap handles |
| Escape analysis + stack promotion | `Own`/`Vec` → stack ([03 §2.3](03-memory.md)) | Fewer allocations |
| Region allocation batching | Merges adjacent bumps into one | Faster arenas |
| Devirtualization | Local type flow plus sealed-ability switch dispatch | Removes indirect calls |
| Pure call CSE/LICM | Uses the effect system | Effects enable it |
| Drop elaboration | Static drop points; drop flags only where needed | Deterministic, cheap destruction |
| Layout transformation | `layout(soa)`, hot/cold splitting, PGO field order | Cache efficiency |
| Loop fusion | Fuses adjacent `par for`/`for` loops over the same range when no dependence exists (checked with exclusivity facts) | Memory bandwidth |
| Async state-machine lowering | Minimizes the frame by liveness, reuses slots across suspension points | Small task frames |

### 4.2 LLVM level

AETHER emits rich metadata: `noalias` on every `edit` and read-view pointer (sound by construction), `nonnull`, `dereferenceable(n)`, `range`, `!invariant.load` for read views, `nounwind` when `forbids panic` holds or `panic = abort`, plus `readonly`/`readnone` from effects. The pipeline then runs LLVM's standard O2/O3 passes: instcombine, GVN, LICM, loop unrolling, SLP and loop vectorizer, and so on.

### 4.3 Whole-program, LTO, PGO

- Release builds use **ThinLTO by default** (parallel, incremental). Full LTO is available as `--lto=full`.
- **PGO**: `aether build --profile-gen` → run → `aether build --profile-use=app.profdata`. Checking the profile into the repository makes release builds reproducible ([00 C4](00-decisions.md)). AETHER also supports sampling profiles (perf/AutoFDO) so production data can be used without an instrumented build.
- **Post-link**: optional BOLT-style layout optimization for large server binaries.

### 4.4 Vectorization and SIMD

1. **Auto-vectorization** comes from LLVM, helped by guaranteed non-aliasing and proven trip counts.
2. **`simd for`** loops *must* vectorize. If they can't (the reason might be a dependence, a call, or float reassociation without `@reassoc`), the compiler reports an **error**, not a silent scalar fallback.
3. **Portable SIMD types** (`simd[T, N]`, `f32x8`) map to target registers. On targets without them, they lower to scalar loops with identical semantics.
4. **Function multiversioning**: `@target_clones(x86_64_v3, x86_64_v4, neon, sve2)` compiles one function body per CPU-feature set, dispatched once at load time.

## 5. Register allocation and code generation

| Backend | Register allocator | Notes |
|---|---|---|
| AFB (debug) | Single-pass linear scan over MIR live ranges | Fast compiles. Values spill at block boundaries to keep debug info exact |
| LLVM (release) | LLVM's greedy allocator (live-range splitting) | Mature, strong quality |

**Internal calling convention (`aether-cc`)**, used for non-exported functions only:

- Up to 6 return values come back in registers. Small aggregates (≤ 4 words) are passed scattered across registers instead of in memory.
- **Error unions return the error flag in a dedicated register or the CPU flags** (for example, the carry flag on x86-64 and AArch64), with the payload in normal return registers. The `try` check compiles to a single conditional branch, with no memory traffic.
- The implicit region and runtime context are passed in a callee-saved register that is reserved only within functions that need it.
- Exported C-ABI (`export extern "c"`) functions use the platform C ABI. Pure AETHER-to-AETHER calls across dynamic libraries use `@repr(stable) extern "aether"`, which is versioned.

## 6. Incremental compilation

- **A query-based architecture** (demand-driven, memoized, red-green dependency tracking at the level of individual queries). The compiler and the language server are the same engine.
- **Firewalls.** Pinned public signatures ([00 C12](00-decisions.md)) mean a body edit invalidates only that function's MIR and codegen unit, never its dependents' type checking.
- **Parallelism.** Parsing is per file, type checking per function, MIR optimization per function, and codegen per codegen unit (CGU). Monomorphizations are partitioned into CGUs deterministically.
- **Caches** are content-addressed and shareable across machines (`aether build --cache=s3://...`), including comptime results.
- **Incremental linking.** In debug builds, AFB emits patchable function stubs, so relinking after an edit is proportional to what changed.
- **Targets** (to be measured, not promised): a no-op rebuild in under 100 ms; incremental debug rebuild after one function edit in a 500k-line project in under 1 s; clean release builds no slower than equivalent Rust.

## 7. Diagnostics

- Every error has a code, a primary span, labeled secondary spans, a **"why"** line, and when possible a **machine-applicable fix** (used by the IDE, by `aether fix`, and by AI agents).
- Ownership errors show the *conflicting accesses in order* and suggest one of the standard refactorings: `copy`, splitting the projection, a region, or a handle.
- `aether explain E0412` prints a long-form explanation with a runnable example.
- Performance diagnostics are opt-in: `--explain=checks,allocs,drops,regions,abi,vectorization,suspends`.
- There is a stable machine-readable output (`--diagnostics=json`) whose schema is versioned.

```
error[E0412]: `cells` is mutated while a branded index into it is live
  ┌─ world.ae:41:9
  │
38│     for i in cells.indices() {
  │         - `i` is branded to `cells` here and used until line 44
41│         cells.push(spawn_cell())
  │         ^^^^^^^^^^^^^^^^^^^^^^^^ `push` may reallocate `cells`, invalidating `i`
  │
  = why: a branded index is a proof that `i < cells.len`; mutation could break that proof
  = fix: collect into a separate Vec and append after the loop   [machine-applicable]
```

## 8. Debugging support

- **DWARF 5** on ELF and Mach-O targets, and **CodeView/PDB** on Windows. Debug builds keep variables in their home slots for exact inspection.
- **Pretty printers** for GDB and LLDB, shipped with the toolchain: `Vec`, `String`, `Map`, `T?`, error unions, `Handle` (resolved against its pool), and region pointers (annotated with their region).
- **Async backtraces.** Task frames record their parent task and the suspension point, and the debugger extension reconstructs logical stacks across suspension points.
- **The MIR UB checker** (`aether test --sanitize=ub`) interprets tests at MIR level and checks provenance, alignment, initialization and exclusivity in `trust` code.
- ASan, TSan, MSan and UBSan integration through LLVM for native runs.
- **Deterministic replay** of `rt.Local` runs (record I/O, replay it) to debug async logic.

## 9. Cross-compilation

```
aether build --target aarch64-linux-musl
aether build --target thumbv7em-none-eabihf --opt=size
aether build --target x86_64-windows-msvc        # from Linux
```

- A **target specification** is a TOML file (triple, CPU, features, ABI, linker script, panic strategy, which runtime is available). Built-in specs cover tier 1 and 2. Custom boards add their own file.
- **Bundled toolchain**: LLD for every object format; libc headers and import stubs for musl, glibc (with a selectable version), mingw and wasi. Apple SDK headers can't be redistributed, so the user supplies them, and the toolchain locates them automatically.
- `core`, `alloc` and `std` are built from source for the target on first use and cached, so no prebuilt-per-target distribution is needed.
- `comptime` code always runs on the host but sees the **target's** layout and constants.
- **Testing cross builds**: `aether test --target ... --runner qemu` runs the tests under QEMU or a user-supplied runner.

## 10. Bootstrapping

1. Stage 0: the compiler written in **Rust** (fast path to a working frontend and an LLVM binding).
2. Stage 1: the AETHER compiler written in AETHER, compiled by stage 0.
3. Stage 2: compiled by stage 1. Stage 3 compiled by stage 2 must match stage 2 byte for byte (reproducibility check).
4. After self-hosting, stage 0 is kept only as a frozen bootstrap path, not maintained further.
