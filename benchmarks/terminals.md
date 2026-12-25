# The terminal compared with kitty

[`apps/terminal`](../apps/terminal/), which is written in AETHER, against kitty 0.51.1, one of the fastest terminals, written in C, Python and Go. Measured on 2026-12-25 with

```sh
hyprctl output create headless BENCH
python3 benchmarks/terminals.py --runs 7 --hyprland WORKSPACE "AETHER=aether-terminal" "kitty=kitty"
```

on a laptop with Intel graphics, in windows of 209 x 50 cells on an output with 1920 x 1080 pixels and 144 Hz, with the same font, colors, and 20,000 lines of history. Each number is the median of 7 runs, and of 28 for the start.

|  | AETHER | kitty | |
|---|---:|---:|---|
| Start, until a program can talk to it | 147 ms | **131 ms** | kitty is 11% faster |
| Plain text, 40 MB | **94 MB/s** | 77 MB/s | AETHER is 22% faster |
| Text with many colors, 20 MB | 126 MB/s | 120 MB/s | about the same |
| Many scripts and emoji, 10 MB | **88 MB/s** | 67 MB/s | AETHER is 31% faster |
| Whole screens, as from `htop` | 138 MB/s | **151 MB/s** | kitty is 9% faster |
| Memory after the start | **88 MB** | 118 MB | |
| Memory with a full history | **111 MB** | 258 MB | AETHER needs less than half |
| Processor time for the 40 MB of plain text | **0.35 s** | 0.51 s | |
| Processor use when nothing happens | 0.2% | 0.1% | |

## kitty's own benchmark

`kitten __benchmark__ --repetitions 100` sends the data that the authors of kitty have chosen. One run each, in MB/s:

|  | AETHER | kitty |
|---|---:|---:|
| **Only reading, nothing is drawn** | | |
| ASCII | 203 | 202 |
| Unicode | **218** | 180 |
| Characters made of several codes | 31 | **39** |
| Short control codes | 78 | **112** |
| Long control codes | 568 | **613** |
| Pictures | 430 | **592** |
| **With drawing and history** (`--render --with-scrollback`) | | |
| ASCII | 70 | **118** |
| Unicode | 135 | **144** |
| Characters made of several codes | **30** | 16 |
| Short control codes | 56 | **112** |
| Long control codes | 357 | **628** |
| Pictures | 232 | **584** |

## What this says

- **Text in any script is read about as fast as in kitty, or faster**, and needs less memory. The first version was up to 3.5 times slower than kitty at text that isn't English. It read one character at a time, and copied a whole table for each of them.
- **kitty is faster in its own benchmark when it draws at the same time.** It reads in one thread and draws in another; programs in AETHER have only one thread so far.
- **kitty is faster at control codes and pictures**, by up to 2.5 times.
- 40 MB in half a second is far more than anybody reads. In daily use, the time from a key to the letter on the screen matters more, and **that was not measured**: it needs a camera or a light sensor.
- Both were measured by the author of one of them. The script is there to check it.
