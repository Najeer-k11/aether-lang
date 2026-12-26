# Changes

## Not released yet

- `ui.glass` draws a pane of glass: what is behind it shines through, blurred, and its rim bends the light like a lens. The sidebar of the file explorer is made of it.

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
