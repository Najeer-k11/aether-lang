# 12: Background Threads

**Status: decided on 2026-12-27, being built.** Steps 1 to 3 of [§7](#7-steps) and the channels of step 4 are done, on Linux. On Windows, jobs are tasks of the one thread there until step 5.

## 1. The problem

A window at 144 Hz has 6.9 ms for each frame. Anything slower than that, in the block that draws the window, can be seen. Today all tasks take turns on one thread, and a task only lets others go on when it waits. So `spawn` doesn't help with work that keeps the processor busy, nor with a slow disk.

The file explorer solves this with other processes. That works, but `helper.ae` needs about 200 lines for it, with pipes and `trust`, and every result has to be turned into bytes and back.

**The goal:** a few lines without `trust` that move work off the window's thread, in every app.

**Not the goal here:** a faster `par for`, tasks that move between threads, a server on all cores. §7 says what this prepares for them.

## 2. How it looks

```aether
import std.thread
import std.thread.Job

type App { folder: Folder?, reading: Job[Folder ! Problem]?, problem: String }

App has {
    open(edit self, path: str) {
        let from = String.from(path)
        self.reading = Some(thread.run { read_folder(from) })
    }

    // In every frame. It never waits.
    frame(edit self) {
        if self.reading is Some(edit job) and job.take() is Some(result) {
            self.reading = None
            let folder = result catch { Gone(p) -> { self.problem = "{p} is gone"; return } }
            self.folder = Some(move folder)
        }
    }
}
```

There is no new keyword and no callback. The window draws a new frame by itself when a job has finished, so the app needs neither `ui.watch` nor `ui.animate`. The compiler of today accepts this code, with a stand-in for `std.thread`.

```text
run[T](alone: bool = false, move work: escaping () -> T): Job[T]
stopped(): bool                    // inside of a job: whether nobody wants its result any more

type Job[T]
[T] Job[T] has {
    take(edit self): T?            // the result, once, if it is there; never waits
    join(move self): T uses suspend // waits for it, for programs without a window
    cancel(self)
}
```

- **Where it runs.** Jobs share a few threads: one less than the processor has cores, and at least two. Those that find no free one wait in line. `alone: true` starts a thread only for this job. That is for work that may hang, such as reading from a network drive, or that lasts as long as the app.
- **Stopping.** Leaving a job behind, as with `self.reading = None` or a new job in its place, cancels it and doesn't wait. A cancelled job stops where it waits, like a task, or where it asks `thread.stopped()`. If it hangs in the system, its thread stays until that is over, and the window doesn't notice.
- **Mistakes.** An error is part of the result, as above. If a job is left behind, its error is too. An index outside of a list stops the whole program, as everywhere.
- **The end of the program** doesn't wait for jobs. One that writes a file has to be joined.

## 3. The model: each thread has its own world

A thread has its own tasks, its own scheduler and its own free memory. **A task never moves to another thread.** What crosses is only

1. what the block of a job takes over, on the way there,
2. its result, on the way back,
3. what goes through a channel, in both directions.

All of it moves: afterwards only one side has them. Nothing is copied, so a list with 100,000 names costs as much as an empty one.

So the scheduler stays as it is, only once for each thread, and `spawn`, `scope` and `Channel` behave as they do today, in the same order. They also work inside of a job.

### Other ways, and why not

| Way | Why not |
|---|---|
| `spawn` runs on all cores, as in [05 §4](05-effects-concurrency.md) | Everything that tasks share needs locks, also in programs that don't use this. The order of tasks becomes random. A window still needs a way to ask without waiting. |
| Threads with separate memory and copied messages, like Dart | Copying large results takes time on the window's thread, which is the problem to solve. The ownership rules already make moving safe. |
| Processes, as now | A result has to become bytes. They stay right for code that may crash, see §6. |

## 4. What may cross

The rules for a `spawn` outside of a `scope` already ask for most of it: the block owns all that it uses, and nothing in it is a raw pointer or belongs to a region. A job runs once, so its block may also move away what it has taken.

For threads, some things are refused that are fine for a task:

| Type | Task | Job | Why |
|---|---|---|---|
| Numbers, `String`, `Vec`, `Map`, own types made of these | yes | yes | they have one owner |
| Type parameters, `any` types | yes | **no** | nobody knows what is inside |
| Function values | yes | **no** | the count of their owners isn't safe, and their type doesn't say what is inside |
| `Sender`, `Receiver` | yes | yes, if what they carry may cross | a lock protects what both ends share |
| `Task`, `Job` | yes | **no** | they belong to the scheduler of a thread |
| `ui.Image` | yes | **no** | the list of pictures belongs to the window's thread. A job returns pixels, and the window makes the image. |

`ui.Image` is only a number inside, so the checker can't see this by itself. It needs a mark for such types, for the library only at first.

### Values of the whole program

- **`const` and `static`** are shared. Many are computed when they are first used, with a plain flag. Two threads could do that at the same time, so it needs a lock for the first time. Later uses only look at the flag.
- **`static` with an `Atomic` or a `Mutex`** can be reached from every function, so no rule about crossing can stop it. Today, `Atomic` is ordinary memory and `Mutex` a plain flag. **Both have to become real before the first thread starts.** A `static` or `const` with a task, a job, a region or a generator is refused. One with a channel or a `Mutex` is fine if what is inside may cross. So is one with a function that has captured something, because it may change that each time it is called.
- **`static var`: each thread gets its own.** All of them in this repository, in the UI library and in the file explorer, say "used by one task" or "one process" as the reason for `trust`. This keeps those reasons true, and picture decoding would work in a job without a change. It does change [02](02-syntax.md), which says that there is exactly one in the program.
- **Drawing in a job** would then go into a window that isn't there. It stops with "there is no window on this thread".

## 5. The runtime

| Part of `runtime.h` | Today | Then |
|---|---|---|
| Scheduler, timers, current task, stacks | one | one for each thread |
| Free lists for small blocks | one, without a lock | one for each thread. New pages come from a shared place, with one atomic step |
| `print` | one buffer | one buffer with a lock |
| Message for a full stack | one signal stack | one for each thread |
| Seed for hashing, arguments | set at the start | unchanged, only read |

**A block may be freed by another thread than the one that took it.** It then joins the free list there. That is correct, because the page says how large it is. But if one thread only takes and another only frees, the second list grows forever. So a thread collects the blocks that came from others, and hands them on 256 at a time through a shared list.

**Waking.** Each thread has a file (`eventfd`) that its scheduler waits for, together with sockets and timers. A finished job is put into the mailbox of the thread that started it, and rings there. `ui.window` already rests in the scheduler, so it wakes up. It then sees that there was mail, and draws a frame.

**Handing over the block.** Its count of owners must not be changed by both sides, so the starting thread gives its share away instead of keeping one for a moment.

**What it costs those who don't use it.** Tried out on 2026-12-27 by making the free lists and the task state thread-local in the C code, on a laptop with 16 threads, median of 25 and 12 runs:

| | gcc, before | after | clang, before | after |
|---|---:|---:|---:|---:|
| `aetherc` turns itself into C | 547 ms | 551 ms | 442 ms | 452 ms |
| `trees`, many small blocks | 39.6 ms | 40.3 ms | 47.1 ms | 47.3 ms |

That is 0 to 2%. The finished runtime was measured with the compiler and seven benchmarks, each with both C compilers, by the median. Fourteen of the 16 changed by between -6% and +1%. Two miss the limit of 2%: `trees` with gcc (+4.8%), which does little else than take and free blocks, and the compiler with clang (+3.5%). On Windows, some versions of gcc reach thread-local data through a function call, which would be slower. That has to be measured before Windows gets it.

**The interpreter** runs a job as a task on its one thread, with `static var`s of its own. The results are the same, but it doesn't get faster.

**Tasks that a job starts** outside of a `scope` end with the job, because its thread goes on to the next one.

## 6. What the apps gain

- **File explorer:** reading, sorting and searching folders becomes a job. Reading takes `alone: true`, for slow disks. **Pictures stay in processes:** they are read by C libraries, from files that anybody may have made. A broken one can crash a helper today, and the window goes on. In a thread, it would take the window with it. A process can also be stopped when it takes 20 seconds, a thread can't.
- **Editor:** reading large files and searching in a folder. The checker stays a process, because it is another program.
- **New apps:** anything that calculates, reads or packs, without `trust`.

## 7. Steps

Each one is useful alone and ends with a test. Both compilers have to change together, because they must write the same C code.

1. **A runtime that is ready** (done; Windows keeps one thread for now). State for each thread, the shared source of pages, the lock for constants and `print`, real `Atomic` and `Mutex`. *Exit:* all tests pass, the benchmarks lose at most 2%, and a C test with 16 threads runs clean under ThreadSanitizer.
2. **`std.thread`** on Linux (done): `run`, `take`, `join`, `cancel`, `stopped`, the rules of §4, and the window that wakes up. *Exit:* programs that must be refused are, and randomly changed programs with jobs run clean under ThreadSanitizer.
3. **The file explorer uses it** for folders (done: 0 of 2294 frames missed while a folder with 100,000 files was read 36 times). *Exit:* `--measure` with 100,000 files still misses no frame, also while the folder is read again and again.
4. **Channels between threads** (done), for progress and for results in parts. *Exit:* the same random test as in step 2, and a window that wakes up for each part.
5. **Windows.** Until then, jobs are tasks of the one thread there. They can use channels, but share its `static var`s.

### How a channel crosses

- **One lock for each channel**, which is only taken if there is more than one thread. Who waits is in a list of the channel, and is woken through the mailbox of its thread.
- **A channel closes when one of its ends is gone.** Before, the other side waited forever. With threads, nobody could notice that: a program only knows that all of its tasks wait if no other thread is at work.
- **The window:** if `try_recv` leaves a channel empty, the channel remembers the window, and the next item rings there once. If something is left, there is another frame, so a window may take only one item in each.

`par for` on several cores comes after that. It needs the same threads, and its check that rounds don't disturb each other exists already.

## 8. Decisions

All four were decided as proposed.

| | Decided | Instead of |
|---|---|---|
| **D1** | `thread.run { ... }` is the only way to another thread, and `spawn` stays on its own | `spawn` runs on all cores |
| **D2** | `static var` exists once for each thread | once in the program, and `trust` has to deal with it |
| **D3** | Leaving a job behind cancels it, and its error is ignored | it stops the program with the error, as for a task that nobody joined |
| **D4** | A mistake such as a wrong index in a job stops the program | only the job stops, and `take` says so. That needs a way to clean up after such a mistake, which doesn't exist |
