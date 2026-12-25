# AETHER

A programming language for fast programs: native speed and memory safety, with no garbage collector and no lifetime annotations. Functions say in words what they do with your data: `edit` changes it, `move` takes it over, and everything else only reads.

```aether
type Shape =
    | Circle(r: f64)
    | Rect(w: f64, h: f64)

Shape has {
    area(self): f64 = when self {
        Circle(r)  -> 3.14159 * r * r
        Rect(w, h) -> w * h
    }
}

grow(edit s: Shape, by k: f64) {
    s = when s {
        Circle(r)  -> Circle(r * k)
        Rect(w, h) -> Rect(w * k, h * k)
    }
}

main() {
    var s = Shape.Circle(2)
    grow(edit s, by: 1.5)
    print("{s.area():.2}")
}
```

```text
28.27
```

**[Why it was born](#why-aether-was-born)** · **[Get started](#get-started)** · **[The language in ten minutes](docs/language.md)** · **[All keywords](docs/keywords.md)** · [Examples](examples/) · [Specification](#the-specification)

## Why AETHER was born

It began in December 2026 with a thought: every programming language is hard, for people and for AI. Each takes a lot of time and effort to master, and each has its limits. Rust is fast and safe, for example, but it is wordy, and heavy to work with once a project has many crates. So: **if you could make a language today, what would it be like?**

AETHER is one answer.

- **Fast and safe, but easier to read.** It has no garbage collector, like Rust, but also no lifetimes to write. Words such as `edit`, `move` and `when` say what happens, instead of symbols that have to be learned first.
- **Its own look.** The first drafts looked too much like Rust, and a version with indentation instead of braces didn't feel right. Both were thrown away.
- **For apps, not only for programs.** Some apps, like Telegram, feel so smooth that one wonders how they do it. AETHER should make that normal, so windows, text and smooth scrolling belong to the language's own library.
- **Used for real.** The goal is to replace the tools that one works with every day: [the terminal](apps/terminal/) and [the code editor](apps/editor/).

It doesn't claim to beat every language at everything. Where it is slower, [the benchmarks](benchmarks/README.md) say so.

## Get started

You need Linux, a recent [Rust](https://rustup.rs), and `clang` or `gcc`. On Windows, programs without a window work as well: [how to set it up there](docs/getting-started.md#on-windows).

```sh
git clone https://github.com/Najeer-k11/aether-lang.git
cd aether-lang/compiler
cargo build --release
mkdir -p ~/.local/bin && cp target/release/aetherc ~/.local/bin/     # so that `aetherc` works everywhere
cd ..
aetherc run examples/01_hello.ae                 # check a program and run it
aetherc build examples/04_types.ae -o types      # make a native program
./types
```

| Command | What it does |
|---|---|
| `aetherc check file.ae` | only looks for mistakes |
| `aetherc run file.ae` | checks a program and runs it at once; good for trying things, slow at heavy work |
| `aetherc build file.ae -o name` | makes a small, fast program; it needs nothing else to run, except the libraries for windows if it has one |
| `aetherc build file.ae --emit-c` | writes the C code into a file instead |
| `aetherc` | lists all commands, also those that show what the compiler thinks: types, names, tokens and more |

Instead of a file, each can also get the directory of a program with several files.

[Getting started](docs/getting-started.md) goes on from here: your first program, your first app with a window, and programs with several files. There are [colors for VS Code](editors/vscode/), and [AETHER's own editor](apps/editor/) shows mistakes while you type.

### When something is wrong

Mistakes are found before the program runs, and the message says what to do:

```
error: `names` was moved and can't be used any more
 --> notes.ae:4:13
4 |     print("{names.len}")
  |             ^^^^^^^^^
3 |     let kept = move names
  |                     ----- moved here
  = help: write `copy` where it is moved to keep it
```

## Real apps: a terminal and a code editor

To try them, first install [the libraries for windows](docs/getting-started.md#4-the-first-app-with-a-window) and a graphics driver with Vulkan. Then:

```sh
sh apps/terminal/install.sh      # builds the terminal and adds it to the apps of your desktop
sh apps/editor/install.sh        # the same for the editor
```

![The terminal, showing a picture made of letters](docs/terminal.png)

[`apps/terminal`](apps/terminal/) is written in AETHER, about 5,000 lines on top of the language's own UI library. It has tabs, search, ligatures and pictures, and is drawn by the graphics card. [Compared with kitty](benchmarks/terminals.md), it is faster at text, in all scripts, and needs less memory; kitty is faster at control codes and pictures, and starts a little sooner.

![The code editor](docs/editor.png)

[`apps/editor`](apps/editor/) is a code editor, about 3,000 lines. It has tabs, colors for 24 languages, a list of files, find and replace, and saves by itself. A file with a million lines doesn't slow it down. It shows the errors in AETHER code while you type. It is new, and doesn't have several cursors or wrapping of long lines yet.

## How fast is it?

Nine small programs, each written the usual way in every language, compared with C (less is better):

| C | AETHER | Rust | Zig, without checks | Dart | Node |
|---:|---:|---:|---:|---:|---:|
| 1.00x | 0.69x | 0.90x | 0.98x | 1.45x | 1.97x |

Much of the lead comes from one program that sorts numbers; without it, it is 0.87x. AETHER loses to C in some of them. [All results, and why](benchmarks/README.md).

## A compiler written in its own language

The first compiler is written in Rust. There is now a second one in [`aetherc`](aetherc/), written in AETHER. The two give the same C code, byte for byte, for all programs in this repository, and the same messages about mistakes in code. More than 100,000 randomly changed programs didn't show a difference either.

So AETHER can build itself, and the result builds the same program again.

It is also a fair test of the language, because both do the same work the same way. This is the time and memory to turn a program into C code, before the C compiler starts:

| Program | Rust | AETHER |
|---|---:|---:|
| The AETHER compiler itself, 22,000 lines | 957 ms, 164 MB | 422 ms, 97 MB |
| The code editor | 192 ms, 64 MB | 128 ms, 39 MB |
| The terminal | 261 ms, 78 MB | 167 ms, 48 MB |
| "Hello, world!" | 3.8 ms, 12 MB | 2.1 ms, 12 MB |

The Rust one is still the one to install: the new one can't `run` programs without building them yet, and doesn't have the check for editors.

## What works today

This is young software. Expect changes and missing parts.

- **Works:** the checks for types and ownership, an interpreter, native programs through C, a standard library for text, collections, files and network, a UI library, and a compiler that can build itself.
- **Not yet:** macOS, apps with a window on Windows, tasks on several processor cores, `select`, a package manager, a tool that formats code, and some of the specification, such as checked effects.
- **Only with `run`:** a few rare things can't be built into a native program yet, such as calling a method that takes over an `any` value. `build` says so when it finds one.
- **On Windows:** `check`, `run` and `build` work for programs without a window, with the gcc or clang of MinGW-w64. Apps with a window and the compiler in [`aetherc`](aetherc/) still need Linux.
- **Tested on:** Linux and Windows 11, with x86-64 only.

[What is checked today](spec/04-types.md#11-what-the-compiler-checks-today) and [the roadmap](spec/10-roadmap.md) have the details.

## What is where

| Directory | Content |
|---|---|
| [`docs`](docs/) | Getting started, the language in ten minutes, all keywords |
| [`examples`](examples/) | 19 programs, from "Hello, world!" to a chat |
| [`apps`](apps/) | The terminal and the code editor |
| [`compiler`](compiler/) | The compiler in Rust, with all tests |
| [`compiler/std`](compiler/std/) | The standard library: text, collections, files, network, and apps with a window |
| [`aetherc`](aetherc/) | The compiler in AETHER |
| [`benchmarks`](benchmarks/) | Speed, compared with other languages and with kitty |
| [`editors`](editors/) | Colors and icons for VS Code |
| [`spec`](spec/) | The whole design |

## The specification

It describes the whole design, also what isn't built yet. Statements about speed in it are goals, not results.

| Chapter | Content |
|---|---|
| [00 Decisions](spec/00-decisions.md) | Contradictions in the requirements, how each was resolved, known limitations |
| [01 Philosophy](spec/01-philosophy.md) | Principles, and where performance can and can't come from |
| [02 Syntax](spec/02-syntax.md) | Full syntax and grammar |
| [03 Memory](spec/03-memory.md) | Ownership, views, regions, handles |
| [04 Types](spec/04-types.md) | Variants, abilities, generics, refinements, compile-time code |
| [05 Effects and concurrency](spec/05-effects-concurrency.md) | Effects, tasks, parallelism |
| [06 Compiler](spec/06-compiler.md) | Pipeline, IRs, optimization, tooling |
| [07 Standard library](spec/07-stdlib.md) | Modules and packages |
| [08 Examples](spec/08-examples.md) | 17 complete programs, in [`examples/`](examples/) |
| [09 Benchmarks](spec/09-benchmarks.md) | Methodology and targets |
| [10 Roadmap](spec/10-roadmap.md) | Nine phases with exit tests |
| [11 Innovations](spec/11-innovations.md) | Differences from Rust, with prior art |

`AETHER.md` is the superseded first draft.

## Working on it

```sh
cd compiler
cargo test --release                       # also runs every program in docs/
cargo clippy --release --all-targets
```

The tests need up to 6 GB of memory and a few minutes. They also run on Windows, where those that need Linux are left out. Both compilers have no dependencies except a C compiler. [`aetherc/README.md`](aetherc/README.md) says how the compiler works, step by step.

## License

[MIT](LICENSE): use it, change it and share it, also in commercial products, as long as the license text stays with it.
