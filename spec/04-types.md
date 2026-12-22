# 04: Type System

The aim is strong static typing with the **smallest set of abilities that covers systems programming**. The type system has no subtyping except two kinds of widening: error sets and effect rows. It has no variance annotations, no higher-kinded types and no dependent types beyond decidable integer refinements.

## 1. Primitive types

| Category | Types | Notes |
|---|---|---|
| Integers | `i1…i128`, `u1…u128` (any width), `isize`, `usize` | Odd widths pack into bitfields inside structs. In registers they use the next power of two |
| Overflow variants | `wrap uN`, `sat uN` (and signed) | Distinct types. Plain `uN` traps on overflow in all builds ([00 C5](00-decisions.md)) |
| Floats | `f16`, `bf16`, `f32`, `f64`, `f8e4m3`, `f8e5m2` | Strict IEEE 754 by default. `fast_math { }` scopes opt in to relaxed rules |
| Fixed point | `fixed[I, F]` | For embedded DSP |
| Other | `bool`, `char` (Unicode scalar), `byte` (= `u8`), `never` | `never` is the type of `return`, `fail`, `repeat {}` without `break` |
| SIMD | `f32x4`, `f32x8`, `i8x32`, `mask8`, ... and `simd[T, N]` | Arithmetic is lane-wise. See [07 §8](07-stdlib.md) |
| Unit | `()` | |

Implicit conversions are limited to **lossless widening** (`u8` → `u16` → `u32`, `i8` → `i16`, `f32` → `f64`). Everything else is explicit: `u32(x)` (checked) or `.truncate`/`.wrap`/`.bits` (unchecked but defined).

## 2. Composite types

```aether
type Rgb { r: u8, g: u8, b: u8 }                 // product type
type Pair[A, B](A, B)                            // positional fields
type Celsius = distinct f64                       // newtype: no implicit conversion; can derive from f64's abilities
type Dir: u8 = North | East | South | West         // plain variants with an explicit tag type

type Json =                                        // algebraic data type
    | Null
    | Bool(bool)
    | Num(f64)
    | Str(String)
    | Arr(Vec[Json])
    | Obj(Map[String, Json])

(i32, str)        // tuple
[u8; 16]          // array
[u8]              // slice view (second-class)
Vec[u8]           // owned growable buffer
```

### Layout guarantees

- The default layout is unspecified. The compiler reorders fields (by size, or by profile) and packs odd-width integers.
- `@repr(C)` gives C layout. `@repr(packed)` and `@repr(align(N))` are also available.
- `@repr(stable)` gives a stable AETHER layout across compiler versions, for persisted or shared memory.
- **Niche optimization** is applied exhaustively. Invalid bit patterns (in references, handles, `bool`, `char`, range types, unused tag values) carry the discriminants of `T?` and other variant types. `Own[T]?`, `^T?`, `Handle[T]?` and `u8 in 0..=254 ?` are all the size of their payload.

## 3. Safe null handling: `T?`

```aether
find(users: [User], id: UserId): User? from users { ... }

let u = find(users, id) else { fail NotFound }
if find(users, id) is Some(u) { greet(u) }
let name = find(users, id)?.name else "anonymous"
```

`T?` is `type Option[T] = None | Some(T)`, written with `?` sugar. AETHER has no null. Raw pointers can be null only as `*T?`.

## 4. Refinement types (decidable subset)

```aether
type Percent = u8 in 0..=100
type Port    = u16 in 1..=65535

set_volume(v: Percent) { ... }

set_volume(50)                       // ✓ literal proven in range
set_volume(x)                        // ✗ E0520: cannot prove `x: u32` ∈ 0..=100
set_volume(Percent(x))               // ✓ checked conversion: traps if out of range
set_volume(try x.narrow[Percent]())  // ✓ fallible conversion: ! RangeError
if x <= 100 { set_volume(x) }        // ✓ flow-sensitive: proven by the guard
```

- A refinement is an **integer interval**, optionally related to `comptime` constants or to the `.len` of a view in scope: `usize in 0..<xs.len`.
- The prover handles **linear integer arithmetic with guards and loop induction variables** (an abstract interpretation over intervals and difference-bound matrices). Each function gets a fixed budget. The prover can't run forever and can't depend on SMT solver heuristics.
- When a proof fails, the result is a compile error (for refinement types) or a **remaining runtime check** (for indexing and overflow). It is never silent UB.

### 4.1 Branded indices

```aether
argmax(xs: [f32]): Index[xs]? {
    let Some(first) = xs.first_index() else { return None }
    var best = first                        // Index[xs]
    for i in xs.indices() {                 // i: Index[xs]
        if xs[i] > xs[best] { best = i }    // no bounds checks: the brand proves membership
    }
    Some(best)
}
```

`Index[xs]` is a zero-cost wrapper around `usize` that can be produced only by operations on `xs`. While a brand is live, `xs` is held as a view, so it can't shrink. That makes the proof sound with no runtime cost.

## 5. Abilities: AETHER's abstraction mechanism

An ability is a named set of requirements: methods, associated types and associated constants.

```aether
ability Eq { eq(self, other: Self): bool }

ability Ord: Eq {
    cmp(self, other: Self): Ordering
    max(self, other: Self): Self = if self.cmp(other) == Greater { self } else { other }   // default
}

ability Iterable {
    type Item
    each(self): Generator[Item] from self       // drives `for` loops
}

ability Zero { const ZERO: Self }

Rgb can Eq { eq(self, o: Rgb): bool = self.r == o.r and self.g == o.g and self.b == o.b }
type Rgb2 { ... } can Eq, Hash, Debug         // derive = comptime function (§7)
```

### 5.1 Using abilities: three dispatch forms

| Form | Example | Mechanism | When |
|---|---|---|---|
| Generic | `f[T: Shape](s: T)` | Monomorphization | Default; fastest |
| Opaque | `f(s: some Shape)` | Monomorphized; in `--opt=size` builds, cold call sites may use a dictionary | Library APIs that want flexibility |
| Dynamic | `f(s: any Shape)` | Fat pointer (data plus vtable) | Heterogeneous collections, plugins |

```aether
total_area(shapes: [any Shape]): f64 = shapes.map(_.area()).sum()
let shapes: Vec[Own[any Shape]] = [Own.new(Circle(r: 1)), Own.new(Square(s: 2))]
```

- **Devirtualization.** When the concrete type behind an `any` is known (by local flow or whole-program analysis of a sealed ability), calls become direct and inlinable. `@sealed ability` restricts implementations to the defining package, which enables exhaustive devirtualization (switch-based dispatch).
- **Object safety** is checked when `any C` is *used*, not when `C` is declared. Abilities with generic methods can still be used with `any`, minus the generic members.

### 5.2 Coherence

- The orphan rule applies to libraries: an `T can C` must live in the package that defines `T` or `C`.
- Leaf packages (binaries and tests) may write orphan implementations ([00 C10](00-decisions.md)).
- **Specialization**: `@specialize Vec[u8] can Hash { ... }` overrides a blanket implementation. It must be strictly more specific (checked), and it must not change the *signature* of any associated item. Ambiguity is an error.

## 6. Generics

```aether
largest[T: Ord + Copy](xs: [T]): T? = xs.reduce((a, b) => a.max(b))

type Stack[T] { items: Vec[T] }
[T] Stack[T] has {
    push(edit self, move x: T) = self.items.push(move x)
    pop(edit self): T? = self.items.pop()
}

dot[T, comptime N: usize](a: [T; N], b: [T; N]): T where T: Mul + Add + Zero {
    var acc = T.ZERO
    comptime for i in 0..<N { acc += a[i] * b[i] }     // unrolled at compile time
    acc
}
```

- Readable bounds: `[T: Hash + Eq]` inline, or a `where` clause for long lists.
- `comptime` parameters subsume const generics: any type with a comptime value (integers, strings, types, structs of those) can be a generic argument.
- Generic arguments are inferred bidirectionally. You never need to write them at a call site unless no information is available (`Vec[u8].new()` or from the expected type, as in `let v: Vec[u8] = Vec.new()`).

### 6.1 Implementation strategy

1. **Monomorphization** by default, demand-driven (only reachable instantiations).
2. **Polymorphization**: after MIR optimization, instantiations whose machine code is identical up to size and alignment are merged. Instantiations that use `T` only by size are generated once with size and alignment as runtime arguments.
3. **Dictionary fallback** (`--opt=size`) for `some C`at cold sites.
4. **Instantiation sharing across packages**: a package records which instantiations it already emitted, and downstream packages reuse them instead of re-instantiating (to reduce build time).

## 7. Compile-time evaluation

```aether
const TABLE = crc32_table()                       // any `comptime`-safe function

comptime crc32_table(): [u32; 256] { ... }

type Matrix[T, comptime R: usize, comptime C: usize] { data: [T; R * C] }

describe[T](): str = comptime when T.info {      // reflection
    Record(s)   -> "record with {s.fields.len} fields"
    Variants(v) -> "variant type with {v.cases.len} cases"
    Int(i)      -> "{if i.signed { "i" } else { "u" }}{i.bits}"
    else        -> T.name
}
```

- **Types are values at compile time.** `type` is a comptime-only type.
- **Reflection** (`T.info`) exposes fields, variants, layout and ability conformances. It exists only at comptime, so there is no runtime reflection cost unless you materialize the data into a `const`.
- `comptime for` unrolls over comptime collections, such as fields or array indices.
- `derive` is a library comptime function that maps a type to a `can` block. An empty `can Json` calls `json.derive(Self)`.
- Comptime execution is deterministic, sandboxed and fuel-limited ([00 C9](00-decisions.md)).

## 8. Type inference

- **Local, bidirectional inference** (in the spirit of Hindley–Milner, but without let-generalization) within function bodies. Parameter types are always written.
- Return types: inferred for private functions, pinned for `export` ones in `api.lock`. Writing them is still recommended.
- Literal types adapt to context, including later uses: in `let a = 1; let b: i32 = a`, `a` is an `i32`. Without any context, an integer is an `i64` and a fractional number an `f64`.
- Bare variants are looked up in the expected type first, then among all variants in scope. If several types have the variant, the compiler asks for `Type.Variant`.
- Numbers widen by themselves when no value can be lost (`i32` to `i64`). Everything else is written as a conversion, such as `u8(x)`. An argument passed as `edit` must have exactly the parameter's type, because the callee writes into it.
- Generic arguments are inferred from arguments and from the expected result type.
- **No global inference.** A function's type never depends on its call sites. This keeps error messages local and compilation parallel.

## 9. Exhaustiveness and soundness checks

| Check | Where |
|---|---|
| `when` exhaustiveness (including ranges, nested patterns and slices) | type checker |
| Every path returns a value or diverges | type checker |
| Every error is handled, passed on with `try`, or dropped with `else ()` | type checker |
| `edit` only on something that may change; `edit` written at the call | type checker |
| Definite initialization (`out` params, `var` before use) | MIR |
| Moves and use-after-move; `move` or `copy` written at the call | MIR |
| Exclusivity and view liveness | MIR |
| Region escape (R2, R3) | MIR |
| Refinement proofs | MIR (range engine) |
| Effect contracts (`forbids`) | after effect inference, over the call graph |

## 10. Compile-time constants

```aether
const MAX_CONN: u32 = 1 << 16
const BANNER = "aether/{VERSION} ({target.os}-{target.arch})"   // comptime string interpolation
const PRIMES = sieve[1000]()                                     // comptime function call
const LUT: [u8; 256] = comptime { var t = [0u8; 256]; for i in 0..<256 { t[i] = popcount(i) }; t }
```

The `target` and `build` constants expose the target triple, CPU features, endianness, pointer width and the build profile. They are the *only* way to write platform-specific code: `if comptime target.os == .linux { ... }`. The discarded branch is type-checked but not code-generated.

## 11. What the compiler checks today

`aetherc check` covers names and imports, types, generics and abilities, implementations, exhaustiveness, error handling, literal ranges, `trust`, and which variables may change. It also checks ownership ([03 §3.6](03-memory.md#36-exact-rules)): moves, `out` parameters, overlapping `edit` accesses, views that outlive their data, regions, and data shared between tasks. Ownership is checked once the types are right.

It does **not** check the following yet. Code that breaks these rules is accepted without a message:

- effects (`uses`, `forbids`, `pure`),
- refinements beyond literals: whether a computed value is in range,
- indexes that are out of bounds at compile time,
- array lengths that are computed from a type parameter, such as `[u8; 2 * N]`,
- the format after `:` in an interpolated string, except for `?`.

Limits of the ownership checker:

- It has been tested, not proven correct: with programs that must pass, programs that must fail, and randomly changed programs that the interpreter runs while watching for memory errors (`tests/oracle.rs`).
- It trusts the signatures of the std library, which has no code yet, and `trust` blocks.
- It rejects some correct code. For example, it doesn't use what a condition says about two indexes, as in `if i != j`.
- `Send` is checked by looking through the types that a task uses. `trust ability` implementations of it are ignored.

Not supported yet, and reported as errors: compile-time reflection (`T.info`), branded indices (§4.1), C imports, and packages other than `core`, `alloc` and `std`. The std library exists only as interfaces in [`compiler/std/`](../compiler/std/): signatures without code. The interpreter has stand-ins for its functions, written in Rust. Compile-time expressions are evaluated only where a type needs an integer, as in `[u8; 2 * N]`.
