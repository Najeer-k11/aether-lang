# Changes

## Not released yet

- The file explorer is an app of its own now, [Folio](https://github.com/Najeer-k11/folio). It isn't in `aether-apps-linux-x86_64.tar.gz` any more.
- Fixed: a job or a task can use what the library makes from borrowed text, such as `String.from(s)` or `s.to_lowercase()`. It was refused with "this job may outlive the data it uses", although it is a value of its own.

## 0.2.0 (2026-12-29)

Apps with a window for Windows, and work on other threads.

| | |
|---|---|
| `aether-linux-x86_64.tar.gz` | the compiler and its library, for every Linux distribution |
| `aether-windows-x86_64.zip` | the compiler and its library, for Windows |
| `aether-apps-linux-x86_64.tar.gz` | the terminal, the code editor and the file explorer, for Linux |

The compiler still needs a C compiler to build programs. [How to install it](https://github.com/Najeer-k11/aether-lang/blob/v0.2.0/docs/getting-started.md#1-install).

- **Apps with a window run on Windows**, drawn with Direct3D 12, with the fonts of the system. `tools/windows.sh`, which is in `share/aether` of the download for Linux, prepares a Linux computer to build them as one `.exe` that needs nothing else.
- `--target windows` makes a program for Windows on Linux, for `build` and `check`.
- A module can have another file for each system: `files.windows.ae` takes the place of `files.ae` in programs for Windows, and `files.linux.ae` does so for Linux.
- `ui.window(..., own_title: true)` lets an app draw the title of its window itself, with `ui.title_area`, `ui.minimize` and `ui.maximize`.
- `thread.run { ... }` does work on another thread, so that a window stays smooth meanwhile. The compiler refuses what several threads could change at the same time.
- Channels work between threads, so a job can report progress and send results in parts. A window draws a frame when something has come.
- **Can break programs:** a channel closes when one of its ends is gone. Then `send` fails and `recv` gives `None`, where they waited forever before.
- The file explorer searches in all folders below, and shows what it finds at once. It has a new look: graphite and paper brown, compact rows, a search field that is always there, and a line at the lower end for messages.
- Fixed: in the file explorer, Enter on a picture also opened it with another app, and Space closed it again at once.
- The file explorer reads folders on another thread instead of in another process, and `--measure` also scrolls while a folder is read again and again.
- **Can break programs:** each thread has its own `static var`s. A `const` or `static` can't hold a task, a region or a generator any more, nor a function that has captured variables.
- `ui.glass` draws a pane of glass: what is behind it shines through, blurred, and its rim bends the light like a lens.

## 0.1.0 (2026-12-26)

The first release. This is young software: expect changes and missing parts.

| | |
|---|---|
| `aether-linux-x86_64.tar.gz` | the compiler and its library, for every Linux distribution |
| `aether-windows-x86_64.zip` | the compiler and its library, for Windows |
| `aether-apps-linux-x86_64.tar.gz` | the terminal, the code editor and the file explorer, for Linux |

**The compiler needs a C compiler to build programs**: `gcc` or `clang` on Linux, and one of [MinGW-w64](https://www.mingw-w64.org) on Windows. [How to install it](https://github.com/Najeer-k11/aether-lang/blob/v0.1.0/docs/getting-started.md#1-install).

**The apps** need SDL 3.4 or newer, as in Ubuntu 26.04 and Arch, [some more libraries](https://github.com/Najeer-k11/aether-lang/blob/v0.1.0/docs/getting-started.md#4-the-first-app-with-a-window), libpng, libdeflate, libturbojpeg and libwebp, and a graphics driver with Vulkan.

What there is:

- The language: ownership without lifetimes to write, errors that can't be forgotten, and messages that say what to do.
- `aetherc check`, `run` and `build`. The compiler is written in AETHER and builds itself.
- A library for text, collections, files, the network, and apps with a window.
- New: [a file explorer](https://github.com/Najeer-k11/aether-lang/tree/v0.1.0/apps/files), made to be as smooth as the display allows.

What there isn't yet:

- Apps with a window on Windows. Programs without one work there.
- macOS, and processors other than x86-64.
- The programs for Windows aren't signed, so Windows may warn about them.
