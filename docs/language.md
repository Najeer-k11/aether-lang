# The language in ten minutes

For people who have programmed before. All programs here can be run as they are. The full rules are in [the specification](../spec/02-syntax.md), and there is a page with [all keywords](keywords.md).

## The basics

- Blocks have braces. Lines end by themselves; a `;` is only needed between two statements on one line.
- Types, variants and constants start with a capital letter; functions and variables with a small one. The compiler insists on it.
- A type comes after the name: `age: i32`. Most of the time it isn't needed.
- `//` starts a comment.
- Text in quotes can have values inside: `"{name} is {age}"`. `{x:.2}` shows two digits after the point, and `{x:?}` shows how a value is built. For a real brace, write `{{`.

```aether
main() {
    let name = "Ada"        // never changes
    var age = 36            // may change
    age += 1
    let height: f32 = 1.7
    print("{name}, {age}, {height:.2} m")

    let list = [3, 1, 2]
    let pair = (list.len, "numbers")
    print("{pair.0} {pair.1}: {list:?}")
}
```

```text
Ada, 37, 1.70 m
3 numbers: [3, 1, 2]
```

| Type | What it is |
|---|---|
| `i8` to `i128`, `u8` to `u128`, `isize`, `usize` | whole numbers, with and without a sign. Too large a result stops the program instead of wrapping around |
| `f32`, `f64` | numbers with a point |
| `bool`, `char` | `true` or `false`; one letter, like `'a'` |
| `String`, `str` | text that you own and can change; text that you only look at |
| `Vec[T]`, `[T; 4]`, `[T]` | a list that can grow; one with a fixed length; a look at a part of either |
| `Map[K, V]`, `Set[K]` | finds things by a key |
| `T?` | a `T` or nothing: `Some(x)` or `None` |
| `T ! E` | a `T` or an error |

Numbers never change their type silently: write `f64(n)` or `u8(n)`. If the number doesn't fit, the program stops.

## Functions

```aether
area(w: f64, h: f64): f64 = w * h                // one expression

greet(name: str, greeting: str = "Hello") {      // a block, and a default
    print("{greeting}, {name}")
}

biggest(xs: [i32]): i32? {
    var best: i32? = None
    for x in xs { if best is None or x > (best else x) { best = Some(x) } }
    best                                         // the last expression is the result
}

main() {
    print(area(2, 3))
    greet("Ada")
    greet("Ada", greeting: "Good morning")
    print(biggest([4, 9, 2]) else 0)

    let double = (x: i32) => x * 2               // a function as a value
    let numbers = [1, 2, 3, 4]
    for n in numbers.map(double) { print(n) }
    print("{numbers.filter(n => n % 2 == 0).sum()}")
}
```

```text
6
Hello, Ada
Good morning, Ada
9
2
4
6
8
6
```

## Your own types

A type has fields, or it is a choice between variants. `has` gives it functions, and `can` gives it abilities; many of those need no code.

```aether
type Point { x: f64, y: f64 } can Copy, Eq, Debug

Point has {
    zero(): Point = Point(0, 0)
    length(self): f64 = (self.x * self.x + self.y * self.y).sqrt()
    shift(edit self, by dx: f64) { self.x += dx }
}

type Payment =
    | Cash
    | Card(number: String)

Payment can Display {
    fmt(self, edit f: Formatter) {
        when self {
            Cash         -> f.write("cash")
            Card(number) -> f.write("card {number}")
        }
    }
}

type Box[T] { content: T }          // works with any type

main() {
    var p = Point(x: 3, y: 4)
    print(p.length())
    p.shift(by: 1)
    print("{p:?} {p == Point.zero()}")
    print("{Payment.Card(String.from("1234"))} or {Payment.Cash}")
    print(Box("anything").content)
}
```

```text
5
Point(x: 4.0, y: 4.0) false
card 1234 or cash
anything
```

## Decisions

`when` must cover every case. If you add a variant later, the compiler shows you all places that don't know it yet.

```aether
type Event = Key(char) | Click(x: i32, y: i32) | Quit

name(e: Event): str = when e {
    Key('q')            -> "the letter q"
    Key(_)              -> "a letter"
    Click(x, _) if x < 0 -> "outside"
    Click(..)           -> "a click"
    Quit                -> "the end"
}

main() {
    for e in [Event.Key('q'), Event.Key('x'), Event.Click(-1, 5), Event.Click(2, 5), Event.Quit] { print(name(e)) }
    let n = 7
    print(when n { 0 -> "none", 1..=5 -> "a few", else -> "many" })
}
```

```text
the letter q
a letter
outside
a click
the end
many
```

## Nothing, and errors

There is no null and there are no exceptions. A missing value is `None`, and a function that can fail says so in its type.

```aether
type OrderError = Empty | BadNumber(String)

parse_order(text: str): i32 ! OrderError {
    if text.is_empty() { fail Empty }
    parse[i32](text) catch { _ -> fail BadNumber(String.from(text)) }
}

double_order(text: str): i32 ! OrderError {
    let n = try parse_order(text)      // passes an error on
    n * 2
}

main() {
    print(double_order("21") else 0)   // instead of an error
    let n = double_order("lots") catch {
        Empty        -> 0
        BadNumber(t) -> { print("what is {t}?"); -1 }
    }
    print(n)

    var ages = Map[str, i32].new()
    ages.insert("Ada", 36)
    if ages.get("Ada") is Some(age) { print("Ada is {age}") }
    print(ages.get("Bob") else -1)
}
```

```text
42
what is lots?
-1
Ada is 36
-1
```

## Memory

There is no garbage collector, and nothing to free by hand. Each value has one owner, and is freed when that ends. A function only reads what it gets, unless it says `edit` or `move`, and the caller says the same. So you can see in each call what may happen to your data.

```aether
total(xs: [i32]): i32 = xs.sum()                  // reads
add_one(edit xs: Vec[i32]) { xs.push(1) }         // changes
finish(move xs: Vec[i32]) { print("done: {xs:?}") }  // takes over

main() {
    var xs = Vec.from([1, 2])
    add_one(edit xs)
    print(total(xs))
    let spare = copy xs                           // copies are never made silently
    finish(move xs)
    print(spare.len)
    // print(xs.len)   would be an error here: `xs` was moved
}
```

```text
4
done: [1, 2, 1]
3
```

If two parts have to share something, or point at each other, there are regions, handles and `Rc`; see [the chapter about memory](../spec/03-memory.md).

## Files and arguments

```aether
import std.{env, fs}

main() {
    let name = env.args().nth(1) else "missing.txt"
    let text = fs.read_text(name) catch { e -> { print("can't read {name}"); return } }
    print("{text.lines().count()} lines, {text.split_whitespace().count()} words")
}
```

```text
can't read missing.txt
```

## Work on another thread

Work that takes long would stop a window from moving. `thread.run` gives it to another thread and goes on at once:

```aether
import std.thread

type Missing = | Missing(String) can Debug

count_words(text: String): usize ! Missing {
    if text.is_empty() { fail Missing(String.from("notes")) }
    text.split_whitespace().count()
}

main() {
    let text = String.from("one two three")
    let job = thread.run { count_words(text) }
    // Other work goes here.
    let words = job.join() catch { Missing(name) -> { print("{name} is empty"); return } }
    print("{words} words")
}
```

```text
3 words
```

- The block owns what it uses, so `text` moves into it. Write `let mine = copy text` before, and use `mine` in the block, to keep it.
- `job.join()` waits for the result. **In a window, call `job.take()` in every frame instead:** it never waits, and gives the result once it is there. The window draws a new frame when a job is done.
- Without its `Job`, a job is cancelled. It stops where it waits; long calculations can ask `thread.stopped()` now and then.
- `thread.run(alone: true) { ... }` is for work that mostly waits, such as for a slow disk. The others share as many threads as there are processors, less one.
- Functions in variables, tasks and `ui.Image` can't go to another thread, and each thread has its own `static var`s. The compiler checks this, so there are no data races without `trust`.

A job can also send results while it goes on, through a channel:

```aether
import std.{task, thread}

type News = Found(String) | Searched(i32)

main() {
    let (send, news) = task.Channel[News].bounded(16)
    let job = thread.run {
        for n in 1..=3 {
            if n == 2 { send.send(Found(String.from("a match"))) else { return } }
            send.send(Searched(n)) else { return }
        }
    }
    while news.recv() is Some(item) {
        when item {
            Found(text) -> print("found {text}")
            Searched(n) -> print("searched {n} of 3")
        }
    }
}
```

```text
searched 1 of 3
found a match
searched 2 of 3
searched 3 of 3
```

- `recv` waits for the next item, and gives `None` after the last one. **In a window, call `try_recv` instead:** it never waits. The window draws a new frame when something has come.
- A channel with `bounded(16)` holds 16 items. `send` waits while it is full, so a fast job can't fill the memory.
- A channel closes when one of its ends is gone. `send` then fails, so a job notices that nobody listens any more.
- What is sent belongs to the other side, and the same things can't go through that can't go to another thread.

## Other systems

A module can have another file for each system. In a program for Windows, `files.windows.ae` takes the place of `files.ae`, and `files.linux.ae` does so in one for Linux. Both are the module `files`, so the rest of the program is the same everywhere:

```text
src/main.ae
src/files.ae            for every system without a file of its own
src/files.windows.ae    for Windows
```

`aetherc build . --target windows` makes the program for Windows, also on Linux, and `aetherc check . --target windows` looks for mistakes in it.

## What isn't there yet

AETHER is young. There is no package manager, and some things in the specification are plans: effects aren't checked, and `select` doesn't run. [What is checked today](../spec/04-types.md#11-what-the-compiler-checks-today) and [the roadmap](../spec/10-roadmap.md) have the details.
