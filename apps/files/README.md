# A file explorer in AETHER

A list or tiles, previews of pictures, a search through all folders below, and the usual work with files. The window is calm: graphite, with the light brown of paper folders. Files glide to their new places, and a picture grows out of its small one. Written in AETHER, on top of [`std.ui`](../../spec/07-stdlib.md#12a-user-interfaces).

```sh
cd compiler && cargo build --release
./target/release/aetherc build ../apps/files -o target/files
./target/files                    # the home folder
./target/files ~/Pictures         # another one
./target/files --measure folder   # uses itself for 20 seconds, and says how smooth that was
```

`./install.sh` builds it and adds it to the apps of the desktop, for the current user only.

It needs [the libraries for windows](../../docs/getting-started.md#4-the-first-app-with-a-window), and those that read pictures: libpng, libdeflate, libturbojpeg and libwebp ([their names on Debian and Ubuntu](../terminal/README.md)). `gio` moves files to the trash, and `xdg-open` opens them.

## Keys and mouse

| | |
|---|---|
| typing, or Ctrl+F | search in this folder and in all below it; Escape ends it |
| Enter, or a double click | open |
| Space | show a picture; Left and Right go on, Escape closes it |
| Backspace, Alt+Up | the folder above |
| Alt+Left, Alt+Right | back, and ahead again |
| arrows, PageUp, PageDown, Home, End | move; with Shift, select on the way |
| Ctrl or Shift and a click, Ctrl+A | select several |
| Ctrl+C, Ctrl+X, Ctrl+V | copy, cut, paste files |
| Ctrl+Shift+C | copy the path as text |
| F2, Ctrl+N, Delete | rename, new folder, move to the trash |
| Ctrl+1, Ctrl+2 | list, tiles |
| Ctrl+H, F5 | hidden files, read again |
| F12 | how smooth it is right now |

A click on "Name", "Size" or "Changed" sorts, and another one turns the order around. Pasting never replaces a file: the new one gets another name. Changes that other programs make appear by themselves, but not during a search.

**Searching** shows what is in this folder at once. What is in the folders below follows, the nearest ones first, with the way to it next to its name. It is added at the end, so nothing moves away from the mouse. "Show in its folder" in the menu goes there. It looks at names only, not at what is in the files, leaves out hidden folders unless they are shown, doesn't follow links to folders, and stops after 5,000 files.

## Why it is smooth

A display with 144 Hz shows a frame every 6.9 ms, and a single one that is late can be seen. So the window never waits for anything:

- **Another thread reads and sorts folders**, with [`thread.run`](../../docs/language.md#work-on-another-thread). A slow disk can't stop the window, and even a huge list is handed over at once.
- **Another thread searches the folders below** and sends what it finds [through a channel](../../docs/language.md#work-on-another-thread), 200 files at a time at most. The window takes one part in each frame.
- **Other processes read pictures.** There are five, and they are the same program, started with `--helper`. C libraries read the files there, so a broken picture can crash a helper, but not the window.
- **Large things come in pieces.** A large picture takes several frames on its way to the graphics card. Searching stops after 1.2 ms and goes on in the next frame.
- **Only what can be seen is drawn**, so 100,000 files cost as much as 20.
- **Movements are springs.** They can be sent somewhere else at any time and keep their speed, so nothing jumps when one clicks quickly.

Measured with `--measure` on 2026-12-26, on a laptop on battery with a display of 144 Hz and the graphics of an Intel processor (RPL-P), in a window of 949 × 515 points:

| | frames | missed | longest | work for a frame, on average | at most |
|---|---|---|---|---|---|
| folder with 100,000 files | 1862 | 0 | 9.6 ms | 0.25 ms | 1.97 ms |
| the same, while it was read 36 times (2026-12-27, on mains power) | 2294 | 0 | 7.7 ms | 0.05 ms | 0.43 ms |
| the new look, also searching 2,000 folders below (2026-12-27, on mains power) | 2728 | 0 | 9.7 ms | 0.06 ms | 1.70 ms |
| folder with 24 photos | 1862 | 1 | 12.6 ms | 0.24 ms | 1.71 ms |

"Work" is the time of the processor for the app's own part of a frame. The time between two frames is never quite even; a frame counts as missed when it is closer to two than to one. When nothing moves, nothing is drawn, and it needs no processor time (with X11 a little, because the library has to look for events there).

## The files

| | |
|---|---|
| `src/main.ae` | the window |
| `src/app.ae` | going to folders, commands, keys, and drawing it all |
| `src/folder.ae` | one folder: where each file is, on its way too; selecting and searching |
| `src/viewer.ae` | a picture in front of everything |
| `src/thumbs.ae` | which pictures are read when |
| `src/helper.ae` | the other processes, for pictures |
| `src/disk.ae` | reading, sorting, searching, renaming and watching folders |
| `src/decode.ae` | reading the files of pictures |
| `src/motion.ae` | springs |
| `src/art.ae`, `src/words.ae` | signs and colors; names that don't fit |
| `src/meter.ae`, `src/tour.ae` | measuring |

Not there yet: dragging files, several windows or tabs, zooming in pictures, undoing, and a progress bar for copying. Names that aren't UTF-8 can't be opened.
