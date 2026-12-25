# The compiler as C code

`aetherc.c` is the compiler of [`aetherc`](../aetherc/), which is written in AETHER, as the C code that it writes for itself. It is here so that a C compiler is all that is needed to build AETHER. The same file is for Linux and for Windows.

```sh
mkdir -p bin
cc -std=gnu2x -O1 -fwrapv -fno-strict-aliasing -w -o bin/aetherc bootstrap/aetherc.c -lm              # Linux
gcc -std=gnu2x -O1 -fwrapv -fno-strict-aliasing -w -o bin/aetherc.exe bootstrap/aetherc.c -lm -lws2_32   # Windows, with MinGW-w64
```

The C code needs `-fwrapv` and `-fno-strict-aliasing`. `-O1` is fast to build; the compiler builds itself with `-O3` when it is asked to:

```sh
bin/aetherc build aetherc -o bin/aetherc-new && mv bin/aetherc-new bin/aetherc
```

Nobody edits the file. After a change to the compiler or to `runtime.h`, it is written again, from the directory of the repository:

```sh
bin/aetherc build aetherc --emit-c -o bootstrap/aetherc.c
```

The compiler that this makes writes the same file again, on Linux and on Windows. [`tests/suite.ae`](../tests/suite.ae) checks that.

Use a compiler that was built from this file for that, not the one in Rust: the tables for upper and lower case come from the compiler that built this one, and Rust has other tables in each version.
