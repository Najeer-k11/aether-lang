# 09: Benchmark Methodology

There are **no results in this document**. It defines what will be measured, how, and which outcome would count as failure. First results from one laptop, which don't meet all of these rules yet, are in [`benchmarks/`](../benchmarks/README.md).

## 1. Rules

1. **Compare like with like.** Every benchmark has two tracks, reported separately:
   - **Idiomatic**: what a competent user writes first, using each language's standard library.
   - **Tuned**: the best an expert can do. Arenas, SIMD and unsafe code are allowed in every language.
2. **Other languages get experts too.** Each non-AETHER entry is open to improvement by that community, and the best submission is used.
3. **Same algorithm, same output.** Every run verifies a checksum of its result.
4. **State the safety level.** AETHER keeps overflow and bounds checks on. Rust is shown both by default and with `overflow-checks = on`. C and C++ are shown at `-O3`, and Zig as both ReleaseSafe and ReleaseFast.
5. **Publish losses.** Results where AETHER loses are listed first in every report.
6. **No special cases.** The compiler may not recognize a benchmark, and a change that helps only a benchmark is rejected.

## 2. Setup

| Item | Requirement |
|---|---|
| Machines | At least one x86-64 server, one AArch64 server and one laptop-class CPU. Exact model, microcode, kernel and memory layout are recorded |
| Compilers | Latest stable releases, pinned by hash. C and C++ with both Clang and GCC. Rust and AETHER on the same LLVM major version where possible |
| Flags | Published in full. Baseline CPU and `native` builds reported separately. PGO on for all languages that support it, or for none |
| Noise | Fixed CPU frequency, turbo off, isolated cores, pinned threads. One additional run on an untuned machine |
| Load generation | On a separate machine, for all network tests |

## 3. Statistics

- At least 30 process launches per configuration, interleaved between languages to cancel out drift.
- Report the median and a 95% bootstrap confidence interval, never only the best run.
- Two results are called different only if the intervals of their ratio exclude 1.0 **and** the difference exceeds 2%.
- Randomize link order and environment size, because code layout alone can shift results by several percent.
- Record hardware counters (instructions, cycles, cache and branch misses) to explain each result.
- Raw data and scripts are published, and one command reproduces a run.

## 4. What is measured

| Metric | Workloads | Method |
|---|---|---|
| **Startup time** | Hello world; a CLI that parses arguments and reads a small file | `fork` + `exec` to exit, warm and cold page cache |
| **Execution speed** | n-body, spectral norm, matrix multiply, SHA-256, JSON parsing, LZ4 decompression, regex-like scan, B-tree and hash map operations, sorting | Time per operation, plus counters |
| **Memory usage** | JSON tree of a 100 MB file; graph with 10M nodes; 1M idle tasks | Peak RSS, and bytes per element or task |
| **Allocation overhead** | Binary trees; compiler-style AST build and discard; request-scoped allocation | Time and allocation count, for heap and arena variants |
| **Binary size** | Hello world; JSON CLI; HTTP server; Cortex-M blink | Stripped size, at speed and size settings |
| **Compilation time** | 10k, 100k and 500k generated lines, plus ported real programs | Clean debug, clean release, one-function edit, no-op |
| **Concurrency throughput** | Channel ping-pong, fan-out and fan-in, parallel sort, contended map | Operations per second from 1 to all cores |
| **Tail latency** | HTTP echo, HTTP with 1 ms of work, key-value store | p50, p99, p99.9, p99.99 at fixed request rates |

**Tail latency** uses an *open-loop* generator: requests are sent on schedule whether or not earlier ones have finished, and latency counts from the scheduled time. Closed-loop tools hide stalls (coordinated omission).

**Microbenchmarks** are used to explain results, never as headline claims.

## 5. Targets and failure criteria

These are goals for 1.0, relative to the best other entry in the same track. They are hypotheses, not predictions.

| Area | Target | Investigate or redesign if |
|---|---|---|
| Tuned compute kernels | Within 3% of Clang C and Rust | More than 5% slower on any kernel |
| Cost of always-on overflow checks | ≤ 3% geometric mean, ≤ 10% worst case | Above either limit: revisit [C5](00-decisions.md) |
| Allocation-heavy, idiomatic track | ≥ 1.5× faster than idiomatic Rust, thanks to regions | Below 1.2×: regions aren't earning their complexity |
| Allocation-heavy, tuned track | Parity with Rust plus an arena crate | More than 5% slower |
| Startup, hello world | Within 10% of static C | More than 2× static C |
| Binary size, hello world | ≤ 1.2× Rust with `panic = abort` | Above 1.5× |
| Idle task memory | ≤ 160 bytes for a minimal task | Above 256 bytes |
| Tail latency, thread-per-core HTTP | p99.9 within 10% of the best Rust or C++ entry | More than 25% worse |
| Clean release build | No slower than equivalent Rust | More than 1.2× Rust |
| One-function debug rebuild, 500k lines | Under 1 s | Above 3 s |

## 6. Developer experience

Speed isn't the only claim, so usability is tested too:

- **Task study.** Programmers new to both languages complete the same tasks in AETHER and Rust, in random order. Measure completion, time, and number of ownership errors hit.
- **Diagnostics.** Percentage of seeded ownership bugs fixed from the error message alone.
- **Bug study.** Port known memory-safety and concurrency bugs, and count those rejected at compile time, trapped at run time or missed.

If the memory model isn't measurably easier to learn than Rust's, a core claim of the project has failed, and the report has to say so.

## 7. Continuous tracking

Every merge runs a short suite that counts instructions, which is stable on shared machines. The full suite runs nightly on dedicated hardware. A confirmed regression above 2% blocks a release until it is fixed or accepted in writing with a reason.
