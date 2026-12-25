# First benchmarks

The language compared with others. There is also [the terminal compared with kitty](terminals.md).

**These are older results.** [`docs/performance.md`](../docs/performance.md) has the current ones, with C, Rust and Go. Since then, AETHER has become faster, Rust is built with fat LTO, and `sort` is the same quicksort in all languages. What is called `sort` on this page is `library_sort` now.

Nine small programs, each written the usual way in six languages, with the same algorithm and the same output. Measured on 2026-12-22 with `python3 benchmarks/run.py 15`.

## Where AETHER loses

- **`spectral`: 1.3 times slower than C**, 1.15 times slower than Rust with overflow checks. The checks on its index arithmetic can't be proven unnecessary; without them it is as fast as C.
- **`nbody`: 1.3 times slower than C**, 1.1 times slower than Rust. The checks cost nothing here. clang does two calculations at a time with SIMD, and it finds more such pairs in the C program than in the code that AETHER generates. Without SIMD both take 140 ms, and C built with gcc takes about 135 ms.
- **`words`: 1.3 times slower than Zig**, and about as fast as C and Rust.

`matmul`, `sieve` and `map` are as fast as in C.

## Where AETHER wins, and why

- **`sort`: 10 times faster than C.** Numbers are sorted byte by byte (radix sort) instead of by comparing them. This works for lists of numbers and `char`. Anything else uses a merge sort, which is much closer to the others.
- **`trees`: 3 times faster than C.** Small blocks come from an allocator without locks, because tasks take turns on one thread. It will need changes when they don't. An optional `Own` is stored as a plain pointer.
- **`fib`: 1.6 times faster than clang's C.** `aetherc` puts copies of small recursive functions into themselves. gcc does this too: with it, the C program needs about 98 ms, less than AETHER.

`sort` counts for much in the average: without it, AETHER takes 0.87 times as long as C. An expert could make the C programs faster in the same ways; these compare what each language does by itself.

## Results

Time in milliseconds, median:

|  | C | AETHER | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 0.6 | 0.8 | 0.7 | 0.6 | 0.5 | 0.5 | 2.0 | 20.2 |
| fib | 202 | 125 | 238 | 334 | 354 | 210 | 462 | 621 |
| nbody | 98 | 124 | 111 | 111 | 101 | 101 | 150 | 225 |
| spectral | 132 | 170 | 133 | 147 | 150 | 132 | 167 | 239 |
| matmul | 57 | 56 | 56 | 56 | 128 | 97 | 244 | 352 |
| sieve | 179 | 183 | 180 | 180 | 180 | 175 | 196 | 224 |
| sort | 200 | 21 | 39 | 39 | 182 | 155 | 154 | 152 |
| map | 68 | 67 | 73 | 74 | 68 | 64 | 135 | 203 |
| words | 112 | 117 | 126 | 127 | 95 | 89 | 192 | 270 |
| trees | 144 | 46 | 186 | 184 | 161 | 115 | 74 | 122 |
| **compared to C** | **1.00x** | **0.69x** | **0.90x** | **0.95x** | **1.17x** | **0.98x** | **1.45x** | **1.97x** |

Peak memory in MB:

|  | C | AETHER | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 2 | 4 | 2 | 2 | 1 | 1 | 8 | 49 |
| fib | 2 | 6 | 2 | 2 | 1 | 1 | 7 | 56 |
| nbody | 2 | 6 | 2 | 2 | 1 | 1 | 8 | 59 |
| spectral | 2 | 6 | 2 | 2 | 1 | 1 | 8 | 59 |
| matmul | 13 | 18 | 13 | 13 | 12 | 12 | 22 | 71 |
| sieve | 40 | 44 | 40 | 40 | 39 | 39 | 46 | 95 |
| sort | 17 | 22 | 18 | 18 | 10 | 10 | 16 | 67 |
| map | 14 | 22 | 16 | 16 | 14 | 14 | 32 | 85 |
| words | 13 | 15 | 10 | 10 | 6 | 5 | 50 | 88 |
| trees | 6 | 6 | 6 | 6 | 3 | 3 | 48 | 94 |

Size of the hello program in KB, without symbols:

|  | C | AETHER | Rust | Rust checked | Zig safe | Zig fast | Dart | Node |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| hello | 14 | 14 | 329 | 329 | 588 | 491 | 6410 | - |

Widest 95% confidence interval: 8.2% of the median.

"Compared to C" is the geometric mean over the nine programs, without `hello`. Differences below about 10% on `sieve` and `matmul` mean nothing: they depend on memory speed and vary the most between runs.

## What changed

All on the same day, in milliseconds. None of the changes was made for one program only.

| | first | loops, `-O3` | library, recursion |
|---|---:|---:|---:|
| fib | 316 | 317 | 125 |
| nbody | 147 | 124 | 124 |
| spectral | 458 | 171 | 170 |
| matmul | 231 | 64 | 56 |
| sieve | 180 | 151 | 183 |
| sort | 101 | 102 | 21 |
| map | 80 | 81 | 67 |
| words | 154 | 155 | 117 |
| trees | 153 | 157 | 46 |
| **compared to C** | **1.45x** | **1.08x** | **0.69x** |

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

## Compared with Go

The same programs are in [`go`](go/). The numbers above don't have Go, so these are from another machine: a laptop with an Intel Core i5-12450HX and Ubuntu 26.04 in WSL 2, with clang 21, Rust 1.101 and Go 1.26; 10 rounds, median, in milliseconds. The compiler was the one in AETHER, built from `bootstrap/aetherc.c`.

| | C | AETHER | Rust | Rust, with checks | Go |
|---|---:|---:|---:|---:|---:|
| hello | 0.6 | 0.6 | 0.8 | 0.7 | 1.4 |
| fib | 236 | 153 | 233 | 415 | 388 |
| nbody | 139 | 163 | 129 | 128 | 262 |
| spectral | 153 | 200 | 154 | 171 | 155 |
| matmul | 88 | 69 | 87 | 88 | 160 |
| sieve | 241 | 245 | 243 | 243 | 250 |
| sort | 237 | 28 | 50 | 50 | 172 |
| map | 114 | 168 | 156 | 151 | 172 |
| words | 220 | 187 | 221 | 225 | 298 |
| trees | 173 | 57 | 242 | 241 | 168 |
| **compared to C** | **1.00x** | **0.70x** | **0.89x** | **0.97x** | **1.27x** |

AETHER is slower than Rust in `nbody`, `spectral` and `map`, and slower than Go in `spectral`. It is faster than both in the other programs, or as fast. Against C it loses the same three here; `map` takes 1.47 times as long, which is more than on the machine above. Without `sort`, it takes 0.87 times as long as C, Rust 1.07 and Go 1.36. The widest 95% confidence interval was 11.9% of the median, which is more than on the machine above.

The hello program has 19 KB in AETHER, 329 KB in Rust and 1,551 KB in Go.

## How it is measured

- Time is that of the whole process, including its start. That costs Node about 20 ms and the others at most 2 ms.
- 15 rounds. Each runs every program once, in a random order, so that slow changes of the machine hit all languages alike.
- Machine: a laptop with an Intel Core i7-13620H and Linux 7.3.8, kept on its 6 fast cores.

## What this doesn't show

- The rules in [chapter 9](../spec/09-benchmarks.md) ask for more: 30 runs, a fixed processor frequency, several machines and a tuned version of each program. Turbo was on here.
- Everything uses one thread. AETHER's tasks run on one core so far, so a parallel comparison would be lost before it starts.
- C has no hash map, so `map` and `words` use a small one written for them. Rust's default hash function is slower but resists attacks.
- These are small programs. They say little about large ones.
