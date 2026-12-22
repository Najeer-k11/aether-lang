# First benchmarks

Nine small programs, each written the usual way in six languages, with the same algorithm and the same output. Measured on 2026-12-22 with `python3 benchmarks/run.py 15`.

## Where AETHER loses

- **`fib`: 1.5 times slower than C.** This is the price of overflow and stack checks. Rust with overflow checks and safe Zig are slightly slower than AETHER here.
- **`spectral`: 1.3 times slower than C**, 1.15 times slower than Rust with overflow checks. The checks on its index arithmetic can't be proven unnecessary; without them it is as fast as C.
- **`nbody`: 1.3 times slower than C**, 1.1 times slower than Rust. C knows that there are exactly 5 bodies. Without knowing it, C needs about 137 ms, more than AETHER.
- **`words`: 1.3 times slower than C**, 1.2 times slower than Rust.
- **`map`: 1.2 times slower than C**, 1.1 times slower than Rust.
- **`sort`: 2.6 times slower than Rust**, whose sort is far more refined than the plain merge sort of AETHER. C is slower because `qsort` calls a function for each comparison.
- **`trees`: Dart is twice as fast**, because a garbage collector allocates small objects very cheaply. AETHER is ahead of Rust and close to C, which use the same `malloc`.

`sort` flatters AETHER in the average: without it, AETHER takes 1.19 times as long as C.

## Results

Time in milliseconds, median:

|  | C | AETHER | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 0.5 | 0.8 | 0.6 | 0.6 | 0.5 | 0.5 | 2.0 | 20.3 |
| fib | 205 | 317 | 238 | 335 | 355 | 210 | 463 | 637 |
| nbody | 98 | 124 | 112 | 112 | 101 | 102 | 151 | 226 |
| spectral | 133 | 171 | 133 | 148 | 151 | 133 | 168 | 242 |
| matmul | 63 | 64 | 62 | 62 | 131 | 98 | 246 | 355 |
| sieve | 163 | 151 | 166 | 166 | 159 | 156 | 180 | 213 |
| sort | 201 | 102 | 39 | 40 | 183 | 156 | 154 | 153 |
| map | 68 | 81 | 74 | 76 | 69 | 64 | 136 | 205 |
| words | 116 | 155 | 127 | 128 | 98 | 91 | 196 | 273 |
| trees | 145 | 157 | 186 | 185 | 162 | 116 | 78 | 122 |
| **compared to C** | **1.00x** | **1.08x** | **0.90x** | **0.95x** | **1.15x** | **0.97x** | **1.44x** | **1.96x** |

Peak memory in MB:

|  | C | AETHER | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 2 | 4 | 2 | 2 | 1 | 1 | 8 | 49 |
| fib | 2 | 4 | 2 | 2 | 1 | 1 | 8 | 56 |
| nbody | 2 | 4 | 2 | 2 | 1 | 1 | 8 | 59 |
| spectral | 2 | 4 | 2 | 2 | 1 | 1 | 8 | 59 |
| matmul | 13 | 16 | 13 | 13 | 12 | 12 | 22 | 70 |
| sieve | 40 | 42 | 40 | 40 | 39 | 39 | 46 | 95 |
| sort | 17 | 20 | 18 | 18 | 10 | 10 | 16 | 67 |
| map | 14 | 20 | 16 | 16 | 14 | 14 | 32 | 85 |
| words | 13 | 14 | 10 | 10 | 6 | 5 | 50 | 87 |
| trees | 6 | 10 | 6 | 6 | 3 | 3 | 48 | 94 |

Size of the hello program in KB, without symbols:

|  | C | AETHER | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 14 | 14 | 329 | 329 | 588 | 491 | 6410 | - |

Widest 95% confidence interval: 12.1% of the median.

"Compared to C" is the geometric mean over the nine programs, without `hello`. Differences below about 10% on `sieve` and `matmul` mean nothing: they depend on memory speed and vary the most between runs.

## What changed since the first run

The first run, earlier on the same day, had AETHER at 1.45 times C. Two changes to the compiler, neither made for one program:

| | first | now | why |
|---|---:|---:|---|
| matmul | 231 | 64 | Loops count in a form that lets the C compiler prove the checks unnecessary and use SIMD |
| spectral | 458 | 171 | `aetherc` passes `-O3` instead of `-O2` |
| nbody | 147 | 124 | both |

The effect on `matmul` doesn't depend on a size that is known in advance: with one read at run time, AETHER and Rust both take about 60 ms.

## What the columns mean

| Column | Version | Built with | Checks |
|---|---|---|---|
| C | clang 23.1.7 | `-O3` | none |
| AETHER | this repository | `aetherc build`, which uses clang `-O3` | overflow, bounds, stack |
| Rust | 1.99.1 | `-Copt-level=3 -Ccodegen-units=1` | bounds |
| Rust checked | 1.99.1 | also `-Coverflow-checks=on` | overflow, bounds |
| Zig safe | 0.17.1 | `-OReleaseSafe` | overflow, bounds |
| Zig fast | 0.17.1 | `-OReleaseFast` | none |
| Dart | 3.14.0 | `dart compile exe` | bounds |
| Node | 26.15.0 | nothing, it compiles while running | bounds |

Everything is built for a baseline x86-64 processor.

## How it is measured

- Time is that of the whole process, including its start. That costs Node about 20 ms and the others at most 2 ms.
- 15 rounds. Each runs every program once, in a random order, so that slow changes of the machine hit all languages alike.
- Machine: a laptop with an Intel Core i7-13620H and Linux 7.3.8, kept on its 6 fast cores.

## What this doesn't show

- The rules in [chapter 9](../spec/09-benchmarks.md) ask for more: 30 runs, a fixed processor frequency, several machines and a tuned version of each program. Turbo was on here.
- Everything uses one thread. AETHER's tasks run on one core so far, so a parallel comparison would be lost before it starts.
- C has no hash map, so `map` and `words` use a small one written for them. Rust's default hash function is slower but resists attacks.
- These are small programs. They say little about large ones.
