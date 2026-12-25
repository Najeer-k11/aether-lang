# A terminal in AETHER

It runs your shell in a window. Everything about it is written in AETHER, on top of [`std.ui`](../../spec/07-stdlib.md#12a-user-interfaces); the graphics card draws it. [How fast it is, compared with kitty](../../benchmarks/terminals.md).

```sh
cd compiler && cargo build --release
./target/release/aetherc build ../apps/terminal -o target/terminal
./target/terminal            # the shell
./target/terminal htop       # another program
./target/terminal --show photo.jpg   # inside of it: shows a picture
```

`./install.sh` builds it and adds it to the apps of the desktop, for the current user only.

Besides [the libraries for windows](../../docs/getting-started.md#4-the-first-app-with-a-window), it needs those that read pictures: libpng, libdeflate, libturbojpeg and libwebp. On Debian and Ubuntu, libpng comes with the others, and the rest is `sudo apt install libdeflate-dev libturbojpeg0-dev libwebp-dev`.

## Keys and mouse

| | |
|---|---|
| Ctrl+Shift+C, Ctrl+Shift+V | copy, paste |
| Ctrl+Shift+T, Ctrl+Shift+W | new tab, close it |
| Ctrl+Tab, Ctrl+Shift+Left and Right, Ctrl+Shift+1 to 9 | other tabs |
| Ctrl+Shift+`,` and `.`, or the mouse | move a tab |
| Ctrl+Shift+F, then Enter and Shift+Enter | search upwards, and down again; Escape ends it |
| Ctrl+Shift+I | pictures as letters, or as they are |
| Shift+Insert, middle button | paste what was selected last |
| Ctrl+Shift and `+`, `-`, Backspace | larger, smaller, usual text |
| wheel, touchpad, Ctrl+Shift and Up, Down, PageUp, PageDown, Home, End | earlier output |
| double click, triple click | select a word, a line |
| Ctrl and a click | open a link |
| Shift and the mouse | select in programs that use the mouse themselves |

## Settings

They are read from `~/.config/aether/terminal.conf`, or, if there is no such file, from the one of kitty: a name and a value on each line. These names are known: `font_size`, `window_padding_width`, `scrollback_lines`, `foreground`, `background`, `cursor`, `cursor_shape` (`block`, `beam` or `underline`), `selection_background`, `selection_foreground`, `color0` to `color255`, `active_tab_background`, `active_tab_foreground`, `inactive_tab_background`, `inactive_tab_foreground`, `font_family` (otherwise it is the `monospace` font of the system), `ligatures` (`no` keeps signs such as `!=` apart), `pictures` (`ascii`, `real` or `off`), and `shell`.

## Pictures

Pictures are drawn with letters: for each cell, the one whose shape is closest to that part of the picture, in its colors. Such a picture can be selected and copied like any text. Ctrl+Shift+I shows it as it is, and `pictures real` in the settings does that from the start.

Programs can send them with the graphics protocol of kitty (without its animations), the one of iTerm2, or as Sixel. PNG, JPEG, WebP and GIF (the first picture) are known.

Each picture is decoded by a process of its own, so the window never waits, and a broken file can't harm it. Only the size that is shown is kept, and JPEG and WebP files are decoded in a smaller size at once, which makes large photos fast.

## The files

| | |
|---|---|
| `src/main.ae` | the window with its tabs |
| `src/tab.ae` | one tab: input, selecting, scrolling back |
| `src/search.ae` | searching |
| `src/screen.ae` | the control codes that programs send |
| `src/grid.ae` | rows, cells, the history, and wrapping them again for another size |
| `src/paint.ae`, `src/boxes.ae` | drawing, with lines and blocks that join without gaps |
| `src/keys.ae` | which bytes a program gets for keys and the mouse |
| `src/shell.ae` | starting a program in a pseudoterminal |
| `src/config.ae` | the settings |
| `src/pictures.ae` | the ways in which programs send pictures |
| `src/gallery.ae` | which pictures are decoded when, and drawing them |
| `src/decode.ae` | reading the files of pictures, in a second process |
| `src/art.ae`, `src/letters.ae` | pictures made of letters; the shapes are written by `make-letters.py` |
| `src/files.ae`, `src/show.ae` | open files; the command `--show` |

It understands what xterm does, as far as programs use it: 24-bit colors, the second screen, the mouse, links, the clipboard (only writing), wavy and colored underlines, changes that are shown at once (mode 2026), and the first part of kitty's keyboard protocol. Not there yet: transparent backgrounds, and pictures inside of tmux.
