# Getting started

## 1. Install

AETHER runs on **Linux**, and [on Windows](#on-windows). You need a C compiler, `gcc` or `clang`, and nothing else. It turns your programs into native ones.

| System | Command |
|---|---|
| Debian, Ubuntu | `sudo apt install gcc` |
| Arch | `sudo pacman -S gcc` |

Then get AETHER:

```sh
mkdir -p ~/.local
curl -L https://github.com/Najeer-k11/aether-lang/releases/latest/download/aether-linux-x86_64.tar.gz | tar xz -C ~/.local --strip-components=1
~/.local/bin/aetherc            # shows what it can do
```

It is in `~/.local/bin`, which many systems have in the `PATH` already, and its library in `~/.local/lib/aether`. The terminal and the code editor are in `aether-apps-linux-x86_64.tar.gz`, which is unpacked the same way. They need [the libraries for windows](#4-the-first-app-with-a-window), and libpng, libdeflate, libturbojpeg and libwebp for pictures.

### From source

In a copy of this repository:

```sh
mkdir bin
cc -std=gnu2x -O1 -fwrapv -fno-strict-aliasing -w -o bin/aetherc bootstrap/aetherc.c -lm
bin/aetherc            # shows what it can do
```

`bootstrap/aetherc.c` is the compiler, as the C code that it writes for itself. `bin/aetherc` finds the library in `compiler/std`, so the copy of the repository has to stay. Add `bin` to your `PATH`, and `aetherc` works everywhere. If the library is somewhere else, `AETHER_LIBRARY` says where.

The compiler can build itself again from its source, which then takes more time to make it faster:

```sh
bin/aetherc build aetherc -o bin/aetherc-new && mv bin/aetherc-new bin/aetherc
```

There is also the first compiler, written in Rust: `cd compiler && cargo build --release` makes `compiler/target/release/aetherc`. It takes the same commands, and its `run` needs no C compiler. Only the tests need it.

### On Windows

The C compiler has to be the gcc or clang of [MinGW-w64](https://www.mingw-w64.org), with its `bin` directory in your `PATH`. It was tested with gcc from [MSYS2](https://www.msys2.org) (`pacman -S mingw-w64-x86_64-gcc`, then `C:\msys64\mingw64\bin`) and with clang from [llvm-mingw](https://github.com/mstorsjo/llvm-mingw). The clang of Visual Studio can't do it; if that one is found first, set `CC` to the other one.

Download [`aether-windows-x86_64.zip`](https://github.com/Najeer-k11/aether-lang/releases/latest/download/aether-windows-x86_64.zip), unpack it, and add its `bin` directory to your `PATH`. `lib` has to stay next to it.

Or build it in a copy of this repository, in PowerShell:

```powershell
mkdir bin
gcc -std=gnu2x -O1 -fwrapv -fno-strict-aliasing -w -o bin\aetherc.exe bootstrap\aetherc.c -lm -lws2_32
bin\aetherc.exe run examples\01_hello.ae
bin\aetherc.exe build examples\04_types.ae -o types    # makes types.exe
.\types.exe
```

Files, the network and tasks work as on Linux. Of `std.os.posix`, only `mmap` for memory does. Apps with a window (chapter 4) run there too, and are easiest to build [on Linux](#a-window-on-windows).

## 2. The first program

Write this into `hello.ae`:

```aether
greet(name: str) { print("Hello, {name}!") }

main() {
    greet("world")
    var sum = 0
    for i in 1..=10 { sum += i }
    print("1 to 10 is {sum}")
}
```

Then:

```sh
aetherc run hello.ae               # check it and run it at once
aetherc build hello.ae -o hello    # make a native program
./hello
```

Both print:

```text
Hello, world!
1 to 10 is 55
```

`run` is good for trying things: it builds the program in a temporary place, starts it and removes it again. `build` makes a small, fast program that stays, and that needs nothing else to run.

| Command | What it does |
|---|---|
| `aetherc check file.ae` | only looks for mistakes |
| `aetherc check --lines file.ae` | the same for editors, with one line for each mistake |
| `aetherc run file.ae a b` | runs it, with the arguments `a` and `b` |
| `aetherc build file.ae -o name` | makes a native program |
| `aetherc build file.ae --emit-c` | writes the C code instead |
| `aetherc build file.ae --target windows` | makes a program for Windows, also on Linux |
| `aetherc types file.ae` | shows the type of every variable |

Instead of a file, each of them takes the directory of a package (see below).

## 3. When something is wrong

The compiler says where and why, and often what to do. This program

```
main() {
    let count = 1
    count += 1
}
```

gives

```
error: `count` can't be changed
 --> hello.ae:3:5
3 |     count += 1
  |     ^^^^^
  = help: declare it with `var` to change it
```

Some mistakes only show while a program runs, such as a number that gets too large or an index outside of a list. The program then stops and names the line, instead of going on with wrong data.

## 4. The first app with a window

Windows need a few libraries and a graphics driver with Vulkan:

| System | Command |
|---|---|
| Arch | `sudo pacman -S clang sdl3 freetype2 harfbuzz fontconfig fribidi` |
| Fedora | `sudo dnf install clang SDL3-devel freetype-devel harfbuzz-devel fontconfig-devel fribidi-devel` |
| Ubuntu 26.04 | `sudo apt install clang libsdl3-dev libfreetype-dev libharfbuzz-dev libfontconfig-dev libfribidi-dev` |

SDL has to be version 3.4 or newer, so Debian 13 and Ubuntu 25.04 are too old. Arch and Ubuntu 26.04 have been tested so far.

Write this into `counter.ae`:

```aether
import std.ui
import std.ui.{Rect, Font, rgb}

button(name: str, place: Rect): bool {
    let over = ui.hovered(place)
    ui.fill(place, if over { rgb(0x5B9BFF) } else { rgb(0x3B82F6) }, radius: 10)
    ui.draw_label(name, place, ui.White, Font(weight: 600))
    over and ui.input().pressed
}

main() ! ui.WindowError {
    var count = 0
    try ui.window("Counter", 320, 200) {
        ui.background(rgb(0x16181F))
        ui.draw_label("{count}", Rect(0, 20, 320, 80), ui.White, Font(size: 48))
        if button("Less", Rect(40, 120, 110, 44)) { count -= 1 }
        if button("More", Rect(170, 120, 110, 44)) { count += 1 }
        if ui.key_pressed(Escape) { ui.close() }
    }
}
```

```sh
aetherc build counter.ae -o counter
./counter
```

The block after `ui.window` describes the window as it is **now**. It runs again whenever something happens, so there is nothing to keep up to date: draw what `count` says, and change `count` when a button is pressed.

Where to go from here:

- [`examples/`](../examples/): small programs, from `01_hello.ae` to `19_chat.ae`, a chat with a smooth list and a field for typing
- [std.ui](../spec/07-stdlib.md#12a-user-interfaces): scrolling, lists, layout, text fields, images

### A window on Windows

The same app runs on Windows 10 and 11, with Direct3D 12 and the fonts of Windows. Build it on Linux, in a copy of this repository:

```sh
cc=$(tools/windows.sh)   # with the download: ~/.local/share/aether/windows.sh
CC=$cc aetherc build counter.ae --target windows -o counter.exe
```

The first line downloads SDL3, FreeType, HarfBuzz and FriBidi and builds them for Windows, which takes some minutes once. It needs [zig](https://ziglang.org), cmake, ninja and curl. All four end up inside of `counter.exe`, so that one file is all that somebody needs. If you give it to others, note that FriBidi has the LGPL.

## 5. A program with several files

A **package** is a directory with a file `aether.toml` and the code in `src/`:

```
shop/
    aether.toml
    src/
        main.ae
        prices.ae
```

`aether.toml`:

```toml
name = "shop"
version = "0.1.0"
```

`src/prices.ae`. Only what has `export` can be used by other files:

```
export type Item { export name: String, export cents: i64 }

export total(items: [Item]): i64 {
    var sum = 0
    for i in items { sum += i.cents }
    sum
}
```

`src/main.ae`. A module is called like the package and the file:

```
import shop.prices.{Item, total}

main() {
    let items = [Item(String.from("tea"), 350), Item(String.from("cake"), 420)]
    print("{items.len} things for {f64(total(items)) / 100:.2}")
}
```

```sh
aetherc run shop
aetherc build shop -o shop/shop
```

prints `2 things for 7.70`.

[`apps/terminal`](../apps/terminal/) is a real package, a whole terminal in about 5,000 lines, and [`apps/editor`](../apps/editor/) a code editor in about 3,000. [Folio](https://github.com/Najeer-k11/folio), a file explorer, shows how an app looks in a repository of its own.

## 6. Colors in the editor

For VS Code there is an extension in [`editors/vscode`](../editors/vscode/), with a file icon for `.ae`:

```sh
cd editors/vscode
python3 package.py
code --install-extension aether.vsix
```

Next: [the language in ten minutes](language.md), and [all keywords](keywords.md).
