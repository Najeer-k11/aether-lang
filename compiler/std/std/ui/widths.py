"""Writes src/width.ae: how many cells of a terminal each character takes.

Run it with `python3 make-widths.py` when there is a new version of Unicode."""
import pathlib
import unicodedata as u


def width(c):
    ch = chr(c)
    if c == 0xAD:
        return 1
    if u.category(ch) in ("Mn", "Me", "Cf") or 0x1160 <= c <= 0x11FF:
        return 0
    return 2 if u.east_asian_width(ch) in "WF" else 1


def ranges(wanted):
    found = []
    for c in range(0x300, 0x110000):
        # Characters that don't exist yet are like their neighbours.
        if width(c) == wanted or (u.category(chr(c)) == "Cn" and found and found[-1][1] == c - 1 and wanted == 2 and u.east_asian_width(chr(c)) in "WF"):
            if found and found[-1][1] == c - 1:
                found[-1][1] = c
            else:
                found.append([c, c])
    return found


def sheets():
    kinds = bytearray(b"1" * 0x110000)
    for kind, wanted in ((b"2", 2), (b"0", 0)):
        for a, b in ranges(wanted):
            kinds[a : b + 1] = kind * (b + 1 - a)
    # Lines and blocks
    kinds[0x2500:0x25FD] = b"1" * 0xFD
    # Halves of flags have one cell and 4 more, colors of the skin two and 4 more.
    kinds[0x1F1E6:0x1F200] = b"5" * 26
    kinds[0x1F3FB:0x1F400] = b"6" * 5
    # Many sheets are the same.
    found, which = [], []
    for at in range(0, len(kinds), 256):
        sheet = kinds[at : at + 256].decode()
        if sheet not in found:
            found.append(sheet)
        which.append(found.index(sheet))
    return found, which


found, which = sheets()
rows = [", ".join(map(str, which[i : i + 32])) for i in range(0, len(which), 32)]
newline = ",\n    "
text = f"""// How many cells of a terminal a character takes. Written by make-widths.py
// for Unicode {u.unidata_version}.

// Each sheet has a digit for 256 characters, and `Which` has the sheet for each
// 256 characters.
const Sheets: [[u8]; {len(found)}] = [
    {newline.join(f'b"{f}"' for f in found)}
]
const Which: [u8; {len(which)}] = [
    {newline.join(rows)}
]

// 0 for signs that belong to the character before, 1, or 2 for wide characters.
// `Special` is added for halves of flags and colors of the skin, which may be
// one with the emoji before.
export const Special: u32 = 4
export kind_of(c: u32): u32 = if c < 0x300 {{ 1 }} else if c > 0x10FFFF {{ 1 }} else {{ u32(Sheets[usize(Which[usize(c >> 8)])][usize(c & 255)] & 7) }}

export width_of(c: u32): usize = usize(kind_of(c) & 3)
"""
pathlib.Path(__file__).with_name("src").joinpath("width.ae").write_text(text)
