"""Compiles the shaders and writes them to shaders.ae. Needs glslc.

    python3 shaders.py
"""
import pathlib
import struct
import subprocess

here = pathlib.Path(__file__).parent
out = "// Made by shaders.py from shape.vert and shape.frag.\n"
for name, file in (("Vertex", "shape.vert"), ("Fragment", "shape.frag")):
    code = subprocess.run(["glslc", "-O", str(here / file), "-o", "-"], check=True, capture_output=True).stdout
    words = struct.unpack(f"<{len(code) // 4}I", code)
    out += f"\nexport const {name}: [u32; {len(words)}] = [\n"
    for i in range(0, len(words), 12):
        out += "    " + ", ".join(map(str, words[i : i + 12])) + ("\n" if i + 12 >= len(words) else ",\n")
    out += "]\n"
(here / "shaders.ae").write_text(out)
