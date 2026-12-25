"""Writes src/letters.ae: how much of its cell each ASCII character covers, in
3 columns and 6 rows. Pictures made of letters use it.

Needs Pillow. Run it with `python3 make-letters.py [font file]`."""
import pathlib
import subprocess
import sys

from PIL import Image, ImageDraw, ImageFont

file = sys.argv[1] if len(sys.argv) > 1 else subprocess.run(
    ["fc-match", "-f", "%{file}", "monospace"], capture_output=True, text=True, check=True).stdout
font = ImageFont.truetype(file, 200)
wide = round(font.getlength("M"))
ascent, descent = font.getmetrics()
rows = []
for c in range(32, 127):
    cell = Image.new("L", (wide, ascent + descent), 0)
    ImageDraw.Draw(cell).text((0, 0), chr(c), font=font, fill=255)
    rows.append(list(cell.resize((3, 6), Image.BOX).getdata()))
out = "// Made by make-letters.py: how much of its cell each character from space to ~\n"
out += "// covers, from 0 to 255, in 6 rows of 3 parts.\n"
out += f"export const Letters: [[u8; 18]; {len(rows)}] = [\n"
out += "".join(f"    [{', '.join(map(str, r))}],\n" for r in rows).rstrip(",\n") + "\n]\n"
(pathlib.Path(__file__).parent / "src" / "letters.ae").write_text(out)
