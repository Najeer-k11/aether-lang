# AETHER

A design for a systems programming language built on **values, regions and effects**: native speed and memory safety, with no garbage collector and no lifetime annotations.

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

**Status: specification draft 0.2.** Programs are parsed, type-checked, checked for ownership, and then either run by an interpreter or compiled to a native program through C ([what is checked today](spec/04-types.md#11-what-the-compiler-checks-today), [the interpreter](spec/06-compiler.md#the-interpreter-today), [native code](spec/06-compiler.md#native-code-today)). Tasks still take turns on one thread. Performance statements in the specification are goals to be tested, not results; the [first benchmarks](benchmarks/README.md) compare AETHER with C, Rust, Zig, Dart and JavaScript.

```sh
cd compiler
cargo run --release -- run ../examples/04_types.ae   # check a program, then run it
cargo run --release -- build ../examples/10_threads.ae -o primes && ./primes   # native; needs clang or gcc
cargo run --release -- run ../examples/18_counter.ae  # a window; needs SDL3, Vulkan, FreeType, HarfBuzz, fontconfig, FriBidi
cargo run --release -- build ../apps/terminal -o target/terminal && ./target/terminal   # a whole app: a terminal
cargo run -- check ../examples/*.ae          # report syntax, type and ownership errors
cargo run -- types ../examples/02_variables.ae   # show the inferred types
cargo run -- tree ../examples/01_hello.ae    # print the syntax tree
cargo test
```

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
