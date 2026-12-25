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


def table(name, rows):
    cells = [f"(0x{a:X}, 0x{b:X})" for a, b in rows]
    lines = [", ".join(cells[i:i + 6]) for i in range(0, len(cells), 6)]
    return f"const {name}: [(u32, u32); {len(rows)}] = [\n    " + ",\n    ".join(lines) + "\n]\n"


text = f"""// How many cells of a terminal a character takes. Written by make-widths.py
// for Unicode {u.unidata_version}.

{table("Joined", ranges(0))}
{table("Wide", ranges(2))}
inside(table: [(u32, u32)], c: u32): bool {{
    var (from, to) = (0usize, table.len)
    while from < to {{
        let middle = (from + to) / 2
        let (first, last) = table[middle]
        if c < first {{ to = middle }} else if c > last {{ from = middle + 1 }} else {{ return true }}
    }}
    false
}}

// 0 for signs that belong to the character before, and 2 for wide characters
export width_of(c: u32): usize {{
    // Lines, blocks and most letters need no search.
    if c < 0x300 or c >= 0x2500 and c < 0x25FD {{ return 1 }}
    if inside(Joined, c) {{ 0 }} else if inside(Wide, c) {{ 2 }} else {{ 1 }}
}}
"""
pathlib.Path(__file__).with_name("src").joinpath("width.ae").write_text(text)
