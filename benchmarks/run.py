#!/usr/bin/env python3
"""Builds every benchmark in every language, checks that all print the same,
and measures time and memory of whole processes.

    python3 benchmarks/run.py [rounds] [--only name,name]

Results go to benchmarks/results.json and benchmarks/results.md.
"""
import json, os, random, statistics, subprocess, sys, time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE / "build"
AETHERC = HERE.parent / "compiler/target/release/aetherc"
WORK = ["fib", "nbody", "spectral", "matmul", "sieve", "sort", "map", "words", "trees"]
ALL = ["hello", *WORK]
# How each one is built; Node compiles while it runs.
BUILD = {
    "C": ["clang", "-O3", "-o", "{out}", "{src}.c", "-lm"],
    "AETHER": [str(AETHERC), "build", "{src}.ae", "-o", "{out}"],
    "AETHER O3": [str(AETHERC), "build", "{src}.ae", "--emit-c", "-o", "{out}.c"],
    "Rust": ["rustc", "--edition=2024", "-Copt-level=3", "-Ccodegen-units=1", "-o", "{out}", "{src}.rs"],
    "Rust checked": ["rustc", "--edition=2024", "-Copt-level=3", "-Ccodegen-units=1", "-Coverflow-checks=on", "-o", "{out}", "{src}.rs"],
    "Zig safe": ["zig", "build-exe", "-OReleaseSafe", "-mcpu=x86_64", "-femit-bin={out}", "{src}.zig"],
    "Zig fast": ["zig", "build-exe", "-OReleaseFast", "-mcpu=x86_64", "-femit-bin={out}", "{src}.zig"],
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


def build(lang, name):
    if not BUILD[lang]:
        return
    out = Path(command(lang, name)[0])
    src = HERE / folder(lang) / name
    newest = max(p.stat().st_mtime for p in [*src.parent.glob(name + ".*"), Path(__file__), *([AETHERC] if lang.startswith("AETHER") else [])])
    if out.exists() and out.stat().st_mtime > newest:
        return
    out.parent.mkdir(parents=True, exist_ok=True)
    args = [a.format(out=out, src=src) for a in BUILD[lang]]
    steps = [args]
    if lang == "AETHER O3":
        # What `aetherc build` does, but with the level that C and Rust get
        steps.append(["clang", "-std=gnu2x", "-O3", "-fwrapv", "-fno-strict-aliasing", "-w", "-o", str(out), f"{out}.c", "-lm"])
    for args in steps:
        r = subprocess.run(args, capture_output=True, text=True, cwd=out.parent)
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
    names = args[args.index("--only") + 1].split(",") if "--only" in args else ALL
    rounds = next((int(a) for a in args if a.isdigit()), 10)
    langs = list(BUILD)
    OUT.mkdir(exist_ok=True)
    subprocess.run(["clang", "-O2", "-o", str(OUT / "launch"), str(HERE / "launch.c")], check=True)
    with ThreadPoolExecutor(4) as pool:
        list(pool.map(lambda x: build(*x), [(l, n) for n in names for l in langs]))
    # The fast cores only, so that a run doesn't land on a slow one
    if len(os.sched_getaffinity(0)) == 16:
        os.sched_setaffinity(0, range(12))
    wanted = {n: measure("C", n)[2] for n in names}
    runs = {(l, n): [] for l in langs for n in names}
    memory = {}
    for r in range(rounds):
        order = list(runs)
        random.Random(r).shuffle(order)
        for l, n in order:
            seconds, kb, text = measure(l, n)
            if text != wanted[n]:
                sys.exit(f"{l} {n} prints\n{text}instead of\n{wanted[n]}")
            runs[l, n].append(seconds)
            memory[l, n] = max(kb, memory.get((l, n), 0))
        print(f"round {r + 1} of {rounds}", file=sys.stderr, flush=True)
    rng = random.Random(1)
    data = {n: {l: {"median": statistics.median(runs[l, n]), "ci": interval(runs[l, n], rng), "memory_kb": memory[l, n],
                    "size": size(l, n), "runs": runs[l, n]} for l in langs} for n in names}
    (HERE / "results.json").write_text(json.dumps(data, indent=1))
    table(data, langs)


def table(data, langs):
    work = [n for n in data if n != "hello"]
    row = lambda cells: "| " + " | ".join(cells) + " |"
    head = [row(["", *langs]), "|---|" + "---:|" * len(langs)]
    lines = ["Time in milliseconds, median:", "", *head]
    lines += [row([n, *(f"{data[n][l]['median'] * 1000:.{1 if n == 'hello' else 0}f}" for l in langs)]) for n in data]
    if work:
        mean = lambda l: statistics.geometric_mean(data[n][l]["median"] / data[n]["C"]["median"] for n in work)
        lines += [row(["**compared to C**", *(f"**{mean(l):.2f}x**" for l in langs)])]
    lines += ["", "Peak memory in MB:", "", *head]
    lines += [row([n, *(f"{data[n][l]['memory_kb'] / 1024:.0f}" for l in langs)]) for n in data]
    wide = max((d["ci"][1] - d["ci"][0]) / d["median"] for n in work for d in data[n].values()) if work else 0
    if "hello" in data:
        size = lambda l: data["hello"][l]["size"]
        lines += ["", "Size of the hello program in KB, without symbols:", "", *head]
        lines += [row(["hello", *("-" if size(l) is None else f"{size(l) / 1024:.0f}" for l in langs)])]
    lines += ["", f"Widest 95% confidence interval: {wide:.1%} of the median."]
    (HERE / "results.md").write_text("\n".join(lines) + "\n")
    print("\n".join(lines))


if __name__ == "__main__":
    main()
