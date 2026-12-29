# 07: Standard Library

## 1. Principles

1. **Three layers, each usable on its own.**
   - `core`: no OS, no allocation. Works on bare metal.
   - `alloc`: adds regions and collections. Needs a `RegionBacking`.
   - `std`: adds the OS: files, network, threads, time, runtimes.
2. **Effects are explicit.** Every public function's effects are pinned and documented. Nothing in `core` has `alloc`, `io` or `block`.
3. **Fallible variants for everything that allocates.** `push` (traps on out-of-memory) has a matching `try_push` (`! AllocError`), so `forbids panic` code is writable.
4. **Zero-copy interfaces.** Readers fill caller-provided buffers (passed as `edit`). Parsers return views into their input.
5. **Minimal but sufficient.** Std contains what is (a) needed for portability, (b) a vocabulary type many packages must agree on, or (c) a strong performance default. HTTP, TLS, regex and databases are *not* in std. They live in blessed `aether-ext` packages that version independently.
6. **Stable forever.** Std follows the edition model. Deprecated items remain, and APIs are never removed within an edition.

## 2. Module map

| Module | Layer | Contents |
|---|---|---|
| `core.ops`, `core.cmp`, `core.hash` | core | `Add`, `Eq`, `Ord`, `Hash`, `Hasher`, `Copy`, `Drop`, `Trivial` |
| `core.mem` | core | `size_of`, `align_of`, `swap`, `replace`, `take`, `MaybeUninit`, `Own` (needs alloc) |
| `core.num` | core | integer and float methods, checked/wrapping/saturating ops, `fixed`, bit operations |
| `core.simd` | core | `simd[T, N]`, `f32x8`, masks, shuffles, gathers, reductions |
| `core.str`, `core.fmt` | core | UTF-8 views, `FixedString[N]`, `Format`, formatting into `out` buffers without allocation |
| `core.iter` | core | `Generator`, adapters (fused), ranges |
| `core.opt`, `core.err` | core | `T?`, error unions, `Error` ability |
| `core.sync` | core | `Atomic`, `Ordering`, `SpinLock`, `SeqLock`, `SpscRing` (no OS) |
| `core.ptr` | core | raw pointers, `NonNull`, `Volatile[T]` for device registers |
| `core.arch` | core | per-architecture intrinsics (`x86`, `aarch64`, `riscv`, `wasm`) |
| `alloc.region` | alloc | `Region`, `RegionBacking`, `FixedBuffer`, `PageBacking`, `RegionCell` |
| `alloc.collections` | alloc | `Vec`, `Deque`, `Map`, `Set`, `SortedMap`, `Heap`, `Pool`/`Handle`, `SmallVec`, `BitSet` |
| `alloc.string` | alloc | `String`, `StringBuilder`, interning (`Symbol`) |
| `alloc.rc` | alloc | `Rc`, `Shared`, `Weak` |
| `std.fs` | std | files, directories, metadata, memory maps, atomic replace |
| `std.io` | std | `Reader`/`Writer` abilities, buffering, stdio |
| `std.net` | std | TCP, UDP, Unix sockets, DNS resolution, `SocketAddr` |
| `std.task`, `std.rt` | std | `Runtime` ability, `Task`, `scope`, `Channel`, `select`, `WorkStealing`, `ThreadPerCore`, `Local` |
| `std.thread` | std | OS threads, thread-locals, affinity, `par` support |
| `std.sync` | std | `Mutex`, `RwLock`, `Condvar`, `Barrier`, `Once`, `AsyncMutex` |
| `std.thread` | std | `run`, `Job`, `stopped`: work on other threads, see [12](12-background-threads.md) |
| `std.time` | std | `Instant` (monotonic), `Duration`, `SystemTime`, timers |
| `std.ser` | std | `Serialize`/`Deserialize` abilities plus `json` and `wire` (compact binary) formats |
| `std.math` | std | elementary functions (correctly rounded where feasible), `linalg` small vectors and matrices, random (`nondet`) |
| `std.os` | std | `posix`, `linux` (raw syscalls, io_uring), `windows` (Win32, IOCP), `macos` (kqueue) |
| `std.log` | std | leveled logging behind a replaceable sink |
| `std.env`, `std.process` | std | arguments, environment, child processes, exit |
| `std.ui` | std | a window, mouse and keyboard, drawing on the graphics card (§12a) |
| `std.test`, `std.bench` | std | test harness, property testing, benchmarking with statistics |

## 3. Collections

| Type | Notes |
|---|---|
| `Vec[T]` | Growth factor 1.5 (reuses memory better than 2), `with_capacity`, `try_push`, `extend_from`, stable `sort` (driftsort-class) and unstable `sort` (pdqsort-class) |
| `Map[K, V]`, `Set[K]` | **Swiss-table** open addressing, SIMD control-byte probing. The default hasher is **seeded per process** (resists HashDoS); a fixed fast hasher is available for comptime and determinism |
| `SortedMap[K, V]` | B-tree with node size tuned to the cache line |
| `Deque[T]` | Ring buffer |
| `Pool[T]` / `Handle[T]` | Generational arena ([03 §5](03-memory.md)) |
| `SmallVec[T, N]` | Inline storage up to N elements |
| `BitSet`, `BitVec` | Word-parallel operations, SIMD where available |

Every collection carries a static region provenance ([03 §4](03-memory.md)) and has no allocator field.

## 4. Strings

- `str` is a UTF-8 view. `String` is owned UTF-8. Both guarantee valid UTF-8.
- `[u8]` / `Bytes` hold arbitrary binary data. `OsStr` holds platform strings.
- Indexing is by byte offset with boundary checks (`s[3..<7]` traps when not on a char boundary). `.chars()` and `.graphemes()` (via `aether-ext/unicode`) iterate.
- Formatting compiles at comptime (`"{x:>8.2}"` is parsed and type-checked when the program compiles), writes into a `Writer`, and doesn't allocate unless the target is a `String`.
- SIMD-accelerated `find`, `split`, UTF-8 validation and ASCII case operations.

## 5. File I/O

```aether
export ability Reader { read(edit self, edit buf: [u8]): usize ! io.Error uses io }
export ability Writer {
    write(edit self, data: [u8]): usize ! io.Error uses io
    write_all(edit self, data: [u8]) ! io.Error uses io
    flush(edit self) ! io.Error uses io
}
```

- `fs.read(path): Vec[u8]`, `fs.read_text(path): String`, `fs.write(path, data)`.
- `fs.write_atomic(path, data)` writes a temporary file, fsyncs it and renames it, so crashes never leave a half-written file.
- `File.open(path, Read)`, `BufReader`, `BufWriter`, `lines()` (a `Stream` of views into the buffer, with no allocation per line).
- `fs.map(path): Mmap`: a read-only memory map exposed as `[u8]`.
- Async variants are not separate APIs. Because of dual lowering ([05 §3](05-effects-concurrency.md)), the same `File.read` suspends under an io_uring runtime and blocks under no runtime.

## 6. Networking

- `TcpListener`, `TcpStream`, `UdpSocket`, `UnixStream`, `net.resolve(host)`.
- Zero-copy where the OS supports it: `sendfile`, `splice`, io_uring registered buffers (`rt.ThreadPerCore` exposes `BufRing`).
- Socket options are typed (`stream.set(NoDelay, true)`).
- **Not in std:** TLS and HTTP (`aether-ext/tls`, `aether-ext/http`). These protocols evolve faster than a 30-year std should.

## 7. Async runtime interface

```aether
export ability Runtime {
    spawn[T](edit self, task: escaping () -> T uses suspend): Task[T]
    block_on[T](edit self, f: () -> T uses suspend): T
    reactor(edit self): any Reactor            // register fds/handles, timers
}
export ability Reactor { ... }                          // readiness or completion (io_uring/IOCP) model
```

Third-party runtimes implement `Runtime` and `Reactor`, and all std I/O works on top of them.

## 8. SIMD

```aether
let a = f32x8.load(xs[i..<i+8])
let b = f32x8.splat(2.0)
let c = a.mul_add(b, acc)                // fused multiply-add
let m = c > f32x8.zero()                 // mask8
let r = m.select(c, -c)                  // branchless abs
let total = c.reduce_add()               // ordered reduction (deterministic)
```

- `simd[T, N]` for any lane count N; operations wider than the hardware are split.
- `simd.native_width[T]` is a comptime constant per target or per multiversioning clone.
- Shuffles are comptime-checked: `a.shuffle[[3, 2, 1, 0]]()`.
- Target-specific intrinsics live in `core.arch.*`, and calling them requires the matching feature to be enabled in the clone.

## 9. Threading and synchronization

See [05 §6](05-effects-concurrency.md). `std.thread.spawn` creates raw OS threads; most code should use runtime tasks or `par`. `thread.scope` exists for blocking scoped threads.

## 10. Serialization

```aether
type User { id: u64, name: String, @ser(skip) cache: Cache } can Serialize, Deserialize

let bytes = wire.encode(user)                   // compact, versioned binary format
let u: User = try json.decode(text)             // zero-copy for str fields when decoding into a view type
```

- `derive` is comptime code ([04 §7](04-types.md)), not a proc-macro crate, so serializers are generated and inlined with no runtime reflection.
- Formats in std: `json` (needed for interoperability everywhere) and `wire` (a schema-evolution-friendly binary format). Others (CBOR, protobuf, msgpack) live in `aether-ext`.

## 11. Mathematics

- `std.math`: elementary functions, correctly rounded for `f32` (the CORE-MATH approach) and faithful for `f64`, with documented ULP bounds.
- `std.math.linalg`: `Vec2/3/4`, `Mat2/3/4`, `Quat`, SIMD-backed and generic over the scalar type.
- `std.math.rand`: `nondet` seeding, plus seedable deterministic generators (PCG, xoshiro) for reproducibility.
- Big numbers and arbitrary precision live in `aether-ext`.

## 12. Time and OS interfaces

- `Instant.now()` (monotonic, `nondet`), `Duration` (u64 nanoseconds), `SystemTime`, `Deadline`.
- Duration literals: `5.s`, `200.ms`, `10.us`, `50.ns` work on every integer.
- `time.with_timeout(limit) { ... }` can be used wherever the error type has the ability `time.TimeLimit`, which says how that type represents a timeout.
- `std.os.linux.sys.*` provides typed raw syscalls (`mmap(...): *var u8 ! Errno uses io, trust`), and `std.os.linux.io_uring` provides a safe ring API.
- `std.os.windows` provides Win32 and IOCP. `std.os.posix` provides the portable POSIX subset; its `wait_readable(files, milliseconds)` waits for input from any of several open files while other tasks go on.

## 12a. User interfaces

```aether
import std.ui
import std.ui.{Rect, rgb, window, fill, input}

main() ! ui.WindowError {
    var on = false
    try window("Switch", 320, 200) {
        let place = Rect(100, 80, 120, 40)
        if ui.hovered(place) and input().pressed { on = not on }
        fill(place, if on { rgb(0x22C55E) } else { rgb(0x64748B) }, radius: 20)
    }
}
```

- **An app is a block that runs for every frame.** It looks at the input, changes its own variables and draws. There are no callbacks and no widgets that keep state somewhere else.
- **Frames only happen when needed:** after input, after `ui.redraw()`, and while `ui.animate()` is called in every frame. In between, other tasks run.
- **No click is lost.** Each press and release gets a frame of its own, however short it is. Mouse movements are combined.
- **Drawing:** `background`, `fill`, `outline`, `shadow`, `circle`, `line`. What is drawn later is on top. Positions don't depend on the pixels of the display: on a sharp display, everything is drawn with more pixels.
- **Glass:** `ui.glass(place, tint, blur: 90, radius: 24, rim: 26)` is a pane through which all that was drawn before it can be seen, blurred. The `rim` is how wide the round edge is, which bends the light like a lens. Next to a list there is often nothing behind a bar; with `mirror: x`, it shows what is on the right of that line, as if it went on under the glass.
- **Layout:** `column` puts things below each other and `row` next to each other, so nothing needs a position:

  ```aether
  counter(edit count: i32) {
      ui.column(gap: 12, pad: 16) {
          ui.text("Clicked {count} times")
          ui.row(gap: 8) {
              if ui.button("Add one") { count += 1 }
              if ui.button("Reset") { count = 0 }
          }
      }
  }
  ```

  A `width` or `height` is `Fit` (as much as what is inside needs), `Fill` (what is left, shared equally) or `Exact(200)`; `max_width` limits it. `pad` is the room around the content, `gap` the room between things, and `align` places them across. `spacer()` moves what follows to the end. If a row has too little room, the widest things in it get narrower and their text wraps. `color`, `border` and `radius` draw the box itself, and `paint(width, height) { area => ... }` draws anything else.
- **Lists:** `ui.list(messages.len, gap: 8) { i => message(messages[i]) }` can have any number of rows, because only those that can be seen or are close to it are built. The wheel, the touchpad and the keys Home, End, PageUp and PageDown move it, and a thin bar shows where it is. With `from_end: true` it starts at the end and follows new rows, unless somebody has scrolled up, as in a chat.
- **Typing:** `if ui.field(edit draft, hint: "Write a message...") { send(draft) }` is a place for typing; it returns whether Enter was pressed. The text belongs to the app, which can change it at any time. With `lines: 6` it wraps and grows up to six lines, and Shift and Enter start a new one. It has what people expect: selecting with the mouse or Shift, whole words with Ctrl or a double click, the clipboard, undo with Ctrl+Z, and Tab to the next field. The cursor never stops inside of a letter or an emoji that consists of several characters, and texts that need an input method, such as Chinese, are shown while they are composed. `input().typed` has what was typed in this frame.
- **Typing without a field:** an app that shows text in its own way, such as a terminal or an editor, calls `type_at(cursor)` in every frame and gets what is typed from `input().typed` and the keys from `input().key`. `grid_size(font)` and `draw_char(char, place, color, font)` draw characters that each have a cell of their own, thousands of them in a fraction of a millisecond.
- **Other sources:** `watch(file)` asks for a frame when an open file has something to read, such as the output of another program, and `redraw_after(seconds)` when some time has passed. While nothing happens, the app sleeps and needs no time of the processor at all. A window that nobody can see isn't drawn.
- **Layout comes after the block has run**, once a frame, and is drawn over what is drawn directly. A button and `paint` go by the place in the last frame; if places changed, another frame follows at once. A button counts when the mouse goes down and up on it.
- **A title of its own:** with `ui.window(..., own_title: true)`, the app draws the title of its window. `ui.title_area(place)` is where the mouse moves the window, and two clicks make it as large as the screen; `ui.not_title(place)` keeps a button in there. The buttons call `ui.minimize()`, `ui.maximize()` and `ui.close()`. On desktops that place the windows themselves, such as Hyprland, windows have no title, and `ui.has_title()` is false. With Wayland, SDL doesn't tell of clicks on the title, so two of them do nothing there.
- **Clipping:** nothing that is drawn in `clip(area) { ... }` can be seen outside of the area, for example a list below a header. Clips inside of clips keep what both have in common. `hovered(place)` says whether the mouse is over a place, without the parts that are hidden this way.
- **Scrolling:** `scroll(edit s, area) { top => ... }` shows a part of something high. The app keeps the `Scroll`; the block draws from `top` on and returns how high everything is:

  ```aether
  ui.scroll(edit s, Rect(0, 60, 300, 400)) { top =>
      for i in 0..<100 { fill(Rect(10, top + f32(i) * 40.0, 280, 30), rgb(0x232733), radius: 8) }
      4000
  }
  ```

  Steps of a mouse wheel are evened out. A touchpad moves the content exactly as far as the fingers, which can throw it, and pull it a little over its ends. `Scroll.advance` has only the movement, for lists that place their rows themselves.
- **Steady time:** `delta()` is a whole number of the display's own frames, and fingers are taken from where they were at the time of the frame, not of their last report. Otherwise things would tremble while they move.
- **Text:** `draw_text(text, at, color, font, width:)`, `draw_label(text, place)` in the middle of a rectangle, and `measure(text, font, width:)`. With a width, lines are wrapped. A `Font` has a size, a weight, a family (`Sans`, `Serif` or `Mono`) and `italic`; the fonts are those of the system. Characters that a font lacks come from another one, so all scripts and emoji work, also those that join letters or run from right to left.
- **Letters on a grid:** `draw_signs(signs, place, color, font)` draws signs such as `!=` or `->` as one, if the font has that, and says whether it did. `use_mono(name)` chooses the font of the family `Mono`.
- **Images:** `Image.new(width, height, pixels)` takes red, green, blue and alpha of each point, with the colors multiplied by alpha, and `draw_image(image, place, part:, alpha:, radius:)` draws it or a part of it. The graphics card keeps it until it is dropped. Files such as PNG have to be decoded first; the terminal shows how ([`decode.ae`](../apps/terminal/src/decode.ae)).
- **Each letter is drawn once.** Its picture stays on the graphics card, and so does where the letters of a text go, as long as the text is used in every frame.
- **The graphics card draws.** The shapes of a frame are sent to it as one list and drawn with one call, or one more for each image. Shapes that can't be seen are left out. A shader computes for each pixel how far it is from the edge, which gives smooth corners at any size. On a laptop with two cards, the one that needs less power is used.
- **Tests:** `ui.picture(width, height, inputs) { ... }` runs one frame for each `Input` without a window and returns the pixels.

`std.ui` is written in AETHER (`compiler/std/std/ui.ae`) on top of SDL3, FreeType, HarfBuzz, fontconfig and FriBidi, and hides all `trust`. Limits: one window, Linux with Vulkan, buttons and fields are the only widgets, text outside of a field can't be selected, clips have no round corners, and neither a `scroll` nor a `list` can be inside of another one. The bar of a list can't be dragged. SDL doesn't say when fingers leave a touchpad, so content that was stopped abruptly may still glide a little. A letter can be up to 1000 pixels wide.

## 13. Package manager and capabilities (tooling-related, but std-adjacent)

`aether.toml`:

```toml
[package]
name = "edge-proxy"
version = "0.3.0"
edition = "2027"

[dependencies]
http = { pkg = "aether-ext/http", version = "1.2" }
fastlog = { version = "0.9", capabilities = ["io"] }     # approved effects

[profile.release]
opt = "speed"        # speed | size | balanced
lto = "thin"
panic = "abort"
pgo = "profiles/prod.profdata"
```

- **Capability approval.** If a dependency's pinned public effects or trust usage grow beyond the approved `capabilities`, the build fails with a diff. This is supply-chain defense based on effect types.
- A lockfile with hashes, reproducible builds, a vendoring command (`aether vendor`), and private registries.
