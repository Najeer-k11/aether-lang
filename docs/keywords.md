# All keywords

AETHER has 42 keywords. Each group below has a program that uses them; all of them run as they are (`aetherc run file.ae`), and the tests of the compiler check that they print what is shown.

| Group | Keywords |
|---|---|
| [Names and types](#names-and-types) | `let` `var` `const` `static` `type` `ability` `any` `some` |
| [Decisions](#decisions) | `if` `else` `when` `is` `and` `or` `not` |
| [Loops](#loops) | `for` `in` `while` `repeat` `break` `continue` |
| [Functions](#functions) | `return` `yield` `comptime` |
| [Errors](#errors) | `fail` `try` `catch` |
| [Who owns a value](#who-owns-a-value) | `edit` `move` `copy` `out` `view` `region` |
| [Several things at once](#several-things-at-once) | `scope` `spawn` `par` `simd` `select` |
| [Files and other languages](#files-and-other-languages) | `import` `export` `trust` `extern` |

`true`, `false` and `null` are values and can't be used as names either. (`null` is only for pointers from C.)

These words have a meaning only in their place, and are free as names everywhere else: `has can at from uses forbids pure where as distinct subscript escaping self Self`.

After a dot, a keyword is an ordinary name: `mask.select(a, b)`.

## Names and types

| Keyword | Meaning |
|---|---|
| `let` | a value that doesn't change |
| `var` | a variable that may change |
| `const` | a value that is known when the program is compiled |
| `static` | one value for the whole program, shared by all tasks |
| `type` | a new type: a record, or a choice between variants |
| `ability` | what a type can do; other languages say trait or interface |
| `any T` | some type with this ability; which one is only known when the program runs |
| `some T` | for a parameter: any type with this ability, with a copy of the function made for each |

```aether
import core.sync.Atomic

const Limit: i32 = 3
static Calls: Atomic[u64] = Atomic.new(0)

type Dog { name: String }
type Cat { lives: i32 }

ability Speaks { speak(self): String }
Dog can Speaks { speak(self): String = "{self.name} says woof" }
Cat can Speaks { speak(self): String = "meow, {self.lives} lives" }

greet(who: some Speaks) { print("hello! {who.speak()}") }

main() {
    let name = "Rex"
    var lives = 9
    lives -= 1
    let pets: Vec[Own[any Speaks]] = [Own.new(Dog(String.from(name))), Own.new(Cat(lives))]
    for p in pets {
        Calls.fetch_add(1, Relaxed)
        print(p.speak())
    }
    for _ in 0..<Limit - 2 { greet(Cat(1)) }
    print("calls: {Calls.load(Relaxed)}")
}
```

```text
Rex says woof
meow, 8 lives
hello! meow, 1 lives
calls: 2
```

## Decisions

| Keyword | Meaning |
|---|---|
| `if`, `else` | as everywhere, but they also give a value |
| `else` after a value | what to use instead if there is none: `parse[i32](text) else 0` |
| `when` | looks at a value and chooses the first pattern that fits; every case must be there |
| `is` | asks whether a value fits a pattern, and names its parts |
| `and`, `or`, `not` | what `&&`, `\|\|` and `!` are elsewhere |

```aether
type Shape = Circle(r: f64) | Rect(w: f64, h: f64) | Dot

describe(s: Shape): String = when s {
    Circle(r) if r > 10 -> String.from("a big circle")
    Circle(r)           -> "a circle of {r}"
    Rect(w, h)          -> "{w} by {h}"
    Dot                 -> String.from("a dot")
}

main() {
    print(describe(Circle(2)))
    print(describe(Rect(3, 4)))

    let age = 20
    let word = if age >= 18 and not (age > 65) { "adult" } else { "other" }
    print(word)

    let shape: Shape = Rect(3, 4)
    if shape is Rect(w, _) and w > 1 { print("wide: {w}") }

    print(parse[i32]("12") else 0)
    print(parse[i32]("twelve") else 0)
}
```

```text
a circle of 2
3 by 4
adult
wide: 3
12
0
```

## Loops

| Keyword | Meaning |
|---|---|
| `for x in xs` | once for each element, or each number of a range |
| `while` | as long as something is true |
| `repeat` | forever, until a `break` |
| `break` | ends the loop; `break value` makes this the value of a `repeat` |
| `continue` | goes on with the next round |

`0..<5` stops before 5, `0..=5` includes it. A loop can have a name, for `break` and `continue` from inside of another one.

```aether
main() {
    for i in 0..<3 { print(i) }
    for (i, word) in ["a", "b"].enumerate() { print("{i}: {word}") }

    var n = 100
    while n > 10 { n /= 2 }
    print(n)

    var tries = 0
    let found = repeat {
        tries += 1
        if tries * tries > 50 { break tries }
    }
    print("found {found}")

    rows: for y in 1..=3 {
        for x in 1..=3 {
            if x * y == 4 { break rows }
            if x == y { continue }
            print("{x} {y}")
        }
    }
}
```

```text
0
1
2
0: a
1: b
6
found 8
2 1
3 1
1 2
```

## Functions

Functions have no keyword: a name with parentheses at the start of a line is one.

| Keyword | Meaning |
|---|---|
| `return` | leaves the function; without it, the last expression is the result |
| `yield` | in a `subscript`: the place inside of a value that `x[i]` stands for |
| `comptime` | a value that must be known when the program is compiled |

```aether
add(a: i32, b: i32): i32 = a + b

first_vowel(text: str): char? {
    for c in text.chars() { if "aeiou".contains(c) { return Some(c) } }
    None
}

type Grid { wide: usize, cells: Vec[i32] }
Grid has {
    subscript(x: usize, y: usize): i32 { yield self.cells[y * self.wide + x] }
}

sum[comptime N: usize](xs: [i32; N]): i32 {
    var total = 0
    for i in 0..<N { total += xs[i] }
    total
}

main() {
    print(add(2, 3))
    print(first_vowel("rhythm of") else '-')
    var grid = Grid(2, Vec[i32].filled(0, len: 4))
    grid[1, 1] = 7
    print("{grid.cells:?} {grid[1, 1]}")
    print(sum([1, 2, 3, 4]))
}
```

```text
5
o
[0, 0, 0, 7] 7
10
```

## Errors

A function that can fail says so with `!` and its errors: `load(): Data ! LoadError`. An error can't be ignored by accident.

| Keyword | Meaning |
|---|---|
| `fail` | ends the function with an error |
| `try` | if this fails, the function fails with the same error |
| `catch` | handles the error here |

```aether
type AgeError = NotANumber | TooOld(i32)

read_age(text: str): i32 ! AgeError {
    let age = parse[i32](text) catch { _ -> fail NotANumber }
    if age > 150 { fail TooOld(age) }
    age
}

next_year(text: str): i32 ! AgeError {
    let age = try read_age(text)
    age + 1
}

main() {
    for text in ["41", "x", "900"] {
        let answer = next_year(text) catch {
            NotANumber  -> { print("{text}: not a number"); continue }
            TooOld(age) -> { print("{age} is too old"); continue }
        }
        print(answer)
    }
}
```

```text
42
x: not a number
900 is too old
```

## Who owns a value

Every value has one owner, and is freed when the owner ends. There is no garbage collector. Functions say what they do with what they get, and the caller writes the same word:

| Keyword | Meaning |
|---|---|
| (nothing) | the function only reads it |
| `edit` | the function changes it |
| `move` | the function takes it over; the caller can't use it any more |
| `copy` | makes a second one, which is never done silently |
| `out` | the function fills it for the first time |
| `view` | a type that only looks at the data of others, and can't be kept longer than they live |
| `region` | everything that is allocated with `^` inside is freed at once at its end |

```aether
type Note { text: String } can Copy

length(n: Note): usize = n.text.len
add(edit n: Note, more: str) { n.text.push_str(more) }
send(move n: Note) { print("sent: {n.text}") }
fill(out a: i32, out b: i32) { a = 1; b = 2 }

view type Word = Short(str) | Long(str)
sort_out(text: str): Word = if text.len < 4 { Short(text) } else { Long(text) }

type Tree = Leaf | Node(left: ^Tree, value: i32, right: ^Tree)
total(t: Tree): i32 = when t {
    Leaf -> 0
    Node(left, value, right) -> total(left) + value + total(right)
}

main() {
    var note = Note(String.from("hello"))
    add(edit note, " world")
    print(length(note))
    let second = copy note
    send(move note)
    print(second.text)

    var (x, y) = (0, 0)
    fill(out x, out y)
    print(x + y)

    if sort_out("elephant") is Long(word) { print("long: {word}") }

    region r {
        let small = ^Tree.Node(^Tree.Leaf, 1, ^Tree.Leaf)
        let tree = ^Tree.Node(small, 2, ^Tree.Leaf)
        print(total(tree))
    }
}
```

```text
11
sent: hello world
hello world
3
long: elephant
3
```

## Several things at once

| Keyword | Meaning |
|---|---|
| `scope` | waits at its end for all tasks that were started inside |
| `spawn` | starts a task |
| `par for` | a loop whose rounds don't depend on each other |
| `simd for` | asks for several numbers in one step of the processor |
| `select` | waits for the first of several things. **Not available yet:** the checker knows it, but such programs don't run. |

All tasks of a thread take turns, so `par for` gives the right result but isn't faster. For work on another thread, there is [`thread.run`](language.md#work-on-another-thread), which is a function.

```aether
import std.task.Channel

work(n: i32): i32 = n * n

main() {
    scope {
        let a = spawn work(3)
        let b = spawn work(4)
        print(a.join() + b.join())
    }

    let (tx, rx) = Channel[i32].bounded(2)
    scope {
        spawn {
            for i in 1..=3 { tx.send(i) else { break } }
            tx.close()
        }
        while rx.recv() is Some(i) { print("got {i}") }
    }

    var squares = Vec[i32].filled(0, len: 5)
    par for i in 0..<5 { squares[i] = work(i32(i)) }
    print("{squares:?}")

    let xs: [f32; 4] = [1, 2, 3, 4]
    var ys: [f32; 4] = [0; 4]
    simd for (x, edit y) in zip(xs, edit ys) { y = x * 0.5 }
    print("{ys:?}")
}
```

```text
25
got 1
got 2
got 3
[0, 1, 4, 9, 16]
[0.5, 1.0, 1.5, 2.0]
```

## Files and other languages

| Keyword | Meaning |
|---|---|
| `import` | uses another module: `import std.fs`, `import std.{fs, io}` |
| `export` | lets other modules use this; without it, a name is private to its file |
| `extern` | describes functions of a C library |
| `trust` | allows what the compiler can't check, with the reason why it is right |

```aether
import std.env

extern "c" {
    absolute(n: i32): i32 = "abs"
}

export distance(a: i32, b: i32): i32 {
    trust "abs only reads its number" { absolute(a - b) }
}

main() {
    print(distance(3, 10))
    print(env.args().count())
}
```

```text
7
1
```
