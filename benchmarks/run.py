#!/usr/bin/env python3
"""Builds every benchmark in every language, checks that all print the same,
and measures time and memory of whole processes.

    python3 benchmarks/run.py [rounds] [--only name,name] [--langs C,Rust] [--compiler path] [--save file.json]

With `--save`, the results only go to that file. Otherwise they go to benchmarks/results.json and benchmarks/results.md.
"""
import json, os, random, statistics, subprocess, sys, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "build"
AETHERC = HERE.parent / "compiler/target/release/aetherc"
# Everything is built for the same processor: any with x86-64.
RUST = ["rustc", "--edition=2024", "-Copt-level=3", "-Clto=fat", "-Ccodegen-units=1", "-Ctarget-cpu=x86-64"]
WORK = ["fib", "nbody", "spectral", "matmul", "sieve", "sort", "map", "words", "trees"]
# These aren't among the nine. Each language sorts in its own way in
# `library_sort`, and the others are larger and use much of the library.
MORE = ["library_sort", "json", "text", "server"]
ALL = ["hello", *WORK, *MORE]
# How each one is built; Node compiles while it runs.
BUILD = {
    "C": ["clang", "-O3", "-march=x86-64", "-o", "{out}", "{src}.c", "-lm", "-pthread"],
    "AETHER": [str(AETHERC), "build", "{src}.ae", "-o", "{out}"],
    "Rust": [*RUST, "-o", "{out}", "{src}.rs"],
    "Rust checked": [*RUST, "-Coverflow-checks=on", "-o", "{out}", "{src}.rs"],
    "Zig safe": ["zig", "build-exe", "-OReleaseSafe", "-mcpu=x86_64", "-femit-bin={out}", "{src}.zig"],
    "Zig fast": ["zig", "build-exe", "-OReleaseFast", "-mcpu=x86_64", "-femit-bin={out}", "{src}.zig"],
    "Go": ["go", "build", "-o", "{out}", "{src}.go"],
    "Dart": ["dart", "compile", "exe", "-o", "{out}", "{src}.dart"],
    "Node": None,
}
FOLDER = {"C": "c", "AETHER": "aether", "Dart": "dart", "Node": "js"}


def folder(lang):
    return FOLDER.get(lang, lang.split()[0].lower())


def command(lang, name):
    if lang == "Node":
        return ["node", str(HERE / "js" / f"{name}.js")]
    return [str(OUT / lang.replace(" ", "_") / name)]


def exists(lang, name):
    return any((HERE / folder(lang)).glob(name + ".*"))


def build(lang, name):
    if not BUILD[lang]:
        return
    out = Path(command(lang, name)[0])
    src = HERE / folder(lang) / name
    newest = max(p.stat().st_mtime for p in [*src.parent.glob(name + ".*"), Path(__file__), *([AETHERC] if lang == "AETHER" else [])])
    if out.exists() and out.stat().st_mtime > newest:
        return
    out.parent.mkdir(parents=True, exist_ok=True)
    args = [a.format(out=out, src=src) for a in BUILD[lang]]
    r = subprocess.run(args, capture_output=True, text=True, cwd=out.parent, env={**os.environ, "GOAMD64": "v1"})
    if r.returncode:
        sys.exit(f"{lang} {name} doesn't build:\n{r.stderr or r.stdout}")


def measure(lang, name):
    """Seconds, peak memory in KB, and what it printed"""
    r = subprocess.run([str(OUT / "launch"), *command(lang, name)], capture_output=True, text=True)
    status, ns, kb = map(int, r.stderr.split()[-3:])
    if status:
        sys.exit(f"{lang} {name} failed with status {status}\n{r.stderr}")
    return ns / 1e9, kb, r.stdout


def size(lang, name):
    if lang == "Node":
        return None
    program = command(lang, name)[0]
    if lang != "Dart":  # its program is attached to the end of the file
        subprocess.run(["strip", "-o", program + ".stripped", program], check=True)
        program += ".stripped"
    return Path(program).stat().st_size


def interval(xs, rng):
    """95% bootstrap confidence interval of the median"""
    m = sorted(statistics.median(rng.choices(xs, k=len(xs))) for _ in range(2000))
    return m[50], m[1949]


def main():
    args = sys.argv[1:]
    option = lambda name: args[args.index(name) + 1] if name in args else None
    names = option("--only").split(",") if option("--only") else ALL
    langs = option("--langs").split(",") if option("--langs") else list(BUILD)
    rounds = int(args[0]) if args and args[0].isdigit() else 10
    if option("--compiler"):
        BUILD["AETHER"][0] = str(Path(option("--compiler")).resolve())
    OUT.mkdir(exist_ok=True)
    subprocess.run(["clang", "-O2", "-o", str(OUT / "launch"), str(HERE / "launch.c")], check=True)
    pairs = [(l, n) for n in names for l in langs if exists(l, n)]
    with ThreadPoolExecutor(4) as pool:
        list(pool.map(lambda x: build(*x), pairs))
    # The fast cores only, so that a run doesn't land on a slow one
    if len(os.sched_getaffinity(0)) == 16:
        os.sched_setaffinity(0, range(12))
    print(f"load before: {os.getloadavg()[0]:.2f}", file=sys.stderr)
    wanted = {}
    runs = {x: [] for x in pairs}
    memory = {}
    for r in range(rounds):
        order = list(runs)
        random.Random(r).shuffle(order)
        for l, n in order:
            seconds, kb, text = measure(l, n)
            if text != wanted.setdefault(n, text):
                sys.exit(f"{l} {n} prints\n{text}instead of\n{wanted[n]}")
            runs[l, n].append(seconds)
            memory[l, n] = max(kb, memory.get((l, n), 0))
        print(f"round {r + 1} of {rounds}", file=sys.stderr, flush=True)
    rng = random.Random(1)
    data = {n: {l: {"median": statistics.median(runs[l, n]), "ci": interval(runs[l, n], rng), "memory_kb": memory[l, n],
                    "size": size(l, n), "runs": runs[l, n]} for l in langs if (l, n) in runs} for n in names}
    file = Path(option("--save") or HERE / "results.json")
    file.write_text(json.dumps(data, indent=1))
    lines = table(data, langs)
    if not option("--save"):
        (HERE / "results.md").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))


def table(data, langs):
    work = [n for n in data if n in WORK]
    row = lambda cells: "| " + " | ".join(cells) + " |"
    cell = lambda n, show: [show(data[n][l]) if l in data[n] else "-" for l in langs]
    head = [row(["", *langs]), "|---|" + "---:|" * len(langs)]

    def time(d):
        # Half of the runs are inside of the quartiles.
        low, _, high = statistics.quantiles(d["runs"], n=4) if len(d["runs"]) > 1 else (d["median"],) * 3
        return f"{d['median'] * 1000:.1f} ({low * 1000:.1f}-{high * 1000:.1f})"
    lines = ["Time in milliseconds, median (and quartiles):", "", *head]
    lines += [row([n, *cell(n, time)]) for n in data]
    full = [l for l in langs if all(l in data[n] for n in work)]
    if work and "C" in full:
        mean = lambda l: statistics.geometric_mean(data[n][l]["median"] / data[n]["C"]["median"] for n in work)
        lines += [row(["**compared to C**", *(f"**{mean(l):.2f}x**" if l in full else "-" for l in langs)])]
    lines += ["", "Peak memory in MB:", "", *head]
    lines += [row([n, *cell(n, lambda d: f"{d['memory_kb'] / 1024:.0f}")]) for n in data]
    wide = max((d["ci"][1] - d["ci"][0]) / d["median"] for n in work for d in data[n].values()) if work else 0
    if "hello" in data:
        lines += ["", "Size of the hello program in KB, without symbols:", "", *head]
        lines += [row(["hello", *cell("hello", lambda d: "-" if d["size"] is None else f"{d['size'] / 1024:.0f}")])]
    lines += ["", f"Widest 95% confidence interval: {wide:.1%} of the median."]
    return lines


if __name__ == "__main__":
    main()
