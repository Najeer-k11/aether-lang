"""Compiles the shaders and writes them to shaders.ae for Linux, where the
graphics card is used through Vulkan, and to shaders.windows.ae for Windows,
where that is Direct3D 12. Needs glslc, spirv-cross and dxc; SPIRV_CROSS and
DXC can say where the last two are.

    python3 shaders.py
"""
import os
import pathlib
import struct
import subprocess
import tempfile

here = pathlib.Path(__file__).parent


def words_of(name, code):
    code += b"\0" * (-len(code) % 4)
    words = struct.unpack(f"<{len(code) // 4}I", code)
    out = f"\nexport const {name}: [u32; {len(words)}] = [\n"
    for i in range(0, len(words), 12):
        out += "    " + ", ".join(map(str, words[i : i + 12])) + ("\n" if i + 12 >= len(words) else ",\n")
    return out + "]\n"


def for_windows(code, kind):
    """From SPIR-V to HLSL, and from that to DXIL"""
    with tempfile.TemporaryDirectory() as place:
        spv, hlsl, dxil = (os.path.join(place, n) for n in ("a.spv", "a.hlsl", "a.dxil"))
        pathlib.Path(spv).write_bytes(code)
        subprocess.run([os.environ.get("SPIRV_CROSS", "spirv-cross"), "--hlsl", "--shader-model", "60", spv, "--output", hlsl], check=True)
        subprocess.run([os.environ.get("DXC", "dxc"), "-nologo", "-T", kind + "_6_0", "-E", "main", "-O3", hlsl, "-Fo", dxil], check=True)
        return pathlib.Path(dxil).read_bytes()


head = """// Made by shaders.py from shape.vert and shape.frag: {0}.

// What SDL calls this kind of code, and what it has to be told to expect it
export const Format: u32 = {1}
export const Wanted: str = "SDL.gpu.device.create.shaders.{2}"
"""
linux, windows = head.format("SPIR-V, for Vulkan", 2, "spirv"), head.format("DXIL, for Direct3D 12", 8, "dxil")
for name, file, kind in (("Vertex", "shape.vert", "vs"), ("Fragment", "shape.frag", "ps")):
    code = subprocess.run(["glslc", "-O", str(here / file), "-o", "-"], check=True, capture_output=True).stdout
    linux += words_of(name, code)
    windows += words_of(name, for_windows(code, kind))
(here / "shaders.ae").write_text(linux)
(here / "shaders.windows.ae").write_text(windows)
