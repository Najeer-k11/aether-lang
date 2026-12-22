> **Superseded.** This is the first draft, kept for history. The current specification is in [`spec/`](spec/), starting from [`README.md`](README.md). The syntax and several rules below have changed.

# AETHER: Language Design Specification (Draft 0.1)

> A systems language built on **values, regions, and effects**. You get native speed and memory safety without a garbage collector and without lifetime annotations.

---

## 0. One-page summary

| Concern | Rust's answer | AETHER's answer |
|---|---|---|
| Memory safety | Ownership + borrow checker + lifetimes | **Mutable value semantics** + **second-class references** + **inferred regions** |
| Stored references | `&'a T` in structs | Not allowed. Use **region pointers** `^T` (bulk-freed) or **handles** `Handle[T]` (generation-checked) |
| Heap | Global allocator, `Box`/`Vec` | **Allocator is an effect** that the caller supplies implicitly. Arenas are first class |
| Async | `async fn` + `Future` + coloring | **`suspend` is an effect.** One function body compiles to both sync and async |
| Errors | `Result<T,E>` + `?` | Error unions `T ! E` with **inferred error sets**, `try`, zero-cost |
| Generics | Traits + monomorphization | **Concepts** + monomorphization, with automatic **polymorphization** when you build for size |
| Compile time | `const fn`, proc macros (separate crates) | **Full-language `comptime`**: sandboxed, deterministic, cached. Types are values |
| Data layout | Manual | `layout(soa)`, hot/cold splitting, bit-width integers, niche packing, cache-line control |
| Aliasing info for the optimizer | `noalias` (historically buggy in LLVM) | **No aliasing by construction.** Every mutable parameter is provably unique |
| Bounds checks | Checked, sometimes elided | **Branded indices** and range types make most checks *provably* unnecessary |
| Realtime / embedded | `#![no_std]`, conventions | Effect contracts: `fn f() pure`, `fn isr() nopanic noalloc` are **checked by the compiler** |

**Identity in one sentence:** Rust asks you to prove that your references are safe. AETHER mostly doesn't let you build references that could be unsafe, and it makes the remaining cases (graphs, caches, arenas) explicit and cheap.

---

## 1. Philosophy

1. **Values first.** A variable *is* its value, not a pointer to one. Mutation is local and exclusive. If you can reason about an `int`, you can reason about a `Vec`.
2. **Costs are visible; ceremony isn't.** Allocation, copying, dynamic dispatch, locking, suspension and panicking all show up in the source or the signature. Lifetimes, turbofish, `.clone()` noise and `Pin` do not.
3. **The compiler knows more than the programmer has to say.** Effects, error sets, regions and parameter conventions are inferred inside a module and only *checked* at public boundaries.
4. **One language at every stage.** The same language runs at compile time, at runtime, on the CPU and on the GPU (a subset). It has no separate macro language.
5. **Predictability over peak cleverness.** There are no hidden heap allocations, no implicit deep copies, no GC pauses, no unwinding unless you opt in, and no "sufficiently smart compiler" requirements for baseline speed.
6. **Escape hatches are scoped, not global.** `unsafe` blocks carry a *reason* and an *obligation*, and tooling can audit them.

---

## 2. Syntax

### 2.1 Design rules

- Newline-terminated statements with no semicolons. Braces mark blocks.
- Types are postfix (`x: i32`). Generics use `[T]`, so the parser never meets the `<`/`>` ambiguity and needs no turbofish.
- Expression-oriented: `if`, `match` and blocks all yield values.
- `.Variant` shorthand when the type is known from context.
- Uniform call syntax: `f(x, y)` and `x.f(y)` mean the same thing.
- Pipeline operator: `data |> parse |> validate(strict: true)`.
- Named and default arguments.
- `let` declares an immutable binding. `var` declares a mutable one.

### 2.2 A first taste

```aether
module geometry

pub struct Vec3 { x: f32, y: f32, z: f32 }

pub fn dot(a: Vec3, b: Vec3) -> f32 = a.x*b.x + a.y*b.y + a.z*b.z

pub fn normalize(inout v: Vec3) {
    let len = sqrt(dot(v, v))
    if len > 0 { v.x /= len; v.y /= len; v.z /= len }
}

pub enum Shape {
    Sphere { center: Vec3, radius: f32 }
    Box    { min: Vec3, max: Vec3 }
}

pub fn volume(s: Shape) -> f32 = match s {
    .Sphere { radius: r, .. } => 4.0/3.0 * PI * r*r*r
    .Box { min, max }         => (max.x-min.x) * (max.y-min.y) * (max.z-min.z)
}
```

### 2.3 Errors

```aether
enum ParseError { Empty, BadDigit(at: usize), Overflow }

fn parse_u32(s: str) -> u32 ! ParseError {
    if s.is_empty() { fail .Empty }
    var n: u32 = 0
    for (i, c) in s.bytes().enumerate() {
        if c < '0' or c > '9' { fail .BadDigit(at: i) }
        n = n.checked_mul(10)?.checked_add(c - '0') else fail .Overflow
    }
    n
}

// The error set is inferred as ParseError | io.Error.
fn load_port(path: str) -> u16 ! _ {
    let text = try fs.read_text(path)
    try parse_u32(text.trim()) |> u16.narrow else fail .Overflow
}

// Handling
let port = load_port("port.txt") catch {
    .Empty          => 8080
    io.Error(e)     => { log.warn("io: {e}"); 8080 }
    else e          => return fail e
}
```

- `T ! E` is a tagged union. It is laid out with niches like `Option`, so `u32 ! ParseError` fits in 8 bytes.
- `! _` means "infer the error set". This is allowed for private functions and required to be explicit on `pub` ones unless the function is marked `#[open_errors]`.
- **Panics are an effect** (`panic`), not a hidden failure mode. See §5.

### 2.4 Pattern matching, ranges, slices

```aether
match packet.bytes {
    [0x7F, 'E', 'L', 'F', ..rest]   => elf.parse(rest)
    [0x4D, 0x5A, ..]                => pe.parse(packet.bytes)
    [] | [_]                        => fail .TooShort
    _                               => fail .Unknown
}

let grade = match score {
    90..=100 => 'A'
    80..<90  => 'B'
    _        => 'C'
}
```

---

## 3. Memory model: values, regions, handles

This is the heart of the language and the place where it differs most from Rust.

### 3.1 Mutable value semantics (MVS)

Every type behaves like a value. Assignment *moves* by default. Copying a non-trivial type is explicit (`copy x`). Types made only of plain data with no resources are `Trivial` and copy implicitly, like integers.

**Functions never receive raw references.** Instead, each parameter has a **passing convention**:

| Convention | Meaning | Compiles to |
|---|---|---|
| `let` (default) | read-only access for the duration of the call | pointer or register, chosen by the compiler using the size |
| `inout` | exclusive mutable access for the duration of the call | pointer, **guaranteed `noalias`** |
| `sink` | ownership is transferred into the callee | move, often in place |
| `out` | callee initializes uninitialized storage | pointer to uninitialized memory (guaranteed RVO) |

```aether
fn push_all(inout dst: Vec[i32], src: Vec[i32]) { for x in src { dst.push(x) } }

var a = [1, 2, 3]
push_all(&a, a)   // ✗ compile error: `a` is both inout and let in the same call
```

The **law of exclusivity** is the only aliasing rule: during a call, an `inout` argument cannot overlap any other argument. Because parameters are the only place references exist, the rule is local, and it needs **no lifetime annotations, ever**.

**Projections** (`subscript`s and accessors) yield temporary access that lasts until the end of the full expression:

```aether
struct Grid[T] {
    w: usize, cells: Vec[T]
    subscript (x: usize, y: usize) -> T { yield cells[y*w + x] }   // works for let, inout and sink
}

grid[3, 4].health -= 10   // in-place mutation through a projection, with no reference escaping
```

**Why this beats lifetimes for most code:** about 90% of the borrow-checker pain in Rust comes from references *stored* in structs or *returned* from functions. MVS forbids both, and the language gives you ergonomic replacements: projections, regions and handles.

### 3.2 Regions: references you *can* store

Some data structures really need internal pointers: ASTs, scene graphs, request-scoped data. For these AETHER has **region pointers**.

```aether
fn compile(src: str) -> Bytecode ! CompileError {
    region ast {                         // bump arena, freed in one go at the closing brace
        let tree: ^Expr = try parse(src) // ^Expr points into the innermost region (inferred)
        let typed = try typecheck(tree)
        codegen(typed)                   // Bytecode is a value, so it escapes; ^Expr cannot
    }
}

enum Expr {
    Num(f64)
    Add(^Expr, ^Expr)                    // a region pointer: 8 bytes, no refcount, no destructor
    Call(name: ^str, args: ^[^Expr])
}
```

Rules:

- `^T` is tied to a region. Regions are **lexical scopes or explicit objects** (`let r = Region.new(cap: 1.mib)`).
- The compiler infers *which* region a `^T` belongs to using intraprocedural provenance inference. A `^T` value may not outlive its region, and the escape check is a simple scope check, not lifetime unification.
- Functions that accept or return `^T` are **region-polymorphic** implicitly: `fn parse(src: str) -> ^Expr` means "allocate in the caller's current region". The region is an implicit context parameter (§3.4).
- Region allocation is a bump of a pointer. Region destruction runs no per-object destructors unless the type is `Drop`, in which case destructors are batched by type.
- Region pointers can form cycles freely, because the whole region dies together.

This turns the arena pattern, which in Rust is a crate plus lifetime gymnastics, into a language feature with zero annotations.

### 3.3 Handles: long-lived graphs

When objects have independent lifetimes *and* reference each other (game entities, GUI widgets, database pages), use generational handles:

```aether
let world = Pool[Entity].new()
let player: Handle[Entity] = world.insert(Entity { .. })
let target: Handle[Entity] = world.insert(Entity { .. })

world[player].target = target          // stored "reference": 8 bytes (32-bit index + 32-bit generation)
world.remove(target)
world[player].target.get(world)        // -> None: the generation doesn't match, so no use-after-free
```

`Pool` is a library type, but the compiler recognizes it. Inside a loop that does not remove from the pool, generation checks are hoisted out of the loop.

### 3.4 Allocators as an effect

Heap allocation is the `alloc` effect. The current allocator is an **implicit context value** that is passed down the call stack, compiled as an extra register argument only for functions that need it:

```aether
fn build_index(docs: [Doc]) -> HashMap[str, Vec[u32]] alloc { ... }

// The caller picks the allocator for a whole subtree
with alloc = arena { let idx = build_index(docs) ... }
with alloc = FixedBuffer(&stack_bytes) { ... }       // embedded: no global heap

// A function with no `alloc` in its signature or body *cannot* allocate: checked statically
fn hot_path(inout buf: [u8], pkt: Packet) noalloc { ... }
```

- Standard collections are parameterized by the ambient allocator. You never write `Vec[T, A]` unless you want to store the allocator explicitly.
- `Box[T]` is called `Own[T]` and has single ownership. `Rc[T]`/`Arc[T]` exist in the standard library but are rarely needed thanks to MVS, regions and handles.

### 3.5 Unsafe with obligations

```aether
unsafe(reason: "DMA buffer is pinned and lives for the whole program") {
    let p: *mut u8 = mmio.map(0x4000_0000, len: 4096)
    p.write_volatile(0x01)
}
```

- Raw pointers `*T` / `*mut T` exist only for FFI and the hardware layer.
- `unsafe` requires a reason string. `aether audit` lists every unsafe block together with its reason and the call graph that reaches it.
- **Safe-API proofs**: an `unsafe` module can export `#[sound(by: "...")]` items. Fuzzing and Miri-style interpreter checks of these items run automatically in `aether test --sanitize`.

---

## 4. Type system

### 4.1 Core types

- Integers of any bit width: `i1 … i128`, `u1 … u128` (`u3` is real and packs into bitfields). Also `isize`/`usize`.
- **Overflow policy is a type property, not a build flag**: `u32` panics on overflow in every build (checks are elided when the compiler can prove they're unnecessary). `wrap u32` wraps, `sat u8` saturates, and `u32` arithmetic inside `@unchecked { }` is UB-free but undefined in value.
- Floats `f16 bf16 f32 f64`. Fixed-point `fixed[16, 16]` for embedded.
- SIMD vectors are first class: `f32x8`, `i16x16`, `mask8`, plus `simd[T, N]` with N determined at compile time per target.
- `str` (UTF-8 slice), `String` (owned), `[T]` (slice), `[T; N]` (array), `Vec[T]`.
- `T?` is the optional type. It has niche packing, so `Own[T]?` is pointer-sized.
- **Range types**: `u32 in 0..64`. An arithmetic proof engine (linear integer arithmetic, run at compile time) checks them.

### 4.2 Concepts (AETHER's take on traits)

```aether
concept Hash { fn hash(self, inout h: Hasher) }

concept Ord: Eq {
    fn cmp(self, other: Self) -> Ordering
    fn max(self, other: Self) -> Self = if self.cmp(other) == .Greater { self } else { other }
}

// Structural opt-in: a type models a concept if it has the members AND declares it,
// or if it is derived automatically.
struct UserId(u64) is Hash, Ord, Eq auto
```

- **No orphan rule pain.** You can declare `impl Hash for TheirType` in *your* module. Coherence is enforced **per binary** at link time: two conflicting impls are a link error that names both modules, not a design-time prohibition.
- **Associated types and constants** are supported, and so are **comptime parameters** (`fn f[comptime N: usize]`), which subsume const generics.
- **Specialization** is allowed, under one rule: a specialization must be marked `#[specialize]` and be strictly more specific. Ambiguity is a compile error.

### 4.3 Dispatch choice is the caller's, not the definer's

```aether
fn render(shapes: [any Drawable]) { ... }           // dynamic: fat pointer, vtable
fn render[S: Drawable](shapes: [S]) { ... }         // static: monomorphized
fn render(shapes: [some Drawable]) { ... }          // the compiler chooses (see §7.4)
```

### 4.4 Branded indices (bounds-check elimination by types)

```aether
fn sum_pairs(xs: [f32]) -> f32 {
    var total = 0.0
    for i in xs.indices() {          // i: Index[xs], branded to this specific slice
        total += xs[i]               // no bounds check: the brand proves i < xs.len
        if let j = i.next() { total += xs[j] * 0.5 }   // next() returns Index[xs]?
    }
    total
}
```

`Index[xs]` is a zero-cost newtype over `usize` that can only be produced by operations on `xs`, and `xs` cannot be resized while a brand is live (exclusivity guarantees this). This is the "ghost of departed proofs" technique, made ergonomic.

---

## 5. Effects

Effects are the unifying mechanism for async, allocation, I/O, panics and realtime constraints.

### 5.1 Built-in effects

| Effect | Meaning |
|---|---|
| `alloc` | may allocate from the ambient allocator |
| `io` | may perform system I/O |
| `panic` | may abort the current task |
| `suspend` | may yield, which is what async means here |
| `block` | may block the OS thread (locks, blocking syscalls) |
| `unsafe` | contains unsafe operations (exported only with a `#[sound]` justification) |
| `nondet` | reads clocks, randomness or the environment |

User-defined effects with handlers (algebraic effects) are supported but compiled **only** in the "one-shot, tail-resumptive" form, which costs the same as a function call. Multi-shot continuations are deliberately excluded.

### 5.2 Inference and contracts

- Inside a module, effects are **inferred** and never written.
- `pub` functions show their *inferred* effects in generated docs and in the IDE.
- You can **pin** a contract, and the compiler checks it:

```aether
#[interrupt]
fn uart_isr() nopanic noalloc noblock { ... }      // checked against the entire call graph

fn price(order: Order) -> Money pure { ... }       // pure = no effects; enables memoization and CSE across calls
```

- **Effect polymorphism**: `fn map[T, U, e](xs: [T], f: fn(T) -> U with e) -> Vec[U] with e | alloc`.

### 5.3 Async without coloring

```aether
fn fetch_all(urls: [Url]) -> Vec[Response] ! net.Error {
    scope {                                    // structured concurrency: children cannot outlive the scope
        let tasks = urls.map(|u| spawn net.get(u))
        tasks.map(|t| try t.join())
    }
}
```

- `net.get` has the `suspend` effect. Any function that calls it inherits `suspend`, and that is *inferred*, not annotated.
- The compiler emits a **stackless state machine** for functions with `suspend` when they run on an async executor, and a **direct call** when the caller is synchronous (the executor is the "blocking" handler). **One source, two lowerings.** The function coloring problem disappears because the color is a type-level effect, not a different function.
- Futures are not self-referential objects the user can observe, so AETHER has **no `Pin`**. State-machine frames are compiler-owned and either immovable or relocated by the compiler.
- Cancellation is cooperative and structured: when a scope exits, its children are cancelled at their next suspension point, and destructors run.

---

## 6. Concurrency and parallelism

### 6.1 Data-race freedom

Because of MVS, a value is either *owned* by one task or *shared immutably*. Shared mutation needs explicit types:

| Type | Use |
|---|---|
| `Shared[T]` | immutable, atomically refcounted |
| `Mutex[T]`, `RwLock[T]` | the `block` effect; access by closure, so a guard cannot escape |
| `Atomic[T]` | lock-free primitives with explicit memory orderings |
| `Channel[T]` | bounded MPMC; a `sink` send moves the value |
| `Isolated[T]` | a whole object graph (including regions) transferred between threads in O(1) |

Concepts `Send` and `Sync` are inferred structurally, as in Rust. `Isolated[T]` is new: it lets you move a region full of `^T` pointers to another thread, which is impossible to express safely in Rust without unsafe code.

### 6.2 Data parallelism

```aether
// Parallel for: the work-stealing scheduler, chunk size and grain are tuned automatically
par for i in 0..<n { out[i] = f(input[i]) }

// Parallel reduction, with the associativity of + required by concept
let total = par sum(x * x for x in samples)

// Explicit SIMD loop: the compiler MUST vectorize it or report why it couldn't
simd for (a, b, inout c) in zip(xs, ys, &zs) { c = a.mul_add(b, c) }
```

`par for` bodies are checked for disjointness. Each iteration may write only `out[i]`-style partitions (projections indexed by the loop variable) or task-local data. Overlapping writes are rejected at compile time.

### 6.3 Scheduling

- The runtime is **optional and pluggable**. `std.rt.WorkStealing` is the default for applications. `std.rt.SingleThread` suits embedded and WASM. `std.rt.ThreadPerCore` suits databases and networking (shared-nothing, io_uring).
- Task frames are allocated from per-core slabs. Spawning a task costs no global allocation.

---

## 7. Compile-time computation and metaprogramming

### 7.1 `comptime`: the whole language at compile time

```aether
comptime fn crc_table() -> [u32; 256] {
    var t: [u32; 256] = [0; 256]
    for i in 0..<256 {
        var c = u32(i)
        for _ in 0..<8 { c = if c & 1 != 0 { 0xEDB88320 ^ (c >> 1) } else { c >> 1 } }
        t[i] = c
    }
    t
}
const CRC_TABLE = crc_table()        // evaluated once, cached by the incremental engine
```

- The compile-time interpreter runs the *same* MIR as codegen, so compile-time and runtime semantics never diverge.
- It is **sandboxed and deterministic**: no `io` or `nondet` effects unless the build manifest grants them (for example, `embed("schema.sql")`).
- Results are **content-addressed and cached** across builds and machines (shared build cache).

### 7.2 Types as values and reflection

```aether
comptime fn Matrix(T: type, R: usize, C: usize) -> type = struct {
    data: [T; R*C]
    subscript (r: usize in 0..<R, c: usize in 0..<C) -> T { yield data[r*C + c] }
}

fn to_json[T](v: T, inout w: Writer) io {
    comptime match T.info {
        .Struct(s) => {
            w.put('{')
            inline for (i, f) in s.fields.enumerate() {      // unrolled at compile time
                if i > 0 { w.put(',') }
                w.put_str("\"{f.name}\":"); to_json(v.[f], &w)
            }
            w.put('}')
        }
        .Int | .Float => w.put_num(v)
        .Enum(e)      => ...
    }
}
```

- `derive` is just a comptime function: `struct User is derive(Json, Hash, Debug) { ... }`.
- **Hygienic AST macros** exist for syntax extension (`sql!`, `html!`), but they are ordinary AETHER functions over a typed `Syntax` tree, defined in the same package. There are no separate proc-macro crates and no token soup.

### 7.3 Compile-time checked DSLs

```aether
let q = sql!(db, "SELECT id, name FROM users WHERE age > {min_age}")
// The query is checked against the schema embedded at compile time.
// q: Query[Row { id: i64, name: str }], parameterized and injection-safe.
```

### 7.4 Generics code-size control

Monomorphization is the default, but the compiler also does **polymorphization**: when a generic function's machine code doesn't depend on `T` beyond its size and alignment, it is emitted once. With `--opt=size` (embedded), `some Concept` parameters fall back to dictionary passing whenever the profile says the call isn't hot. **You choose the trade-off per build, not per line.**

---

## 8. Performance architecture: why it can beat Rust and C++

To be clear first: no language is magically faster. AETHER's advantages come from **giving the optimizer facts that C++ cannot express and Rust expresses only partially**, and from **making the fast pattern the default pattern**.

### 8.1 Aliasing by construction

Every `inout` parameter is unique, and every `let` parameter is immutable for the duration of the call. The compiler emits `noalias`/`restrict` on **every** pointer parameter, and does it soundly, because there is no `&` aliasing through `Cell`-like interior mutability without an explicit `Shared`/`Atomic` type. This enables load/store forwarding, LICM and vectorization that C++ compilers must give up on.

### 8.2 No hidden copies, guaranteed in-place construction

- `out` parameters and `sink` returns give **guaranteed** RVO/NRVO. Large structs are never copied through the stack on return.
- `Own[T].new(BigStruct { ... })` constructs directly in the heap. This addresses the "box a large array and overflow the stack" problem Rust has.
- Moves are bitwise, and a moved-from value has no destructor. AETHER needs no drop flags on most paths because static move tracking is exact (no conditional drop flags in the generated code unless a move is conditional).

### 8.3 Data layout control

```aether
#[layout(soa)]
struct Particle { pos: Vec3, vel: Vec3, mass: f32, #[cold] debug_name: String }

var ps: Vec[Particle] = ...          // stored as separate pos[], vel[], mass[] arrays, plus a cold side table
par for p in &ps { p.pos += p.vel * dt }   // touches only pos and vel: perfect cache streaming
```

- `layout(soa)`, `layout(aosoa: 8)`, `#[cold]`/`#[hot]` field splitting, `align(cache_line)`, and `#[no_false_sharing]` padding between atomics.
- **Field reordering by profile.** PGO can reorder fields in non-`#[repr(C)]` structs to put hot fields together.
- Enum layout uses niche filling across *all* invalid bit patterns, including range types, `u3` fields and alignment padding.

### 8.4 Checks that are proved away, not trusted away

- Branded indices and range types remove bounds checks *by proof*.
- Overflow checks are on in release builds, and the range engine removes most of them. In benchmarks of similar systems (for example Swift's checked arithmetic plus LLVM range analysis), a well-engineered pipeline keeps overhead in the low single-digit percent. That is the target, and it must be *measured*.
- The compiler reports the checks it couldn't prove: `aether explain --checks hot.ae` lists every remaining bounds or overflow check, ordered by profile weight.

### 8.5 Target-aware code generation

- **Multi-versioning** for each function: `#[target_clones(x86_64_v2, x86_64_v4, neon, sve2)]`, dispatched once at load time through IFUNC.
- `simd[T, N]` with `N = target.simd_width[T]` resolved at compile time per clone.
- Explicit `prefetch`, `likely`/`unlikely`, `#[branchless]` (which forces select/cmov), and `#[unroll(4)]`, all checked so that if they can't be honored you get a diagnostic.
- **Profile-guided by default in release.** `aether build --release` uses the last `aether bench` or production profile when one exists.

### 8.6 Zero runtime when you want it

A freestanding AETHER binary needs no runtime initialization, no unwinding tables (panic means abort by default, and unwinding is an opt-in `panic = unwind` build mode), no TLS unless you use it, and no global constructors (only `comptime` constant initialization).

---

## 9. Compiler architecture: `aetherc`

```
             ┌───────────────────────────────────────────────────────────┐
 source ───► │ Lexer/Parser (lossless CST, error-tolerant, incremental)  │
             └───────────────┬───────────────────────────────────────────┘
                             ▼
             ┌───────────────────────────────────────────────────────────┐
             │ Query engine (demand-driven, fine-grained, content-hashed)│ ◄── IDE (LSP) uses the same queries
             └───────────────┬───────────────────────────────────────────┘
                             ▼
   AST ─► Name resolution ─► Type & concept checking ─► Effect inference
                             ▼
        AIR  (Aether IR: high-level, typed, effects, conventions, regions)
          │  • exclusivity checking   • region escape analysis
          │  • move/init checking     • range/brand proof engine
          ▼
        MIR  (SSA, explicit moves/drops, comptime interpreter runs here)
          │  • inlining (cost model aware of effects)   • polymorphization
          │  • devirtualization                          • SoA transforms
          │  • async state-machine lowering              • check elimination
          ▼
        ┌──────────────┬──────────────────┬──────────────────────┐
        │ Fast backend │ LLVM backend     │ GPU backend (SPIR-V/ │
        │ (copy-and-   │ (release, LTO,   │  PTX via MLIR, for   │
        │  patch, debug│  PGO, BOLT)      │  #[kernel] subset)   │
        │  builds)     │                  │                      │
        └──────────────┴──────────────────┴──────────────────────┘
```

Key decisions:

1. **Query-based and incremental from day one**, in the style of Salsa or rust-analyzer. The compiler and the language server are the same program.
2. **Parallel front end.** Modules are the unit of parallelism, and type checking is per function after signatures are resolved. Because private items have inferred effects and error sets but public items have pinned ones, **changing a function body never invalidates downstream modules** unless its public signature changes.
3. **Two backends.** Debug builds use a copy-and-patch / Cranelift-class backend aiming for **< 1 s incremental rebuilds** on large projects. Release builds use LLVM with LTO, PGO and post-link optimization.
4. **The checking passes are designed to be linear.** Exclusivity is checked per call site, region escape is a scope check, and effect inference is a single SCC pass over the call graph. The goal is never to have an analysis with exponential worst-case behavior on the hot path of compilation.
5. **Bootstrapping:** stage 0 is written in Rust, and the compiler self-hosts once AIR and MIR are stable (milestone M3).

### 9.1 Diagnostics as a feature

```
error[E0412]: `cells` is mutated while a branded index into it is live
  ┌─ world.ae:41:9
  │
38│     for i in cells.indices() {
  │         - `i` is branded to `cells` here
41│         cells.push(spawn_cell())
  │         ^^^^^^^^^^^^^^^^^^^^^^^^ `push` may reallocate `cells`, invalidating `i`
  │
  = help: collect new cells into a separate Vec and append after the loop:
          var born = Vec.new()
          ...
          cells.append(sink born)
```

Every error has an `aether explain E0412` entry with a runnable example, and **machine-applicable fixes** for IDEs and LLM agents.

---

## 10. Tooling

A single binary, `aether`:

| Command | Purpose |
|---|---|
| `aether new / build / run / test / bench` | the usual |
| `aether fmt` | one canonical style with no configuration |
| `aether doc` | docs that show **inferred effects, error sets and layout (size and alignment)** for each type |
| `aether audit` | unsafe inventory, effect contract report, dependency capability report |
| `aether explain --checks / --layout / --asm fn_name` | performance introspection: remaining checks, struct layouts, annotated assembly |
| `aether fuzz` | coverage-guided fuzzing built in, with `#[fuzz]` test functions |
| `aether cross --target thumbv7em` | cross-compilation with bundled LLD and libc shims |

**Package capabilities.** A dependency declares the effects it may use (`io`, `unsafe`, `nondet`). A logging library that suddenly starts using `io.net` fails the build until you approve the change. This is supply-chain defense at the type level.

**C/C++ interop.** `import c "zlib.h"` parses headers through an embedded Clang and generates bindings at compile time, so there is no bindgen step. Opaque C++ classes are supported through a C++ shim generator.

---

## 11. Domain profiles

| Domain | Relevant features |
|---|---|
| **Embedded** | `noalloc`/`nopanic` contracts, `u1…u31` bitfields, `#[interrupt]`, MMIO register types generated at comptime from SVD files, `--opt=size` polymorphization, no runtime |
| **Operating systems** | freestanding mode, `asm!` with typed operands, `#[naked]`, page-table types with range-checked fields, regions per request or per syscall |
| **Game engines** | `layout(soa)`, `Pool`/`Handle` ECS, `par for`, SIMD types, per-frame `region frame { }` arenas, hot reload in debug builds (fast backend + stable ABI for `#[reloadable]` modules) |
| **Databases** | `ThreadPerCore` runtime with io_uring, `Isolated[T]` page transfer, `align(cache_line)`, explicit prefetch, branded page indices |
| **AI infrastructure** | `#[kernel]` GPU subset, `bf16`/`f16`/`fp8` types, tensor shapes as comptime values (`Tensor[f16, [B, 128, 64]]` with shape errors at compile time), zero-copy FFI to CUDA and Python |
| **Networking** | `suspend` effect without coloring, zero-copy `[u8]` projections, compile-time protocol parsers |

---

## 12. A complete example: concurrent word count

```aether
module wordcount

import std.{fs, io, par, HashMap}

pub fn main() -> () ! _ {
    let paths = std.args().skip(1).collect()

    let counts = par map_reduce(
        paths,
        map:    |p| count_file(p),
        reduce: |sink a, b| { for (w, n) in b { a.entry(w).or(0) += n }; a },
    )

    var top = counts.into_vec()
    top.sort_by(|a, b| b.1.cmp(a.1))
    for (word, n) in top.take(10) { io.println("{n:>8}  {word}") }
}

fn count_file(path: str) -> HashMap[String, u64] ! io.Error {
    region scratch {                                  // per-file scratch, freed in one go
        let text = try fs.read_text(path)             // allocated in `scratch`
        var m = HashMap.new() with alloc = global     // the result outlives the region
        for w in text.split_whitespace() {
            m.entry(w.to_lowercase()).or(0) += 1
        }
        m
    }
}
```

There are no lifetimes, no `Arc<Mutex<…>>`, no `async` keyword and no `.clone()`. Allocation scopes are explicit, and the compiler rejects a `String` from `scratch` escaping into `m`.

---

## 13. Honest comparison and risks

**Where AETHER plausibly wins over Rust**

- Learning curve and refactoring friction: no lifetimes, and no `Pin`.
- Arena-heavy and graph-heavy code (compilers, ASTs, ECS) gets *better* ergonomics with equal or better speed.
- Data-oriented performance: SoA and hot/cold splitting as attributes instead of rewrites.
- Compile-time programming: one language instead of `macro_rules!`, proc macros and `const fn`.
- Async: no coloring, no `Pin`, structured by default.
- Static realtime and allocation guarantees.

**Where it ties or loses**

- **Expressiveness of stored references.** Some zero-copy patterns, like a parser returning `&str` slices into its input, need a region or an index-based design instead of a plain borrow. MVS deliberately gives this up. Mitigation: `^str` into an input region, and slice handles.
- **Effect inference vs. separate compilation.** Inferred private effects are fine, but pinned public contracts add API surface. Getting the defaults right is a research-level design risk.
- **Link-time coherence** (no orphan rule) can surface conflicts late, in a dependency upgrade. Mitigation: `aether audit` reports conflicts in CI before release.
- **Proof engine predictability.** If bounds-check elimination depends on a solver, small code changes could cause performance cliffs. Mitigation: the solver is restricted to decidable linear arithmetic with a fixed budget, and `--checks` reporting with CI thresholds catches regressions.
- **Ecosystem.** Rust has more than a decade of crates. Excellent C interop is the bridge, and Rust interop through `extern "rust-abi-stable"` is planned.

**Prior art this design builds on, to be credited and studied:** Hylo/Val (mutable value semantics), Swift (exclusivity, effects-lite), Cyclone and MLKit (regions), Vale (generational references), Zig (comptime, explicit allocators), Koka and OCaml 5 (effects), Pony (isolation capabilities), Jai (SoA), Mojo (SIMD-first types), Rust (everything else).

---

## 14. Roadmap

| Milestone | Scope | Exit criterion |
|---|---|---|
| **M0: Core semantics** | Formal model of MVS + regions + exclusivity (in Lean or Coq for the core calculus) | Soundness proof sketch for the core calculus |
| **M1: Bootstrap compiler** | Parser, types, concepts, conventions, MIR interpreter (Rust host) | Runs the test suite in the interpreter |
| **M2: Native codegen** | LLVM backend, regions, error unions, `comptime` | Beats or matches C on the Benchmarks Game subset |
| **M3: Self-hosting** | Compiler rewritten in AETHER | Stage 2 compiles stage 3 byte-identically |
| **M4: Effects + async** | Effect inference, `suspend` dual lowering, structured concurrency, runtimes | HTTP server within 5% of a Rust/Tokio equivalent |
| **M5: Performance layer** | SoA, branded indices, range engine, PGO default, multiversioning | Published benchmarks against Rust and C++ on 10 real workloads |
| **M6: Ecosystem** | Package manager, capabilities, C import, LSP, fuzzing | 3 non-trivial external projects (an embedded firmware, a game, a database) |

---

## Appendix A: Grammar sketch (EBNF excerpt)

```ebnf
module      = "module" path { item } ;
item        = [ "pub" ] ( fn_decl | struct_decl | enum_decl | concept_decl
                        | impl_decl | const_decl | import_decl ) ;
fn_decl     = [ "comptime" ] "fn" ident [ generics ] "(" [ params ] ")"
              [ "->" type [ "!" error_set ] ] { effect } ( block | "=" expr ) ;
params      = param { "," param } ;
param       = [ "let" | "inout" | "sink" | "out" ] ident ":" type [ "=" expr ] ;
generics    = "[" generic { "," generic } "]" ;
generic     = [ "comptime" ] ident [ ":" bound ] ;
effect      = ident | "no" ident | "with" effect_row ;
type        = path [ "[" type_args "]" ] | "^" type | "*" ["mut"] type
            | "[" type [ ";" expr ] "]" | type "?" | "any" bound | "some" bound
            | int_type "in" range ;
stmt        = "let" pattern [ ":" type ] "=" expr
            | "var" pattern [ ":" type ] "=" expr
            | "region" ident block
            | "with" ident "=" expr block
            | expr ;
expr        = ... | "try" expr | expr "catch" match_arms | "fail" expr
            | "par" ( for_expr | call ) | "simd" for_expr | "scope" block
            | "spawn" expr | expr "|>" expr ;
```

## Appendix B: Keyword list

`module import pub fn let var const comptime struct enum concept impl is auto type`
`if else match for in while loop break continue return yield`
`try catch fail`
`let inout sink out`
`region with scope spawn par simd`
`unsafe any some`
`pure noalloc nopanic noblock`
