# 03: Memory Model

## 1. Overview: five tools, one rule

| Tool | When to use it | Cost |
|---|---|---|
| **Values** (stack or inline) | Default for everything | Zero |
| **Views** (second-class references) | Read or mutate data you don't own, temporarily | One pointer, `noalias` |
| **Own / collections** | Heap data with a single owner | One allocation; free at last use |
| **Regions** | Many objects with a shared lifetime; cyclic structures | Bump allocation, bulk free |
| **Handles** (`Pool[T]`) | Long-lived graphs with independent object lifetimes | Index plus generation check (usually hoisted) |
| *(rare)* `Rc` / `Shared` | Truly shared ownership with an unknown last user | Refcount |
| *(audited)* raw pointers | FFI, hardware, allocator internals | `trust` |

**The one aliasing rule (the Law of Exclusivity).** At any program point, a piece of memory is either
(a) accessible through **any number of read-only paths**, or
(b) accessible through **exactly one mutable path**.

AETHER enforces this with *local* reasoning only. No analysis crosses a function boundary except through signatures.

## 2. Values, moves, copies, destruction

### 2.1 Moves

```aether
var a = Vec[i32].new()
a.push(1)
let b = a            // move: `a` is now uninitialized
print(a.len)         // ✗ E0301: `a` was moved on line 3
                     //   help: write `copy a` to duplicate the vector
let c = copy b       // explicit deep copy (requires Copy)
```

- A type is **`Trivial`** if it has no destructor and contains no owned heap data. Integers, floats, plain structs of trivial fields, views and handles are all trivial. Trivial types copy implicitly, because copying them *is* moving them (a bit copy).
- A non-trivial type moves on assignment. `copy x` calls the `Copy` ability explicitly. **AETHER never deep-copies implicitly.**
- A moved-from variable can be reassigned (`a = Vec.new()`).

### 2.2 Deterministic destruction

- A type with cleanup implements `Drop`: `File can Drop { drop(move self) { sys.close(self.fd) } }`.
- Destruction happens at the **end of the owner's scope, in reverse declaration order**, or at the point of a move into a consuming function (`move`).
- `drop(x)` ends the lifetime early. It is an ordinary function with a `move` parameter.
- **Drop flags** exist only for *conditionally* moved values (moved on some paths but not others). In that case the compiler uses one stack bit and reports it in `aether explain --drops`. Unconditional cases are resolved statically.

### 2.3 Automatic stack allocation and escape analysis

- Values live **inline**: on the stack, in registers, or inside their containing value. There is no implicit boxing.
- `Own[T]` puts a value on the heap. If escape analysis proves an `Own[T]` doesn't leave the function, the frame is non-recursive, and `size_of[T] ≤ 4 KiB`, the compiler **promotes it to the stack**. This is legal because allocation count and addresses are not observable behavior ([06 §2](06-compiler.md)).
- `Vec[T].with_capacity(n)` with a compile-time `n` and no escape can likewise be promoted.
- **Guaranteed in-place construction.** `Own.new(BigState(...))` constructs directly in heap memory. Return values of type `T` are written into the caller's destination slot (the `out` convention is implicit for returns larger than two registers). Large values are never copied through the stack.

## 3. Views: second-class references

### 3.1 Parameter conventions

| Convention | Caller writes | Callee gets | Guarantee | Lowering |
|---|---|---|---|---|
| *(default)* read | `f(x)` | read-only view of `x` | nobody mutates `x` during the call | by value if ≤ 2 registers and `Trivial`, else pointer |
| `edit` | `f(edit x)` | exclusive mutable view | no other path to `x` exists during the call | pointer, `noalias` |
| `move` | `f(move x)` or `f(temp())` | ownership | caller can't use `x` afterwards | move (often in place) |
| `out` | `f(edit x)` | uninitialized storage that must be written | callee initializes it exactly once | pointer to uninitialized memory |

At each call site, the exclusivity checker verifies that an `edit` argument doesn't overlap any other argument:

```aether
swap(edit a[i], edit a[j])          // ✗ E0410: two edit projections of `a` may overlap
a.swap(i, j)                // ✓ a method with one `edit self`
let (x, y) = a.split_edit(mid)  // ✓ projections proven disjoint by the API
```

### 3.2 Local view bindings

Inside one function, you can bind a view to a local name:

```aether
process(edit doc: Document) {
    let title = doc.header.title          // read view (no copy)
    print(title)
    doc.header.title = "new"              // ✓ `title` is dead here (last use was above)

    let body = doc.body.as_slice()        // read view
    doc.body.push(x)                      // ✗ E0412: `doc.body` mutated while view `body` is live
    print(body.len)                       //   (`body` is used here)
}
```

The checker is **intraprocedural liveness over MIR**, with no named lifetimes and no unification across functions. A view binding is live from its creation to its last use. A conflicting access during that range is an error.

**View rules.**

| # | Rule |
|---|---|
| V1 | A view can't be stored in a field of a non-`view` type. |
| V2 | A view can't be captured by an `escaping` closure or sent to another task. A `scope`'d `spawn` is the exception (§6.2). |
| V3 | A view can be **returned** only if it derives from parameters. The compiler infers the derivation set and shows it as `: T from p` (§3.3). |
| V4 | A view can't outlive the variable or region it projects from (a lexical scope check). |

### 3.3 Returning views

```aether
first_word(s: str): str {          // inferred: `: str from s`
    let i = s.find(' ') else s.len
    s[..<i]
}

longest(a: str, b: str): str = if a.len >= b.len { a } else { b }   // inferred: from a, b

let w = first_word(line)                // `w` is a view of `line`; `line` can't change while `w` is live
```

This plays the role of Rust's lifetime elision, but it is **always inferred from the body** and never written in private code. For `export` functions, the derivation set is pinned in `api.lock` ([00 C12](00-decisions.md)). You can also write it out (`: str from s`) as documentation.

### 3.4 Projections (`subscript`)

A subscript is a coroutine that yields a view for the duration of the using expression or binding. One definition works for read, `edit` and `move` access:

```aether
[T] Grid[T] has {
    subscript(x: usize, y: usize): T { yield self.cells[y * self.w + x] }
}

grid[3, 4].hp -= 10           // edit projection, in place
let c = grid[1, 1]            // read view (or a copy if T is Trivial)
```

Iterators are projections too. `for edit x in xs` drives a compiler-known generator that yields an `edit` projection of each element. Iterator adapters (`map`, `filter`, `zip`, `take`) are **second-class generator pipelines**, fused into a single loop at MIR level. Fusion is **guaranteed**, not an optimization hope.

### 3.5 View types

```aether
view type Token = Ident(str) | Number(f64) | Op(char) | Eof
view type Lexer { src: str, pos: usize }

Lexer has {
    new(src: str): Lexer = Lexer(src, pos: 0)      // from src
    next(edit self): Token { ... }                    // returned Token derives from self.src
}
```

A `view` type may contain views and is itself second-class: rules V1 to V4 apply to it. This allows **zero-copy lexers, parsers over borrowed input, and iterator structs without lifetimes**. The limit is that you can't collect view types into a heap collection (`Vec[Token]` is rejected). For that, use a region (§4) and `^str`.

### 3.6 Exact rules

These are the rules `aetherc` applies. Details that the sections above leave open are settled here.

**Who owns a value**

| Code | Result |
|---|---|
| `let b = a` (a whole variable) | `a` moves |
| `let t = d.title`, `let x = xs[0]` | a view |
| `let t = move d.title` | the field moves; the rest of `d` stays usable |
| `var t = d.title` | error: a `var` needs its own value, so write `copy` or `move` |
| `return x`, the last expression, `x` in an assignment or a list | moves if this function owns `x`, otherwise a view (an error where the value must be kept) |
| `f(x)` where the parameter is `move`, `Type(x)` | error: write `move x` or `copy x` |
| `when x { Some(s) -> ... }` | `s` is a view into `x` |
| `when move x { Some(s) -> ... }`, `when make() { ... }` | `s` owns its part |

- `move x` is an expression, like `copy x`. It can't take an element out of a container, a part out of a type with `Drop`, or anything that belongs to someone else.
- A guard (`Some(s) if ...`) only looks at `s`. The value moves once the arm is chosen.
- A temporary in a `let` lives until the end of the enclosing block, so `let s = make().as_str()` is valid. In a statement that is only an expression, temporaries and an unused result are freed at the end of the statement.
- If one branch of an `if` or `when` gives a view, the whole result is a view. A function can't return a view on one path and a new value on another. (`None` counts as either.)
- `move`, `edit` and views follow fields separately: `swap(edit d.title, edit d.other)` is fine. Two elements count as different only if both indexes are literals.

**Signatures**

- A function with a body needs no `from`. The compiler infers it, and checks one that is written.
- A library interface or an ability method has no body, so its signature decides. With `from`, the result is a view. Without it, the result is a value of its own. An implementation that returns a view, or keeps a view of a parameter, must match its ability.
- `Stream[T]` is a generator whose items last only until the next one, such as `reader.lines()`.

**Where views can't go.** Heap containers (`Vec`, `Map`, `Own`, `Mutex`, `Channel`, ...) can't hold them, and neither can fields of ordinary types. Optionals, tuples, arrays, `view` types and generators can.

**Closures** use variables in place. One that is returned or stored takes over what it uses. A closure can't move a captured variable away, because it may run again. It can't return a view of its parameter either, unless the callee's signature allows that, as for `xs.map(d => d.title)`.

**Tasks.** Everything a task uses counts as in use until its `scope` ends. A task can take a variable over with `move`, and gets a copy of trivial `let` variables. A `spawn` outside a `scope` can use only data that it owns. In `par for i in ...`, outer data may be changed only at `xs[i]`.

**Regions.** A `spawn` body allocates on the heap by default, because a region has no lock.

## 4. Regions

### 4.1 Every allocation belongs to a region

A **region** is an allocator with a lexical or object lifetime. Every heap-owning value has a **provenance** `at r`, which is part of its type and almost always inferred.

| Region | Lifetime | Free strategy |
|---|---|---|
| `heap` | program | per-object (general-purpose allocator; default) |
| `region r { }` | lexical block | bulk, at the closing brace |
| `region r = Region.over(backing) { }` | lexical block, custom backing (fixed buffer, pages, huge pages) | bulk |
| `let r = Region.new()` | object; owned like a value, may be moved or sent as `Isolated` | bulk, when the object is dropped |

```aether
handle(req: Request): Response ! HttpError {
    region scratch {                                // all allocations below default to `scratch`
        let body = try req.read_body()              // Vec[u8] at scratch
        let doc  = try json.parse(body)             // Json at scratch, with internal ^ pointers
        let name = doc["user"]["name"].as_str()     // view into doc
        Response.ok("hello {name}" at heap)           // explicitly placed on the heap, so it escapes
    }                                               // scratch freed: one pointer reset
}
```

**Provenance rules.**

| # | Rule |
|---|---|
| R1 | Inside `region r { }`, allocation defaults to `r`. Outside any region block, the default is `heap`. |
| R2 | A value of provenance `r` can't be live after `r` ends (a scope check). |
| R3 | A value of provenance `r` can't be moved **into** a value of a different provenance `s` (for example, pushing a `String at scratch` into a `Vec[String] at heap`). Write `copy x at s` to re-allocate it. |
| R4 | `expr at r` evaluates `expr` with allocation directed to `r`. |
| R5 | Values of a region provenance are not `Send`. Only a whole region object can cross threads, as `Isolated[...]`. |

Because provenance is static, the compiler knows at every `drop` which allocator to call (or that nothing needs calling: arena frees are no-ops). **Values never store allocator pointers.**

Functions that allocate (`uses alloc`) receive the current allocation region as an implicit argument. It is passed only to those functions, and the parameter is visible in the signature.

### 4.2 Region pointers `^T`

Inside a region, objects can point at each other freely, including in cycles:

```aether
type Expr =
    | Num(f64)
    | Var(^str)
    | Bin(op: char, l: ^Expr, r: ^Expr)
    | Let(name: ^str, val: ^Expr, body: ^Expr)

region ast {
    let e: ^Expr = ^Bin('+', ^Num(1), ^Num(2))   // `^Ctor(...)` allocates in the current region
    eval(e)
}
```

- A `^T` is a thin pointer: 8 bytes, no refcount, no destructor.
- A `^T` is **read-only** ([00 D4](00-decisions.md)), so aliasing `^T`s never break exclusivity. To mutate region graphs, use `RegionCell[T]` (for trivial `T`: get and set) or `RegionLock[T]`. The optimizer treats these as may-alias, the same way it treats `UnsafeCell` in Rust.
- A type that contains `^T` has implicit provenance tied to that region and follows R2 and R3.

### 4.3 Destructors in regions

When an allocated type needs `Drop` (it owns a file, or a `heap` string), the region records it in a **per-region drop list** at allocation time. At region end, destructors run in reverse allocation order, before the memory is released. Regions that contain only trivial types do zero work at exit.

### 4.4 Region performance contract

- Allocation is a pointer bump plus a bounds check against the current chunk. A slow-path call fetches a new chunk.
- Freeing is O(number of chunks) plus the drop list.
- Chunk sizes grow geometrically. Custom backings (`FixedBuffer`, `PageAllocator`, `HugePages`) implement `RegionBacking`.
- `Vec` growth inside a region is an in-place extend when the vector is the last allocation; otherwise it copies (the old block is wasted until region end). `aether explain --regions` reports waste.

## 5. Handles

```aether
type Entity { pos: Vec3, target: Handle[Entity]? }

var world = Pool[Entity].new()
let a = world.insert(Entity(pos: Vec3.ZERO, target: None))
let b = world.insert(Entity(pos: Vec3.ONE, target: Some(a)))
world.remove(a)
world[b].target?.get(world)     // → None: the generation doesn't match, so no use-after-free
world[a]                        // traps (or use `world.get(a)` → T?)
```

- `Handle[T]` is 8 bytes (a 32-bit index plus a 32-bit generation). Configurable: `Pool[T, Index = u16, Gen = u16]`.
- Generation checks are **hoisted out of loops** that don't call `remove` on the pool. The compiler knows this through `Pool`'s effect annotations.
- `Pool` is a standard library type with no special language support beyond those annotations.

## 6. Ownership across threads

### 6.1 Send and Sync

These abilities are inferred structurally. A type is `Send` if it can be moved to another thread, and `Sync` if a read view of it can be shared across threads. Views, `^T`, `Rc` and values of a region provenance are not `Send`.

### 6.2 Scoped tasks may borrow

```aether
sum_halves(xs: [f64]): f64 {
    let (l, r) = xs.split_at(xs.len / 2)
    scope {
        let a = spawn l.sum()      // ✓ read views may enter scoped tasks: the scope joins before `xs` can change
        let b = spawn r.sum()
        a.join() + b.join()
    }
}
```

A `scope` block can't exit before its tasks finish. Exclusivity holds across the spawned tasks, the same way it holds across call arguments, so read views can be shared and `edit` views can be split disjointly.

### 6.3 Isolated

`Isolated[T]` wraps a value together with every region it references, and proves that nothing outside points into it. Moving an `Isolated` to another thread is O(1). This is how a parsed request (regions full of `^T` pointers) moves from an I/O thread to a worker thread.

## 7. Unsafe

```aether
trust "ptr comes from mmap with len >= 4096; no other alias exists" {
    let p: *var u8 = os.mmap(null, 4096, ReadWrite, Private | Anonymous)
    p.offset(10).write(0xFF)
}
```

- The operations that require `trust` are: dereferencing raw pointers (`*T`, `*var T`), calling `extern` functions, `assume(...)`, accessing mutable statics, implementing `trust ability`s (`Send`, `Sync`, `RegionBacking`), inline `asm`, and `transmute`.
- The reason string is required. `aether audit` reports every trust block with its reason and the public APIs that reach it.
- A safe function containing `trust` asserts that it is **sound** for every safe caller. `aether test --sanitize` runs these paths under the MIR UB checker (which checks provenance, alignment, aliasing and initialization) and under ASan or TSan.

## 8. What the compiler decides, and how to see it

| Decision | Inputs | How to inspect |
|---|---|---|
| By-value vs. by-pointer for read parameters | size, `Trivial` | `aether explain --abi f` |
| Stack promotion of `Own` and `Vec` | escape analysis, size, recursion | `--allocs` |
| Region of each allocation | lexical region, `at r` | `--regions` |
| Drop points and drop flags | MIR move analysis | `--drops` |
| Remaining bounds and overflow checks | range engine | `--checks` |
| Generation checks hoisted | pool effects | `--checks` |

## 9. Comparison with Rust

| Aspect | Rust | AETHER |
|---|---|---|
| Lifetime annotations | Sometimes required | Never (inferred `from`, pinned in `api.lock`) |
| Analysis scope | Intraprocedural with lifetime signatures | Intraprocedural with `from` sets; no lifetime variables, no variance |
| Self-referential structs | Need `Pin` or crates | Regions (`^T`) |
| Arenas | Crates plus lifetimes | Language feature; provenance tracked |
| Struct holding `&str` | `struct S<'a> { s: &'a str }` | `view type S { s: str }`, second-class |
| Collections of borrowed data | `Vec<&'a str>` | `Vec[^str] at r` in a region, or spans |
| Interior mutability | `Cell`, `RefCell` | `RegionCell`, `Mutex`, `Atomic`; no `RefCell` (runtime borrow flags violate P5) |
| Allocator per value | Unstable `Allocator` API | Static provenance |
