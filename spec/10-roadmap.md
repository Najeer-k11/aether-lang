# 10: Development Roadmap

Each phase ends with an **exit test**: something that either passes or doesn't. Durations assume a team of 4 to 6 experienced compiler engineers and are rough estimates. A single developer should plan for the reduced path in §3.

## 1. Phases

| Phase | Work | Exit test | Estimate |
|---|---|---|---|
| **1. Language specification** | Finalize chapters 00 to 07. Formal core calculus for views, regions and exclusivity. Soundness argument, mechanized for the core. Usability test of the syntax on paper with 10+ programmers | The core calculus has a checked soundness proof; every open question in §4 has an answer | 4 to 6 months |
| **2. Lexer and parser** | Lossless syntax tree, error recovery, formatter, editor grammar | All `examples/` parse; format is idempotent; 24 h of fuzzing without a crash | 2 to 3 months |
| **3. Type checker** | Name resolution, inference, abilities, exhaustiveness, effects. MIR and its interpreter. **Prototype ownership checker** ([C14](00-decisions.md)) | All examples type-check and run in the interpreter; a suite of 500+ programs that must be rejected is rejected | 8 to 12 months |
| **4. Compiler backend** | MIR → LLVM, then the fast debug backend. Debug info, linking, cross-compilation | Examples run natively on x86-64 and AArch64 Linux; interpreter and native output agree under differential fuzzing | 6 to 9 months |
| **5. Memory and ownership system** | Production exclusivity, region and range checking. Stack promotion, check elimination, diagnostics | No known soundness holes; 90% of ownership errors carry a suggested fix; cost of remaining checks measured | 6 to 9 months |
| **6. Standard library** | `core`, `alloc`, `std`, the three runtimes | The HTTP server example survives a 72 h load test; `core` runs on a Cortex-M board | 9 to 12 months |
| **7. Package manager** | Resolver, lockfile, registry, capability approval, `api.lock` | 20 real packages published; builds are reproducible bit for bit on two machines | 4 to 6 months |
| **8. Testing and benchmarking** | Full benchmark suite ([09](09-benchmarks.md)), sanitizers, usability study | First public report, including losses; every missed target has a decision attached | 4 to 6 months, then continuous |
| **9. Production readiness** | Self-hosting, security audit, stability policy, documentation, tier-1 platforms | Two outside teams run AETHER in production for 6 months; stage 2 and stage 3 compilers are identical | 12 months or more |

Phases 4 to 7 overlap. A realistic total is **4 to 6 years to 1.0**. Rust, Swift and Zig all needed years to stabilize, and there is no reason to expect less here.

### Apps with a user interface

AETHER is also meant for building apps. Linux on the desktop comes first. The steps:

1. Calling C libraries (done).
2. A window with mouse, keyboard and simple shapes, drawn by the graphics card (done: [`std.ui`](07-stdlib.md#12a-user-interfaces)).
3. Text in all scripts (done). FreeType, HarfBuzz, fontconfig and FriBidi do the work.
4. Clipping (done), smooth scrolling (done), rows and columns (done), and lists that only work on what can be seen (done). All of it on the CPU; the GPU only draws.
5. Widgets and state. UI code is plain functions that run for every frame, without callbacks:

```aether
counter(edit count: i32) {
    column(gap: 12) {
        text("Clicked {count} times")
        if button("Add one") { count += 1 }
    }
}
```

This works today.

6. Real apps, which show what is still missing. The first one is a terminal, [`apps/terminal`](../apps/terminal/README.md) (works); the next one is a code editor.

## 2. Go or no-go gates

| After | Question | If the answer is no |
|---|---|---|
| Phase 1 | Is the core calculus sound without lifetime variables? | Restrict returned views, or add explicit `from` annotations |
| Phase 3 | Can programmers port 5 real programs of about 2k lines without fighting L1 (no stored views)? | Rework view types before any backend work |
| Phase 5 | Are the overflow and bounds check costs within target? | Revisit [C5](00-decisions.md) |
| Phase 8 | Does AETHER clearly win anywhere that matters? | Stop, or reposition the project around safety and ergonomics |

## 3. Reduced path for a small team

1. Parser and formatter for the core syntax.
2. Type checker without effects or refinements.
3. MIR interpreter, enough to run examples 1 to 8.
4. Exclusivity and region checker. **This is the real experiment**: it shows whether the memory model works.
5. Emit C or use Cranelift for native code. Postpone LLVM, async, SIMD and the package manager.

This tests the main idea at a small fraction of the full cost.

## 4. Open questions for Phase 1

| # | Question |
|---|---|
| Q1 | Exact rules for what a returned view may depend on when it comes from an `any` call |
| Q2 | How generic code states that a type parameter may be a view type |
| Q3 | Whether effect polymorphism needs to be written by hand often enough to hurt |
| Q4 | Interaction of `RegionCell` with `noalias`: which facts the optimizer still gets |
| Q5 | Whether unmarked `edit self` receivers ([02 §4.3](02-syntax.md)) surprise readers |
| Q6 | How a region that owns values with destructors behaves when a task is cancelled |
| Q7 | Whether `api.lock` stays reviewable in large packages |

## 5. Main risks

| Risk | Mitigation |
|---|---|
| The memory model is unsound or too restrictive | Proof in Phase 1, prototype in Phase 3, before the expensive work |
| Too many features for the team | The reduced path; refinements and effects can ship later without breaking code |
| Compile times drift | Budgets enforced in CI from Phase 4 |
| No ecosystem | C import from the first native release |
| Dependence on a few people | Public decision records and a written spec from the start |
