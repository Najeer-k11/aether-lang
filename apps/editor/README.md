# A code editor

A fast code editor, written in AETHER: about 3,000 lines on top of the language's own UI library.

![The editor](../../docs/editor.png)

```sh
sh install.sh                  # builds it, and adds it to the apps of your desktop
aether-editor                  # the folder that you are in
aether-editor folder
aether-editor main.ae other.ae:12
```

It needs what every AETHER app with a window needs; see [getting started](../../docs/getting-started.md). So far it was only tested on Linux with x86-64.

## What it does

- **Colors** for AETHER, Rust, C, C++, Python, JavaScript, TypeScript, Dart, Go, Java, Kotlin, Swift, shell, Lua, SQL, CSS, shaders, JSON, TOML, YAML, settings, Markdown (also the code in it), HTML and patches.
- **Tabs**, a **list of files** at the side, and `Ctrl+P` to open a file by a few letters of its name.
- **Find and replace.** Large letters only matter if you type some.
- **Errors in AETHER code** appear while you type, about half a second after you stop. What is wrong gets a wavy line and the message stands behind it; the bottom of the window, or the mouse over it, says how to fix it. The whole package is checked, and files with errors are red. This needs the compiler, `aetherc`, which `install.sh` installs too.
- **Brackets and quotes** close themselves, new lines are indented, and the bracket that belongs to the one at the cursor is marked.
- **Saving by itself**, one second after you stop typing. It never writes over what another program has changed meanwhile: it asks. Only files with more than 200,000 lines wait for `Ctrl+S`.
- **Large files.** One with a million lines (72 MB) can be scrolled, searched and changed without waiting.
- All scripts and emoji, ligatures such as `->`, and input methods.

It doesn't have these yet: several cursors, wrapping of long lines, finding in all files, errors for other languages than AETHER, suggestions while typing, and folding. A row of text in Arabic or Hebrew is drawn right, but the cursor isn't always where the letter is.

## Keys

`Ctrl+Shift+P` shows all of them, and runs them too.

| Keys | |
|---|---|
| `Ctrl+P`, `Ctrl+N`, `Ctrl+W` | open a file, a new file, close it |
| `Ctrl+S`, `Ctrl+Shift+S` | save, save with another name |
| `Ctrl+Tab`, `Ctrl+Shift+Tab` | the next tab, the one before |
| `Ctrl+B` | show or hide the files |
| `Ctrl+F`, `F3`, `Shift+F3` | find, the next one, the one before |
| `Ctrl+H` | replace: `Tab` changes the field, `Enter` there replaces one, `Ctrl+Enter` all |
| `Ctrl+G`, `Ctrl+Shift+\` | go to a line, to the other bracket |
| `F8`, `Shift+F8` | go to the next error, to the one before |
| `Ctrl+Z`, `Ctrl+Y` | undo, do it again |
| `Ctrl+X`, `Ctrl+C`, `Ctrl+V` | cut, copy, paste; without a selection, the whole line |
| `Ctrl+L`, `Ctrl+Shift+K` | select the line, remove it |
| `Alt+Up`, `Alt+Down` | move the line; with `Shift`, copy it |
| `Ctrl+Enter`, `Ctrl+Shift+Enter` | a new line below, above |
| `Ctrl+/` | make a comment, or text of it |
| `Tab`, `Shift+Tab` | further in, further out |
| `Ctrl+=`, `Ctrl+-`, `Ctrl+0` | the size of the text |
| `Ctrl+,` | the settings |

## Settings

They are in `~/.config/aether/editor.conf`, a name and a value on each line. They count from the next start. These are the usual ones:

```
# font is the one of the system
font_size 14
line_height 1.6
ligatures yes
line_numbers relative     # or yes, or off
cursor block              # or line
lines_around_cursor 8
autosave yes
sidebar no
errors yes                # in AETHER code
color.background #2D353B
color.keyword #E67E80
```

`aetherc` says where the compiler is, if your shell doesn't find it.

The other colors: `text`, `quiet`, `sidebar`, `line`, `line_number`, `line_number_here`, `cursor`, `selection`, `found`, `found_here`, `error`, `good`, and for code `comment`, `function`, `string`, `escape`, `number`, `constant`, `type`, `builtin`, `property`, `sign`, `heading`, `strong`, `link`, `added`, `removed`.

## How it is made

| File | |
|---|---|
| `src/document.ae` | the text, the cursor, undoing, and what keys do |
| `src/cells.ae` | which cells of a line each character takes |
| `src/languages.ae`, `src/syntax.ae` | the languages, and the colors for them |
| `src/pane.ae` | how a file is drawn and scrolled, and the mouse |
| `src/find.ae` | finding text, and files by a few letters |
| `src/checker.ae`, `src/mistakes.ae` | running the compiler, and the errors that it finds |
| `src/files.ae` | reading, writing and listing files |
| `src/tree.ae` | the files at the side |
| `src/keys.ae`, `src/config.ae` | the keys and the settings |
| `src/app.ae`, `src/main.ae` | tabs, lists, questions, and the window |

`compiler/tests/editor.rs` checks what happens to text, among others with 2,400 random changes that are all undone and done again.

On a laptop with Intel graphics, the program needs about 0.1 ms to prepare each frame while scrolling and typing (without the work of the graphics card), and 101 MB with one file open.
