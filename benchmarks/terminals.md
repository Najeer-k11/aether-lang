# The terminal compared with kitty

[`apps/terminal`](../apps/terminal/), which is written in AETHER, against kitty 0.51.1, one of the fastest terminals, written in C, Python and Go. Measured on 2026-12-25 with

```sh
hyprctl output create headless BENCH
python3 benchmarks/terminals.py --runs 7 --hyprland WORKSPACE "AETHER=aether-terminal" "kitty=kitty"
```

on a laptop with Intel graphics, in windows of 209 x 50 cells on an output with 1920 x 1080 pixels and 144 Hz, with the same font, colors, and 20,000 lines of history. Each number is the median of 7 runs, and of 28 for the start.

|  | AETHER | kitty | |
|---|---:|---:|---|
| Start, until a program can talk to it | 145 ms | **132 ms** | kitty is 10% faster |
| Plain text, 40 MB | **94 MB/s** | 79 MB/s | AETHER is 19% faster |
| Text with many colors, 20 MB | **132 MB/s** | 121 MB/s | AETHER is 9% faster |
| Many scripts and emoji, 10 MB | 38 MB/s | **65 MB/s** | kitty is 1.7 times as fast |
| Whole screens, as from `htop` | 146 MB/s | **152 MB/s** | about the same |
| Memory after the start | **89 MB** | 122 MB | |
| Memory with a full history | **112 MB** | 261 MB | AETHER needs less than half |
| Processor time for the 40 MB of plain text | **0.35 s** | 0.51 s | |
| Processor use when nothing happens | 0.1% | 0.1% | |

## kitty's own benchmark

`kitten __benchmark__ --repetitions 100` sends the data that the authors of kitty have chosen. One run each, in MB/s:

|  | AETHER | kitty |
|---|---:|---:|
| **Only reading, nothing is drawn** | | |
| ASCII | 201 | 203 |
| Unicode | 59 | **185** |
| Characters made of several codes | 21 | **40** |
| Short control codes | 88 | **114** |
| Long control codes | 590 | 618 |
| Pictures | 462 | **570** |
| **With drawing and history** (`--render --with-scrollback`) | | |
| ASCII | 71 | **113** |
| Unicode | 41 | **144** |
| Characters made of several codes | **20** | 16 |
| Short control codes | 68 | **115** |
| Long control codes | 354 | **634** |
| Pictures | 292 | **577** |

## What this says

- **kitty is faster at reading text that isn't English**, by 1.7 to 3.5 times. This is the largest difference. `apps/terminal` reads such text one character at a time.
- **kitty is faster in its own benchmark when it draws at the same time.** It reads in one thread and draws in another; programs in AETHER have only one thread so far.
- **AETHER is a little faster at plain and colored text** in the first test, and needs less memory.
- 40 MB in half a second is far more than anybody reads. In daily use, the time from a key to the letter on the screen matters more, and **that was not measured**: it needs a camera or a light sensor.
- Both were measured by the author of one of them. The script is there to check it.
