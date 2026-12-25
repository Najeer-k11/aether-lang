# A sample project: notes

A small server keeps notes in a file, and a client talks to it. It is one program with several files, and it uses what a real service needs: files, the network, tasks and errors. It runs on Linux and on Windows.

```sh
bin/aetherc run examples/notes demo          # a server and a client in one go
```

```text
note 1 is kept
note 2 is kept
400 Bad Request: a note needs some text
1. write the report
2. water the plants
404 Not Found: there is only /notes here
2 notes are in notes-demo.txt
```

Or build it once, and use the server and the client apart:

```sh
bin/aetherc build examples/notes -o notes
./notes serve 127.0.0.1:8080 notes.txt       # in one terminal
./notes add 127.0.0.1:8080 "water the plants"
./notes list 127.0.0.1:8080
curl http://127.0.0.1:8080/notes             # it speaks HTTP, so other programs can ask too
```

## What is where

`aether.toml` gives the project its name. Each file in `src` is a module of that name: `src/store.ae` is `notes.store`.

| File | What it does | What it shows of AETHER |
|---|---|---|
| [`src/store.ae`](src/store.ae) | Reads the notes of a file, and writes them back when one is added | A type with methods; `edit self` where a method changes it; `!` and `try` for errors; a file that is replaced at once or not at all |
| [`src/http.ae`](src/http.ae) | Reads a request and writes an answer, and the same for the client | Views into bytes that were read, without copies; `is Some(...)` and `else`; one system call for two parts |
| [`src/main.ae`](src/main.ae) | The commands, the server and `demo` | `scope` and `spawn`: in `demo` the server is a task, and the client runs beside it; `catch` where a mistake shouldn't stop the program |

The server answers one client after the other, and gives up a client that says nothing for five seconds. While it waits for the network, other tasks go on, so `demo` needs no second program and no threads. A note can have 64 KB at most.

## How it becomes a program

`aetherc build examples/notes` does this, and `aetherc/README.md` has the files of each step:

1. It reads `aether.toml` and all files in `src`, and the parts of the library that they import.
2. It checks the types, and then who owns each value: a note that was moved can't be used again, and a view can't outlive what it looks at. Mistakes stop here, with the line and a hint.
3. It writes one file of C code, with [`runtime.h`](../../compiler/std/runtime.h) in front.
4. It starts `clang` or `gcc`, which makes the program. That program needs nothing else to run.

`aetherc check examples/notes` only does the first two steps, and `aetherc build examples/notes --emit-c` stops after the third.
