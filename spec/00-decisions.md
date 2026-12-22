# 00: Contradictions, Resolutions, and Trade-offs

This chapter comes first because the requirements pull against each other. Every later chapter follows the resolutions recorded here. When a chapter disagrees with this one, this one wins.

Each entry gives the **tension**, the **resolution**, and the **cost we accept**.

---

## Part A: Contradictions in the requirements

### C1. "Surpass Rust in performance" vs. "do not promise impossible performance"

**Tension.** Rust, C, C++ and Zig all lower to LLVM. On a tight numeric loop written by an expert, they produce nearly identical machine code. A new language cannot be categorically faster.

**Resolution.** AETHER targets **parity on general code** and **measurable wins on specific workload classes**. The wins come from three sources:

1. **Facts the optimizer gets for free**: guaranteed non-aliasing of every mutable parameter, guaranteed iterator fusion, statically known allocator per value.
2. **Making the fast pattern the default**: arenas, struct-of-arrays layout, in-place construction and no hidden copies need no rewrites.
3. **Removing safety overhead by proof instead of by trust**: branded indices and range types.

[01-philosophy.md §3](01-philosophy.md) lists, per workload, where a win is plausible and where it is not.

**Cost.** We cannot market "faster than Rust" as a blanket claim. The benchmark methodology ([09](09-benchmarks.md)) exists to keep the project honest.

### C2. "Easier than the borrow checker" vs. "safe, zero-cost references"

**Tension.** Rust's complexity exists because first-class references can be stored anywhere, and proving them safe needs lifetime parameters.

**Resolution.** **References are second-class.** They exist as parameters, local view bindings and projections, but they can never be stored in struct fields, captured by escaping closures, or returned, except as a view *derived from a parameter*. That dependency is inferred. Three mechanisms cover the cases where data really needs to be referenced long-term:

- **Regions**: arena allocation, with pointers `^T` that may form cycles inside one region.
- **Handles**: generational indices into a `Pool[T]`.
- **Reference counting** (`Rc`, `Shared`): rare, and explicit.

The safety check becomes *intraprocedural* (local liveness plus scope checks). It needs no lifetime variables and no unification across functions.

**Cost.** Some zero-copy designs (a struct that holds `&str` slices into a buffer it doesn't own) have to become region-based or index-based. This is the single biggest expressiveness trade-off in AETHER, and it is deliberate. See L1.

### C3. "No hidden runtime costs" vs. implicit allocator and region context

**Tension.** Draft 0.1 passed an implicit allocator down the call stack. That is a hidden parameter.

**Resolution.**

- Every heap-owning value carries a **static region provenance** (`String at heap`, `String at r`). Provenance is part of the type, inferred locally, so the compiler knows *statically* which allocator frees each value. No value stores an allocator pointer.
- The allocation context is passed only to functions whose effect signature includes `alloc`. That makes it visible in the signature and in generated docs.

**Cost.** Region-polymorphic functions have one extra implicit argument (a register). In-place allocation under a custom allocator is monomorphized per allocator kind, which grows code size, with the same trade-off as C++ `pmr` vs. template allocators. AETHER picks monomorphized by default and offers `@dyn_alloc` to opt out.

### C4. "Aggressive optimization" vs. "never silently change semantics"

**Resolution.** The spec defines *observable behavior* precisely ([06 §2](06-compiler.md)). Only transformations that preserve it are allowed. The specific hazards:

| Hazard | Rule |
|---|---|
| Float reassociation (vectorizing reductions) | **Forbidden by default.** `@reassoc` or `fast_math { }` scopes opt in explicitly. |
| `par sum` over floats | Uses a **fixed-shape, deterministic tree reduction** whose shape depends only on the input length, never on the thread count. The result is reproducible across machines. It differs from a sequential left fold, and that is documented as the meaning of `par sum`. |
| PGO-driven field reordering | Only for types without `@repr(C)` or `@repr(stable)`. Layout is not observable from safe code. The profile is a checked-in build input, so builds stay reproducible. |
| Heap-to-stack promotion | Allowed because the spec defines allocation count and addresses as non-observable. Limited to non-recursive frames and to objects under 4 KiB. |
| Polymorphization and dictionary fallback | Semantics-preserving by construction (same MIR, different instantiation strategy). |
| Removing overflow/bounds checks | Only when **proven** unnecessary, never "assumed". |

### C5. Overflow checks in release builds vs. maximum performance

**Tension.** Draft 0.1 contained a self-contradictory rule ("`@unchecked` is UB-free but undefined in value"). That rule is removed.

**Resolution.**

- Plain integer types (`u32`) **trap on overflow in every build profile**. There is no debug/release semantic split. The range engine removes the checks it can prove unnecessary.
- `wrap u32` and `sat u32` are distinct types for intentional wrapping and saturation.
- `trust "..." { assume(x < 1000) }` is the only way to give the optimizer an unproven fact. It is undefined behavior if false, and it is auditable.

**Cost.** Some residual check overhead on arithmetic-heavy code where proofs fail. `aether explain --checks` makes the cost visible. The real overhead must be measured in Phase 8; we do not promise a number in advance.

### C6. "Millions of concurrent tasks" vs. "no heavyweight runtime"

**Resolution.**

- Tasks are **stackless state machines** whose frame size the compiler computes. A small task frame is tens to hundreds of bytes.
- The scheduler is a **library** behind the `Runtime` ability, not part of the language.
- A recursive `suspend` function must put its recursive frame behind `Own[...]` explicitly. Otherwise the frame size is unbounded and compilation fails.

**Cost.** Explicit boxing for recursive async code. No preemption: a task that never suspends blocks its worker. The default runtime offers an opt-in watchdog, and the `block` effect surfaces accidental blocking.

### C7. Uncolored async vs. zero-cost

**Tension.** Compiling every `suspend` function in both a sync and an async form could double code size.

**Resolution.** Effect lowering is **demand-driven**, like monomorphization. A lowering is instantiated only if some reachable call site needs it.

**Cost.** A function that really is used both ways is emitted twice. This is the same trade-off as generics.

### C8. Monomorphization (speed) vs. binary size and compile time

**Resolution.** Monomorphization is the default.

- **Polymorphization**: functions whose code doesn't depend on the type parameter are emitted once.
- **`--opt=size`**: `some Ability` parameters switch to dictionary passing at call sites that are cold by profile, or at all of them when no profile exists.

**Cost.** Build modes produce different code. Behavior is identical, so this is acceptable under C4.

### C9. Powerful compile-time execution vs. fast, reproducible, incremental builds

**Resolution.**

- `comptime` code runs on a **deterministic MIR interpreter that emulates the target's layout**: sizes, alignment and endianness.
- It has no `io` or `nondet` effects. File embedding goes through declared build inputs only.
- It has a **fuel limit** per evaluation.
- Results are content-addressed and cached.

**Cost.** comptime code is slower than native build scripts. Heavy code generation should live in a package's `build.ae`, which is native and sandboxed with declared inputs and outputs.

### C10. Flexible ability implementations vs. long-term ecosystem coherence

**Tension.** Draft 0.1 dropped the orphan rule in favor of link-time coherence. Over a 30-year horizon, that lets a dependency upgrade break a build far from the cause.

**Resolution.** **Orphan implementations are allowed only in leaf packages** (applications and test crates), never in libraries. Libraries follow a classic orphan rule. A leaf-package orphan that conflicts with an implementation added later in a dependency produces a clear error naming both sides.

**Cost.** Library authors still face orphan friction. Wrapping types with `distinct` keeps it small.

### C11. Minimal syntax vs. visible costs

**Resolution.** Every cost or hazard is marked, and the marker is a **word** rather than a symbol:

| Marker | Meaning |
|---|---|
| `edit x` at a call site | x is mutated |
| `move x` | x is moved away |
| `at r` | allocate in region r |
| `any C` | dynamic dispatch |
| `spawn` | a new task |
| `try` | an early exit is possible |
| `trust "reason"` | an unchecked obligation |

Everything else (lifetimes, turbofish, explicit borrows, `Pin`, `.clone()` noise) is gone. One gap remains: a method receiver that is mutated (`v.push(1)`) carries no marker ([02 §4.3](02-syntax.md)).

### C12. Powerful inference vs. stable APIs and separate compilation

**Resolution.** The rule is **"inferred privately, pinned publicly."** For `export` items, the following are inferred during development and then **frozen** in the package's API manifest (`api.lock`) when a version is published:

- effects
- error sets
- view dependencies (`: str from s`)
- the return type

A change to any of these in an `export` item is a semver-visible API change, which tooling detects. The same rule acts as the incremental compilation firewall: a body edit never invalidates dependents unless pinned facts change.

**Cost.** Library authors have to review `api.lock` diffs, much like reviewing public headers.

### C13. Panic-as-abort (small, fast) vs. resilient servers

**Resolution.**

- `panic = abort` is the default. It means no unwind tables and the smallest binaries.
- `panic = unwind` is a whole-program build mode. In that mode, a `Runtime` can contain a panic at a **task boundary** and run destructors.
- `forbids panic` contracts are checked statically, for code that must never fail (interrupt handlers, allocators).

**Cost.** Two ABIs for panicking. Libraries must be unwind-safe, which the compiler checks automatically for safe code.

### C14. The roadmap order puts "ownership" in Phase 5, but the memory model shapes everything

**Resolution.** The memory model is **specified and formally modeled in Phase 1** (core calculus plus soundness argument). It is **prototyped in Phase 3** (the checker runs on the reference interpreter). Phase 5 is the *production* implementation and optimization of a design that is already settled.

---

## Part B: Defects found in Draft 0.1 and fixed

| # | Defect | Fix |
|---|---|---|
| D1 | `let` was both the binding keyword and a parameter convention | The default (read) convention now has no keyword |
| D2 | Two allocation mechanisms (`with alloc =` and `region`) whose values interacted unsafely; the word-count example leaked a scratch-region string into a heap map | **One mechanism.** Every allocator is a region, and every heap value carries its region provenance (C3) |
| D3 | Iterators and slices are references; "no stored references" made them inexpressible | **Second-class views**: local bindings plus projections, with intraprocedural liveness checks ([03 §3](03-memory.md)) |
| D4 | `^T` pointers can alias, which contradicted "every mutation is unique" | `^T` is **read-only**. Mutation through region graphs uses `Cell[T]` / `RegionCell[T]`, which the optimizer treats as may-alias |
| D5 | `par sum` over floats was non-deterministic | Fixed-shape tree reduction (C4) |
| D6 | Rust-style closure syntax `\|x\|` | `x => expr` |
| D7 | `impl` blocks copied from Rust | `Type has { }` and `Type can Ability { }` |
| D8 | Async `spawn` from synchronous code had no defined executor | `spawn` requires a `Runtime` context, which is an implicit context like regions. `main` gets the default runtime; embedded code provides one explicitly |
| D9 | Claims about the overhead of other systems were stated as fact | Replaced with targets to be measured |
| D10 | The surface syntax was largely Rust's (`fn`, `struct`, `match`, `#[...]`, `impl`-style blocks), and `&x` at a call site meant "mutated", which misleads Rust readers | New surface syntax: `edit`/`move`/`trust`/`at` words, `Type can Ability`, `when`, `@attr`, no function keyword ([02 §7](02-syntax.md)) |
| D11 | `Type { ... }` literals were ambiguous with blocks in `if x == T { }` | Construction is a call: `Point(x: 1, y: 2)` |
| D12 | A misspelled variant name in a pattern could become a catch-all binding | Case is enforced: uppercase is a variant, lowercase is a binding |
| D13 | `x as T` looked the same as C and Rust casts but trapped on loss | Checked conversion is a call: `u8(x)` |
| D14 | `select` was described as a library macro, but the language has no macros | `select` is a language form |
| D15 | `Reader.read` took its buffer as `out`, which promises that every byte is written, but a read can be short | `read` takes an `edit` buffer and returns the count |

---

## Part C: Known limitations (accepted)

- **L1. No stored borrowed references.** A parser that returns tokens borrowing the input must put the input in a region (`^str`) or use spans (`Span { start, len }`). We judge this cheaper than lifetimes for 95% of code. The remaining 5% pays some ergonomic cost.
- **L2. Shared mutable graphs need handles or cells.** A doubly linked list in safe AETHER uses a `Pool` with handles or region cells. That is the same situation as in Rust, but sanctioned and ergonomic instead of a hack.
- **L3. Effect system learning curve.** It is mitigated by inference: most users never write an effect, and only meet `uses`/`forbids` in contracts and docs.
- **L4. Two backends.** The debug and release backends can disagree on codegen bugs. Mitigation: differential fuzzing between the backends in CI.
- **L5. Proof-dependent check elimination can cause performance cliffs.** Mitigation: the solver is limited to decidable linear integer arithmetic with a fixed budget, plus `--checks` reports and CI thresholds.
- **L6. Ecosystem.** It starts at zero. Mitigation: first-class C import, a stable C ABI export, and a planned bridge to the stable-ABI subset of Rust.
- **L7. No preemptive task scheduling.** See C6.
- **L8. GPU support is a subset language.** It is not general AETHER and is deferred past 1.0.
