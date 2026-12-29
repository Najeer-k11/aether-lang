#!/bin/sh
# Prepares this computer for making programs with a window for Windows. It
# downloads SDL3, FreeType, HarfBuzz and FriBidi, builds them with zig, and
# writes a C compiler that puts them into each program, so that one .exe is all
# that somebody needs:
#
#     cc=$(tools/windows.sh)
#     CC=$cc aetherc build apps/hello --target windows -o hello.exe
#
# Needs zig, cmake, ninja and curl. All of it stays in one directory, which is
# $AETHER_WINDOWS or ~/.cache/aether/windows; the second time takes no time.
# With `icon.res` or another file in $AETHER_LINK, that is put in as well.
set -e
place="${AETHER_WINDOWS:-${XDG_CACHE_HOME:-$HOME/.cache}/aether/windows}"
mkdir -p "$place" && cd "$place" && place="$(pwd)"
say() { echo "$@" >&2; }
# Only the path of the compiler may be in the output, whatever the tools say.
exec 3>&1 >&2

# File, checksum, address
sources="
sdl.tar.gz 60311d7eb782ba4db8dcf29c01c25e04071973a464a31dd96016dcdbe3ec9427 https://github.com/libsdl-org/SDL/releases/download/release-3.4.22/SDL3-3.4.22.tar.gz
freetype.tar.xz 93cd47eb719c325107f2d3cf087d06299e944c3b48a40b55537302304dea1dd5 https://download.savannah.gnu.org/releases/freetype/freetype-2.15.0.tar.xz
harfbuzz.tar.xz e2ec49090744383cdbe7df808c1cedaafba06a97be8dc4211fe546ba585f12cb https://github.com/harfbuzz/harfbuzz/releases/download/15.2.0/harfbuzz-15.2.0.tar.xz
fribidi.tar.xz 1de5e8073d035388b71d0b2d452b1da1f8caeea8a7702997b401fe1b6250727f https://github.com/fribidi/fribidi/releases/download/v1.0.18/fribidi-1.0.18.tar.xz
"

# Something has changed if the script has.
version="$(sha256sum "$OLDPWD/$0" 2>/dev/null || sha256sum "$0")"
version="${version%% *}"
if [ "$(cat done 2>/dev/null)" = "$version" ]; then echo "$place/bin/cc" >&3; exit; fi

for program in zig cmake ninja curl; do
    command -v $program >/dev/null || { say "$program is needed, but isn't there"; exit 1; }
done

rm -rf bin src build out done
mkdir -p bin src build out/lib downloads
echo "$sources" | while read -r file sum address; do
    [ -n "$file" ] || continue
    if ! echo "$sum  downloads/$file" | sha256sum -c --status 2>/dev/null; then
        say "Getting $file"
        curl -fsSL --retry 3 -o "downloads/$file" "$address"
        echo "$sum  downloads/$file" | sha256sum -c --status || { say "$file isn't what it should be"; exit 1; }
    fi
    mkdir "src/${file%%.*}"
    tar xf "downloads/$file" -C "src/${file%%.*}" --strip-components=1
done

write() { cat > "bin/$1"; chmod +x "bin/$1"; }
write plain-cc <<X
#!/bin/sh
exec zig cc -target x86_64-windows-gnu "\$@"
X
write plain-c++ <<X
#!/bin/sh
exec zig c++ -target x86_64-windows-gnu "\$@"
X
for tool in ar ranlib rc; do printf '#!/bin/sh\nexec zig %s "$@"\n' $tool | write $tool; done
cat > zig.cmake <<X
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_SYSTEM_PROCESSOR AMD64)
set(CMAKE_C_COMPILER $place/bin/plain-cc)
set(CMAKE_CXX_COMPILER $place/bin/plain-c++)
set(CMAKE_AR $place/bin/ar)
set(CMAKE_RANLIB $place/bin/ranlib)
set(CMAKE_RC_COMPILER $place/bin/rc)
set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)
set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)
set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)
X

# What a program says about itself goes into a file; it is only shown if
# something fails.
quietly() { "$@" > log 2>&1 || { tail -40 log >&2; say "This failed: $*"; exit 1; }; }
with_cmake() {
    name=$1; shift
    quietly cmake -S "src/$name" -B "build/$name" -G Ninja -DCMAKE_TOOLCHAIN_FILE="$place/zig.cmake" -DCMAKE_BUILD_TYPE=MinSizeRel \
        -DCMAKE_C_FLAGS="$small" -DCMAKE_INSTALL_PREFIX="$place/out" -DBUILD_SHARED_LIBS=OFF "$@"
    quietly ninja -C "build/$name" install
}

# Each function is a part of its own, so a program only gets those it uses.
small="-Os -ffunction-sections -fdata-sections"

# SDL has a table of all its functions, with which another version of it could
# be put in later. It would keep all of them in the program.
sed -i 's/^#define SDL_DYNAMIC_API 1/#define SDL_DYNAMIC_API 0/' src/sdl/src/dynapi/SDL_dynapi.h
# The kinds of fonts that Windows has: TrueType and OpenType
modules=src/freetype/include/freetype/config/ftmodule.h
grep -E 'autofit|tt_driver|cff_driver|psaux|psnames|pshinter|sfnt|ft_smooth' $modules > ftmodule.h && mv ftmodule.h $modules

say "Building SDL3, which takes some minutes"
with_cmake sdl -DSDL_SHARED=OFF -DSDL_STATIC=ON -DSDL_TEST_LIBRARY=OFF -DSDL_TESTS=OFF -DSDL_EXAMPLES=OFF -DSDL_AUDIO=OFF -DSDL_CAMERA=OFF \
    -DSDL_JOYSTICK=OFF -DSDL_HAPTIC=OFF -DSDL_SENSOR=OFF -DSDL_RENDER=OFF -DSDL_OPENGL=OFF -DSDL_OPENGLES=OFF \
    -DSDL_VULKAN=OFF -DSDL_HIDAPI=OFF -DSDL_DIALOG=OFF -DSDL_TRAY=OFF
say "Building FreeType, HarfBuzz and FriBidi"
with_cmake freetype -DFT_DISABLE_ZLIB=ON -DFT_DISABLE_BZIP2=ON -DFT_DISABLE_PNG=ON -DFT_DISABLE_HARFBUZZ=ON -DFT_DISABLE_BROTLI=ON
quietly bin/plain-c++ -std=c++17 $small -DNDEBUG -DHAVE_FREETYPE=1 -DHB_LEAN -DHB_NO_AAT -fno-exceptions -fno-rtti -fno-threadsafe-statics -Iout/include/freetype2 \
    -c src/harfbuzz/src/harfbuzz.cc -o build/harfbuzz.o
quietly bin/ar rcs out/lib/libharfbuzz.a build/harfbuzz.o
cat > src/fribidi/config.h <<X
#define HAVE_STDLIB_H 1
#define HAVE_STRING_H 1
#define HAVE_MEMORY_H 1
#define HAVE_STRINGS_H 1
#define STDC_HEADERS 1
#define HAVE_STRINGIZE 1
#define HAVE_MEMSET 1
#define HAVE_MEMMOVE 1
#define HAVE_STRDUP 1
X
cat > src/fribidi/lib/fribidi-config.h <<X
#ifndef FRIBIDI_CONFIG_H
#define FRIBIDI_CONFIG_H
#define FRIBIDI "fribidi"
#define FRIBIDI_NAME "GNU FriBidi"
#define FRIBIDI_BUGREPORT "https://github.com/fribidi/fribidi/issues/new"
#define FRIBIDI_VERSION "1.0.18"
#define FRIBIDI_MAJOR_VERSION 1
#define FRIBIDI_MINOR_VERSION 0
#define FRIBIDI_MICRO_VERSION 18
#define FRIBIDI_INTERFACE_VERSION 4
#define FRIBIDI_INTERFACE_VERSION_STRING "4"
#define FRIBIDI_SIZEOF_INT 4
#endif
X
mkdir build/fribidi
for file in src/fribidi/lib/*.c; do
    quietly bin/plain-cc $small -DHAVE_CONFIG_H -DFRIBIDI_LIB_STATIC -Isrc/fribidi -Isrc/fribidi/lib -c "$file" -o "build/fribidi/$(basename "$file" .c).o"
done
quietly bin/ar rcs out/lib/libfribidi.a build/fribidi/*.o

# HarfBuzz is written in C++, and SDL needs these parts of Windows.
write cc <<X
#!/bin/sh
exec zig c++ -target x86_64-windows-gnu -s -Wl,--gc-sections -L$place/out/lib \$AETHER_LINK "\$@" \\
    -lole32 -loleaut32 -limm32 -lsetupapi -lcfgmgr32 -lversion -lwinmm -lgdi32 -luuid -luser32 -lshell32 -ladvapi32 -ldxguid
X
rm -rf build log
echo "$version" > done
echo "$place/bin/cc" >&3
