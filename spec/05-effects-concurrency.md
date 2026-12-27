# 05: Effects and the Concurrency Model

## 1. Effects

An **effect** is something a function may do beyond computing its result. Effects are tracked in types, inferred inside packages and pinned on public APIs.

### 1.1 The built-in effect set (closed; no user-defined effects in 1.0)

| Effect | Meaning | Typical source |
|---|---|---|
| `alloc` | allocates from the current region | collections, `Own.new`, `at r` |
| `io` | performs OS I/O | files, sockets, stdout |
| `block` | may block the OS thread | `Mutex.lock`, blocking syscalls, `thread.sleep` |
| `suspend` | may yield to a task scheduler (async) | async I/O, `Channel.recv`, `time.sleep` |
| `spawn` | creates tasks; needs a `Runtime` context | `spawn`, `par` |
| `panic` | may trap (overflow, bounds, `unwrap`, explicit `panic`) | most code, until proven otherwise |
| `nondet` | reads clocks, randomness or the environment | `Instant.now`, `random`, `env` |
| `trust` | contains trust operations (internal; exported only through a `sound` safe wrapper) | FFI, raw pointers |

**Why the set is closed in 1.0.** User-defined algebraic effects are powerful, but they add semantic surface (handlers, resumption, typing) and implementation risk. The built-in set covers the guarantees systems code actually needs. The design keeps room for user effects in a later edition, restricted to one-shot, tail-resumptive handlers, which compile to plain calls.

### 1.2 Inference and contracts

```aether
checksum(data: [u8]): u32 { ... }                  // inferred: uses nothing → pure

export load(path: str): Config ! LoadError uses io, alloc { ... }    // pinned in api.lock

@interrupt
on_uart_rx() forbids alloc, block, suspend, panic {  // contract checked over the call graph
    RX_RING.push_or_drop(UART0.data.read())
}

price(o: Order): Money pure { ... }                // `pure` = `uses nothing`
```

- `uses E` states an upper bound: the function may do at most `E`.
- `forbids E` checks that none of `E` occurs anywhere in the transitive call graph. Calls through `any C` or function pointers are checked against the declared effect row of the function type.
- `panic` is inferred. Most functions have it because of possible overflow or bounds traps. Writing `forbids panic` requires the range engine to prove every check away, or the code to use non-trapping operations (`wrap`, `.get(i)` → `T?`, `try_push`).

### 1.3 Effect polymorphism

```aether
map[T, U, e](xs: [T], f: (T) -> U uses e): Vec[U] uses e, alloc { ... }
```

Higher-order functions are generic over the effects of their arguments, so `map` with a pure closure is pure apart from `alloc`, and `map` with an async closure suspends. You rarely write `e` explicitly: in private code, higher-order parameter types infer it.

### 1.4 Uses of effects in the compiler

| Use | Mechanism |
|---|---|
| `pure` functions | Common subexpression elimination across calls, hoisting out of loops, comptime evaluation of constant arguments |
| `forbids panic` | Unwind tables and panic paths removed even in `panic = unwind` builds |
| `suspend` | State-machine lowering (§3) |
| `alloc` | Implicit region argument passed only where needed |
| `block` inside `suspend` code | Warning: a blocking call on an async worker (lint `blocking_in_async`) |
| Package capabilities | A dependency that gains `io` or `trust` effects fails the build until approved ([07 §13](07-stdlib.md)) |

## 2. Concurrency model overview

AETHER offers **three layers**. All of them are data-race free in safe code.

| Layer | Abstraction | For | Cost |
|---|---|---|---|
| **Structured tasks** | `scope`, `spawn`, `join`, channels | I/O concurrency; millions of tasks | Stackless frame per task |
| **Data parallelism** | `par for`, `par map_reduce`, `simd for` | CPU-bound loops | Work-stealing chunks; no per-iteration allocation |
| **Shared state** | `Atomic`, `Mutex`, `RwLock`, `Shared` | Caches, counters, coordination | Explicit synchronization |

**Actors** are a library pattern (`std.actor`: a task plus a mailbox channel plus `Isolated` messages), not a language feature. They can be built from the primitives above at zero extra cost, so a language feature would break P7.

### 2.1 Why data races are impossible in safe code

1. Exclusivity: a mutable path is unique, so two tasks can never both hold one.
2. `Send` and `Sync` are inferred structurally, and values of a region provenance and views aren't `Send` (except read views into a joining `scope`).
3. Shared mutation requires `Atomic`, `Mutex` or `RwLock`, whose APIs expose access only through closures or scoped projections, so guards can't escape.
4. Globals are immutable in safe code, or `Atomic`, or `Mutex`.

Deadlocks and logical races remain possible, as in every shared-memory language. The default runtime offers lock-order checking in debug builds.

## 3. Async without function coloring

```aether
fetch_json(url: Url): Json ! net.Error {        // inferred: uses suspend, io, alloc
    let resp = try http.get(url)                     // suspension point (callee has `suspend`)
    try json.parse(resp.body)
}
```

- No `async` or `await` keywords exist. A call to a `suspend` function *is* a potential suspension point. IDEs mark these points in the gutter, and `aether explain --suspends f` lists them.
- **Dual lowering.** Each `suspend` function can be compiled two ways, instantiated on demand ([00 C7](00-decisions.md)):
  1. **Task lowering**: a stackless state machine whose frame holds the variables live across suspension points. Used when the function is reached from a task.
  2. **Blocking lowering**: ordinary code in which each leaf suspension becomes a blocking wait on the reactor. Used when a synchronous context (`main` without a runtime, a C callback) calls it.
- **No `Pin`.** Task frames are owned by the runtime and never exposed as movable user values. Self-references inside frames are compiler-managed: frames are allocated once and never moved, and moving a whole task moves its frame pointer.
- **Frame size** is computed statically. Recursion through `suspend` requires `Own` indirection ([00 C6](00-decisions.md)).

### 3.1 Structured concurrency

```aether
fetch_all(urls: [Url]): Vec[Json] ! net.Error {
    scope {
        let tasks = urls.map(u => spawn fetch_json(u)).collect()   // starts one child task per URL
        try task.join_all(move tasks)                              // propagates the first error
    }
}
```

- **Scope rule:** a `scope` block doesn't complete until all of its children complete.
- **Error rule:** if a child fails and the error is propagated with `try`, the scope **cancels** its remaining children, waits for them, and then returns the error.
- If a child fails and is never joined, the program stops with its error at the end of the scope. Errors are never dropped silently, and a scope whose tasks are not joined needs no error handling.
- **Cancellation is cooperative.** A cancelled task observes cancellation at its next suspension point as the error `Cancelled`, and its destructors run normally. Code that runs without suspending can poll `task.cancelled()`.
- **Deadlines:** `with_timeout(5.s) { ... }` is a scope with a timer child.
- **Unstructured tasks** require an explicit, named owner: `rt.detach(task)` or a `TaskGroup` stored in a long-lived object. They are always visible in code review.

### 3.2 Channels

```aether
let (tx, rx) = Channel[Job].bounded(1024)
scope {
    spawn { for job in jobs { try tx.send(move job) } ; tx.close() }
    for _ in 0..<8 { spawn { while rx.recv() is Some(job) { process(job) } } }
}
```

- Bounded MPMC channels are the default, because unbounded queues hide overload (`Channel.unbounded` exists, and a lint flags it).
- `select { m = rx.recv() -> ..., _ = timer.tick() -> ... }` waits for the first ready operation and cancels the others. It is a language form because its arms bind names and run inside the current task frame.
- `send` takes its message by `move`, so ownership transfers. Values of region provenance can't be sent; wrap the region in `Isolated` first.
- A channel closes when one of its ends is gone, so nobody waits for a side that isn't there. [Its ends can be on two threads](12-background-threads.md#how-a-channel-crosses).

## 4. Runtimes

The language defines a `Runtime` ability. The standard library ships three implementations. **None is linked unless used.**

| Runtime | Model | Use case |
|---|---|---|
| `rt.WorkStealing` (default for `main`) | N workers, per-worker deques, global injector; epoll/kqueue/IOCP/io_uring reactor | General servers |
| `rt.ThreadPerCore` | One pinned thread per core, no work stealing, io_uring/IOCP, shared-nothing | Databases, proxies, low tail latency |
| `rt.Local` | Single thread, no atomics | Embedded, WASM, GUI event loops, tests |

```aether
main() ! _ = rt.ThreadPerCore.run(cores: All) { serve() }
```

**Task memory.** A spawned task's frame comes from a per-worker slab sized by frame class. Spawning takes no global lock and does no general-purpose allocation in the common case. A minimal task (a few live variables) is targeted at **≤ 128 bytes of frame plus 32 bytes of scheduler header**. That is a design target, to be verified in Phase 8.

## 5. Data parallelism

```aether
par for i in 0..<pixels.len { dst[i] = tonemap(pixels[i]) }

let hist = par map_reduce(words,
    map:    w => Map.single(w, 1),
    reduce: (move a, b) => a.merge_with(b, (x, y) => x + y))

let s = par sum(xs)                               // deterministic tree reduction (00 C4)
```

- **Disjointness check.** In a `par for`, each iteration may write only (a) projections indexed by the loop variable (`dst[i]`, or `dst[i].field`), (b) task-local variables, or (c) `Atomic` and `Mutex` values. Anything else is rejected at compile time.
- **Scheduling.** `par for` splits work adaptively (lazy binary splitting), so the user doesn't need to choose a grain size. `par(grain: 4096) for` overrides it.
- `par` requires a `Runtime` context. Outside a runtime, it uses `rt.Local` and runs sequentially, with the same results by construction (deterministic reductions).

## 6. Shared memory

| Type | Semantics |
|---|---|
| `Atomic[T]` (`T` of size 1/2/4/8/16) | `load`, `store`, `swap`, `cas`, `fetch_add`, ... with explicit `Ordering` (`.Relaxed`, `.Acquire`, `.Release`, `.AcqRel`, `.SeqCst`). No default ordering: every call states one |
| `Mutex[T]` | `m.with(edit x => ...)` or `m.lock()` projection. `uses block`. An async variant `AsyncMutex[T]` has `uses suspend` |
| `RwLock[T]`, `SeqLock[T]` | Readers-writer, and optimistic reads for small trivial `T` |
| `Shared[T]` | Atomically refcounted, immutable `T` |
| `ThreadLocal[T]` | Per-thread storage, explicitly declared |
| `@no_false_sharing` | Pads each field to its own cache line |

## 7. Low-latency features

- `forbids alloc, block` on hot paths: allocation and syscalls are excluded statically.
- `rt.ThreadPerCore` with busy-poll mode and core pinning.
- Preallocated task slabs: `rt.config(max_tasks: 1_000_000, prealloc: true)`.
- No GC, no hidden allocation, panics are abort-or-isolate: there is no runtime source of jitter except the OS.
