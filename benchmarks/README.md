# First benchmarks

Nine small programs, each written the usual way in six languages, with the same algorithm and the same output. Measured on 2026-12-22 with `python3 benchmarks/run.py 15`.

## Where AETHER loses

- **`matmul`: 4 times slower than C and Rust.** Their inner loop uses SIMD; without it, C needs about 100 ms. AETHER checks the index arithmetic and the bounds in every step, which keeps the C compiler from using SIMD.
- **`spectral`: 3.5 times slower**, but only 1.3 times with `-O3`. `aetherc` passes `-O2`.
- **`fib`: 1.6 times slower than C.** This is the price of overflow and stack checks. Rust with overflow checks and safe Zig are slightly slower than AETHER here.
- **`nbody`: 1.5 times slower than C**, 1.3 times slower than Rust. Its loops check every index.
- **`sort`: 2.6 times slower than Rust**, whose sort is far more refined than the plain merge sort of AETHER. C is slower because `qsort` calls a function for each comparison.
- **`trees`: Dart is twice as fast**, because a garbage collector allocates small objects very cheaply. AETHER is ahead of Rust and close to C, which use the same `malloc`.

## Results

Time in milliseconds, median:

|  | C | AETHER | AETHER O3 | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 0.5 | 0.8 | 0.8 | 0.6 | 0.6 | 0.4 | 0.5 | 2.1 | 20.1 |
| fib | 202 | 316 | 316 | 236 | 334 | 354 | 209 | 462 | 620 |
| nbody | 98 | 147 | 136 | 111 | 112 | 101 | 101 | 151 | 225 |
| spectral | 132 | 458 | 174 | 132 | 147 | 150 | 132 | 167 | 239 |
| matmul | 57 | 231 | 196 | 56 | 55 | 128 | 96 | 244 | 351 |
| sieve | 180 | 180 | 176 | 179 | 182 | 181 | 176 | 197 | 208 |
| sort | 200 | 101 | 101 | 39 | 39 | 182 | 155 | 154 | 152 |
| map | 68 | 80 | 78 | 73 | 74 | 68 | 64 | 135 | 202 |
| words | 112 | 154 | 155 | 126 | 126 | 96 | 89 | 194 | 267 |
| trees | 144 | 153 | 154 | 185 | 184 | 161 | 115 | 73 | 121 |
| **compared to C** | **1.00x** | **1.45x** | **1.26x** | **0.90x** | **0.95x** | **1.17x** | **0.98x** | **1.45x** | **1.95x** |

Peak memory in MB:

|  | C | AETHER | AETHER O3 | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 2 | 4 | 4 | 2 | 2 | 1 | 1 | 8 | 49 |
| fib | 2 | 4 | 4 | 2 | 2 | 1 | 1 | 8 | 56 |
| nbody | 2 | 4 | 4 | 2 | 2 | 1 | 1 | 8 | 59 |
| spectral | 2 | 4 | 4 | 2 | 2 | 1 | 1 | 8 | 59 |
| matmul | 13 | 16 | 16 | 13 | 13 | 12 | 12 | 21 | 71 |
| sieve | 40 | 42 | 42 | 40 | 40 | 39 | 39 | 46 | 95 |
| sort | 17 | 20 | 20 | 18 | 18 | 10 | 10 | 16 | 67 |
| map | 14 | 20 | 20 | 16 | 16 | 14 | 14 | 32 | 85 |
| words | 13 | 14 | 14 | 10 | 10 | 6 | 5 | 50 | 88 |
| trees | 6 | 10 | 10 | 6 | 6 | 3 | 3 | 48 | 94 |

Size of the hello program in KB, without symbols:

|  | C | AETHER | AETHER O3 | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 14 | 14 | 14 | 329 | 329 | 588 | 491 | 6410 | - |

Widest 95% confidence interval: 13.0% of the median.

"Compared to C" is the geometric mean over the nine programs, without `hello`. Differences below about 10% on `sieve` mean nothing: it depends on memory speed and varies the most.

## What the columns mean

| Column | Version | Built with | Checks |
|---|---|---|---|
| C | clang 23.1.7 | `-O3` | none |
| AETHER | this repository | `aetherc build`, which uses clang `-O2` | overflow, bounds, stack |
| AETHER O3 | the same | the same C code with `-O3` | the same |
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
