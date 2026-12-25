"""Compares the terminal in apps/terminal with others.

    python3 benchmarks/terminals.py [--runs 5] [--hyprland WORKSPACE] name=command...

for example

    python3 benchmarks/terminals.py "AETHER=aether-terminal" "kitty=kitty"

All of them get the same settings: a home directory of their own with one
kitty.conf, which both of these read. The command gets the program to run
appended. Windows open on the screen and have to stay visible, because a
terminal does less when nobody can see it. With --hyprland they open on that
workspace, which may be on an invisible output:

    hyprctl output create headless BENCH

Writes benchmarks/terminals.json."""
import json
import os
import random
import re
import shlex
import statistics
import subprocess
import sys
import tempfile
import termios
import time
import tty
from pathlib import Path

HERE = Path(__file__).resolve()
SETTINGS = """font_family monospace
font_size 11
window_padding_width 14
scrollback_lines 20000
background #0c0c0c
foreground #c1c1c1
confirm_os_window_close 0
enable_audio_bell no
update_check_interval 0
"""
MB = 1_000_000


# ---- What is sent


def loads(columns, rows):
    r = random.Random(1)
    words = "the of and compile error warning src main value region while return true list 0x3f 1024 done test".split()

    def lines(size, line):
        out, total = [], 0
        while total < size:
            out.append(line().encode() + b"\r\n")
            total += len(out[-1])
        return b"".join(out)

    def plain():
        return " ".join(r.choice(words) for _ in range(r.randint(2, 18)))

    def colors():
        return " ".join(f"\x1b[38;2;{r.randrange(256)};{r.randrange(256)};{r.randrange(256)}m{r.choice(words)}\x1b[0m" for _ in range(r.randint(2, 14)))

    other = "漢字 かな 한국어 हिन्दी العربية Ελληνικά Русский é ü ñ ß → ≠ 👍🏽 👩‍💻 🇮🇳 ─│┌┐".split()

    def scripts():
        return " ".join(r.choice(other) for _ in range(r.randint(2, 14)))

    def redraw():
        # One frame of a program such as htop: jump to places and write there
        out = ["\x1b[H"]
        for y in range(1, rows + 1):
            x = 1
            while x < columns - 12:
                out.append(f"\x1b[{y};{x}H\x1b[{r.choice([0, 1, 31, 32, 34, 7])}m{r.choice(words)}\x1b[0m")
                x += r.randint(6, 16)
        return "".join(out).encode()

    # Made once and repeated, so that making it takes no time
    return {
        "plain text": lines(2 * MB, plain) * 20,
        "colored text": lines(2 * MB, colors) * 10,
        "many scripts": lines(MB, scripts) * 10,
        "whole screens": b"\x1b[?1049h" + b"".join(redraw() for _ in range(100)) * 20 + b"\x1b[?1049l",
    }


# ---- Inside of a terminal


def answer():
    """Asks for the place of the cursor. The answer comes when all before it was read."""
    os.write(1, b"\x1b[6n")
    got = b""
    while not got.endswith(b"R"):
        got += os.read(0, 100)


def usage(process):
    fields = Path(f"/proc/{process}/stat").read_text().rsplit(")", 1)[1].split()
    memory = re.search(r"^Pss:\s+(\d+)", Path(f"/proc/{process}/smaps_rollup").read_text(), re.M)
    return (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK"), int(memory[1]) / 1024


def inside(to):
    old = termios.tcgetattr(0)
    tty.setraw(0)
    terminal = os.getppid()
    answer()
    time.sleep(1)
    # Now the window has the size that the desktop gives it.
    size = os.get_terminal_size()
    found = {"columns": size.columns, "rows": size.lines, "loads": {}}
    found["memory at the start"] = usage(terminal)[1]
    for name, data in loads(size.columns, size.lines).items():
        before, start = usage(terminal)[0], time.perf_counter()
        view = memoryview(data)
        while view:
            view = view[os.write(1, view[:65536]) :]
        answer()
        took = time.perf_counter() - start
        time.sleep(0.3)
        found["loads"][name] = {"seconds": took, "MB/s": len(data) / MB / took, "cpu": usage(terminal)[0] - before}
    found["memory at the end"] = usage(terminal)[1]
    time.sleep(1)
    before = usage(terminal)[0]
    time.sleep(10)
    found["idle"] = (usage(terminal)[0] - before) * 10  # percent of a core
    termios.tcsetattr(0, termios.TCSADRAIN, old)
    Path(to).write_text(json.dumps(found))


# ---- Outside

STARTED = r"""stty raw -echo; printf '\033[6n'; IFS= read -rsd R _; echo $EPOCHREALTIME > "$1.part"; mv "$1.part" "$1" """


def launch(command, program, home, result, workspace):
    """Runs a program in a new terminal. Returns when it started, and what the program wrote."""
    result.unlink(missing_ok=True)
    begin = result.with_name("begin")
    runner = result.with_name("run.sh")
    runner.write_text(f"#!/bin/bash\nexport HOME={shlex.quote(str(home))} KITTY_CONFIG_DIRECTORY={shlex.quote(str(home / '.config/kitty'))}\n"
                      f"echo $EPOCHREALTIME > {shlex.quote(str(begin))}\nexec {command} {shlex.join(program)}\n")
    runner.chmod(0o755)
    if workspace:
        rule = f"hl.dsp.exec_cmd('{runner}', {{ workspace = '{workspace} silent', no_initial_focus = true }})"
        subprocess.run(["hyprctl", "dispatch", rule], check=True, stdout=subprocess.DEVNULL)
    else:
        subprocess.Popen([str(runner)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    end = time.time() + 180
    while not result.exists() or not result.read_text().strip():
        if time.time() > end:
            sys.exit(f"{command} didn't finish")
        time.sleep(0.02)
    time.sleep(0.5)
    return float(begin.read_text()), result.read_text()


def main():
    args, runs, workspace = sys.argv[1:], 5, None
    while args and args[0].startswith("--"):
        if args[0] == "--runs":
            runs = int(args[1])
        elif args[0] == "--hyprland":
            workspace = args[1]
        else:
            sys.exit(__doc__)
        args = args[2:]
    if not args:
        sys.exit(__doc__)
    terminals = dict(a.split("=", 1) for a in args)
    real = Path.home()
    with tempfile.TemporaryDirectory() as folder:
        folder = Path(folder)
        home = folder / "home"
        (home / ".config/kitty").mkdir(parents=True)
        (home / ".config/kitty/kitty.conf").write_text(SETTINGS)
        # The fonts of the user, and what drivers have compiled before
        for shared in [".config/fontconfig", ".local/share/fonts", ".cache"]:
            if (real / shared).exists():
                (home / shared).parent.mkdir(parents=True, exist_ok=True)
                (home / shared).symlink_to(real / shared)
        all_found = {name: {"start": [], "runs": []} for name in terminals}
        for i in range(runs * 4 + 1):
            for name, command in terminals.items():
                begin, end = launch(command, ["bash", "-c", STARTED, "-", str(folder / "result")], home, folder / "result", workspace)
                if i > 0:  # The first one fills caches.
                    all_found[name]["start"].append((float(end) - begin) * 1000)
        for i in range(runs):
            for name, command in terminals.items():
                _, text = launch(command, [sys.executable, str(HERE), "--inside", str(folder / "result")], home, folder / "result", workspace)
                all_found[name]["runs"].append(json.loads(text))
                print(name, i + 1, flush=True)
    HERE.with_name("terminals.json").write_text(json.dumps(all_found, indent=1) + "\n")
    middle = statistics.median
    print("| |", " | ".join(all_found), "|\n|---|" + "---:|" * len(all_found))

    def row(name, value):
        print(f"| {name} |", " | ".join(value(f) for f in all_found.values()), "|")

    row("Size in cells", lambda f: "{columns} x {rows}".format(**f["runs"][0]))
    row("Start until a program can talk to it", lambda f: f"{middle(f['start']):.0f} ms")
    for name in all_found[next(iter(all_found))]["runs"][0]["loads"]:
        row(f"{name}, MB/s", lambda f: f"{middle(r['loads'][name]['MB/s'] for r in f['runs']):.0f}")
        row(f"{name}, processor time", lambda f: f"{middle(r['loads'][name]['cpu'] for r in f['runs']):.2f} s")
    for name in ["memory at the start", "memory at the end"]:
        row(name, lambda f: f"{middle(r[name] for r in f['runs']):.0f} MB")
    row("processor while idle", lambda f: f"{middle(r['idle'] for r in f['runs']):.1f} %")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--inside"]:
        try:
            inside(sys.argv[2])
        except Exception as e:
            Path(sys.argv[2]).write_text(json.dumps({"problem": repr(e)}))
    else:
        main()
