# Performance

How fast programs in AETHER are, next to the same programs in C, Rust and Go, and what was changed to get there. Measured on 2026-12-26.

There is only one backend: `aetherc` writes C, and clang or gcc makes the program. A native backend doesn't exist, so there are no numbers for one.

## Results

Milliseconds for the whole process: the median, and in brackets the quartiles, so half of the runs were in between. Less is better. The nine benchmarks ran 12 times and the others 10 times, in random order, all languages mixed.

| | C | AETHER before | AETHER now | Rust | Rust, overflow checked | Go |
|---|---:|---:|---:|---:|---:|---:|
| fib | 234.3 (232.6-240.4) | 158.3 (156.4-161.8) | 157.1 (155.5-158.7) | 282.2 (278.3-284.2) | 409.0 (406.9-416.3) | 389.1 (384.8-392.6) |
| nbody | 138.4 (137.8-141.8) | 162.8 (160.9-166.8) | 124.9 (123.1-126.6) | 128.6 (127.4-130.3) | 128.3 (127.3-131.1) | 259.5 (258.0-260.6) |
| spectral | 153.6 (151.6-156.9) | 196.1 (195.5-198.0) | 155.7 (152.6-160.6) | 131.2 (130.3-134.6) | 169.9 (169.0-173.5) | 154.4 (153.1-157.5) |
| matmul | 90.0 (85.3-98.5) | 68.8 (68.3-73.2) | 69.8 (67.4-70.6) | 94.3 (84.8-102.0) | 86.1 (81.9-92.9) | 163.3 (158.7-172.1) |
| sieve | 217.3 (213.8-221.7) | 221.1 (217.4-225.2) | 220.0 (216.9-228.8) | 214.0 (210.9-225.3) | 224.4 (219.3-227.8) | 224.4 (221.9-226.9) |
| sort | 134.4 (132.8-136.3) | 146.8 (146.2-147.8) | 142.0 (139.9-142.7) | 136.0 (135.0-139.5) | 138.8 (137.8-139.9) | 153.3 (152.7-156.5) |
| map | 109.8 (107.5-111.0) | 170.4 (163.1-188.8) | 107.0 (101.4-109.3) | 149.2 (139.9-157.6) | 144.9 (139.2-157.8) | 165.4 (159.3-170.9) |
| words | 220.0 (209.7-250.2) | 186.1 (181.8-202.2) | 179.6 (173.4-181.3) | 205.5 (198.7-212.4) | 205.8 (200.2-215.2) | 283.6 (277.2-297.3) |
| trees | 171.9 (170.1-173.3) | 55.0 (54.3-55.9) | 55.4 (54.5-56.1) | 222.3 (218.3-224.7) | 224.9 (220.9-232.5) | 167.6 (165.3-176.0) |
| **compared to C** | **1.00x** | **0.89x** | **0.80x** | **1.06x** | **1.13x** | **1.33x** |

The last line is the geometric mean. Compared with Rust, AETHER took 0.85 times as long before and takes 0.76 times as long now.

Three larger programs, to see whether the changes help elsewhere. They don't count for the average:

| | C | AETHER before | AETHER now | Rust | Rust, overflow checked | Go |
|---|---:|---:|---:|---:|---:|---:|
| json | 491.1 (488.8-498.0) | 601.3 (595.0-622.9) | 292.6 (288.0-295.8) | 443.9 (440.4-447.3) | 436.8 (435.1-439.8) | 496.1 (493.1-500.1) |
| text | 53.0 (51.8-54.0) | 98.4 (97.7-100.0) | 60.2 (59.6-60.4) | 61.7 (61.2-62.9) | 61.2 (60.8-62.1) | 114.2 (112.4-116.4) |
| server | 222.5 (219.3-226.7) | 93.1 (91.5-93.4) | 87.1 (85.8-88.0) | 236.1 (234.9-237.3) | 238.8 (235.3-248.1) | 175.9 (171.9-179.9) |

- `json` writes a text of 3 MB, parses it into a tree and writes the tree again, 12 times.
- `text` takes a log of 8 MB apart, counts its words and replaces a part.
- `server` answers 256,000 HTTP requests of a client in the same process.

## Where AETHER still loses

- **`spectral`: 1.19 times as long as Rust.** It is as fast as C, and faster than Rust with overflow checks. With fat LTO, LLVM unrolls the loop before it looks for pairs, and then does two divisions at a time. For C code it unrolls later. Unrolling the loop twice in the C code, a cheaper conversion to `f64`, adding in blocks and `-flto` were tried; none was faster.
- **`sort`: 1.04 times as long as Rust.** That is what all checks cost together. Without any of them it takes as long as Rust, but they can't be proven unnecessary here.
- **`sieve`: 1.03 times as long as Rust**, which is less than the runs differ. All of them wait for memory.
- **`text`: 1.14 times as long as C.** The C program does less: it only knows ASCII letters, and its map has no random seed.

## Read this before quoting a number

- `trees` measures the allocators: AETHER's has no locks, because all tasks share one thread. It will get slower when they don't.
- `server` measures the design as well. The server and the client of AETHER are tasks on one thread. In the other languages they are two threads or goroutines, which have to wake each other. With many busy clients, those can use more cores and AETHER can't.
- `fib` is fast because `aetherc` puts copies of small recursive functions into themselves.
- C has no hash map, so its `map` and `words` use a small one made for them, without a random seed.
- Without `trees` and `fib`, AETHER takes 0.92 times as long as Rust.
- This is one laptop, in a virtual machine. There were no hardware counters, the clock wasn't fixed, and a browser was open. Differences below 5% mean little.

## The same conditions for all

Before anything was made faster, the comparison was made fair. That made AETHER look worse:

- `sort` called the library of each language: a radix sort in AETHER, others elsewhere. Now all have the same quicksort, line by line. AETHER went from 1.8 times as fast as Rust to slightly slower. The old program is `library_sort`: 26.9 ms in AETHER, 48.4 in Rust, 236.9 in C and 169.7 in Go.
- Rust is built with fat LTO now, which made `spectral` faster.
- Everything is built for the same processor, any with x86-64.
- The maps of Rust and Go have a random seed, so that nobody can prepare keys that collide. AETHER's had none, although the specification promised it. It has one now.

| | Built with |
|---|---|
| C | clang 21.1.8, `-O3 -march=x86-64` |
| AETHER | `aetherc build`, which uses the same clang with `-O3`, and checks for overflow, bounds and the stack |
| Rust | 1.101, `opt-level=3`, `lto=fat`, `codegen-units=1`, `target-cpu=x86-64`; checks bounds |
| Rust, overflow checked | also `overflow-checks=on`, so it checks about the same as AETHER |
| Go | 1.26.8, `GOAMD64=v1`; checks bounds |

Every run has to print the same as all others, or the measurement stops.

Machine: Intel Core i5-12450HX, Ubuntu 26.04 in WSL 2 on Windows 11. "Before" is the compiler of commit `3f248d1`.

## What was changed

Each change is one commit. It was kept if all tests passed and the gain was larger than the spread. No check was removed, unless it is proven to succeed, and nothing like `-ffast-math` is used.

| Change | Found in | Gain |
|---|---|---|
| Entries of a map with plain keys don't keep their hash, and `insert` looks first at what `get` has just found. The hash has a random seed. | `map` waited for memory 76% of the time | `map` -37% |
| The check of an index is an expression and not a function, and functions keep a copy of an `edit` slice | clang couldn't see that `xs[i].a` and `xs[i].b` are the same element, so it did one square root at a time | `nbody` -23%, `sort` -3% |
| A loop that multiplies the number it counts checks its sums once, for the last number. If they don't fit, the loop with all checks runs. | A third of the instructions in `spectral` were checks | `spectral` -21% |
| Numbers become text and back without libc where that is exact. ASCII letters change their case without a search in the table of Unicode. | `json` spent a third of its time in `printf` | `json` -51%, `text` -39% |

Tried and dropped: a function call for each lookup in a map, which the C compiler can leave out if it is the same again. It made `map` faster, but small maps 33% slower.

## Measure it again

```sh
python3 benchmarks/run.py 12 --langs "C,AETHER,Rust,Rust checked,Go" --compiler bin/aetherc --save new.json
```

The times of all runs are in [`benchmarks/performance.json`](../benchmarks/performance.json).
