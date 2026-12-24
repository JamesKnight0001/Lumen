"""Every documented form inside every other one, on every engine (TEST-25).

    python tests/fuzz/run_forms.py                    # each pair, and 2,000 random programs
    python tests/fuzz/run_forms.py --random 100000    # a bug hunt
    python tests/fuzz/run_forms.py --pairs 0 --random 40 --seed 77000

`forms.py` writes the programs. They are valid, so a compiler that refuses one
is wrong. A file holds --bundle programs, each a function whose error the file
catches. The interpreter and the VM run every file with the optimizer on and
off, every --native-every-th file also runs as LLVM and ASM builds, and the VM
runs every file in another layout, which must not change the output. When a file
fails, its programs run one by one, and each failing one is saved in --out with
the same text for the same cause once.

The last line prints `RESULT: <passed> passed, <failed> failed`, in programs.
"""
import argparse
import concurrent.futures
import os
import random
import re
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE.parent / "journeys"))
import forms  # noqa: E402
from processes import run_limited  # noqa: E402
from service import lumen_bin  # noqa: E402

EXE = ".exe" if os.name == "nt" else ""
NATIVE = ("llvm", "asm") if os.name == "nt" else ("llvm",)


def environment(optimizer):
    drop = ("LUMEN_VM", "LUMEN_NO_OPT", "LUMEN_GC_STRESS", "LUMEN_CYCLE_STRESS")
    env = {k: v for k, v in os.environ.items() if k not in drop}
    env.update(LUMEN_RUN_NATIVE="0", LUMEN_VM_STRICT="1")
    if not optimizer:
        env["LUMEN_NO_OPT"] = "1"
    return env


def run(command, optimizer, folder, timeout):
    """What the program printed, and in what way it ended badly if it did."""
    code, out, err = run_limited(command, timeout=timeout, env=environment(optimizer), cwd=folder)
    out = out.replace("\r\n", "\n")
    if code is None:
        return out, f"timeout after {timeout} s"
    if code != 0:
        return out, f"exit code {code}: " + (err.replace("\r\n", "\n").strip() or "no message")
    return out, None


def outputs(text, options, native, variant, only=None):
    """{engine: (output, fault)} of one file. `only` names the runs to do."""
    results = {}
    with tempfile.TemporaryDirectory(prefix="lumen_forms_", ignore_cleanup_errors=True) as folder:
        Path(folder, "p.lm").write_bytes(text.encode("utf-8"))
        for optimizer in (True, False):
            tag = "" if optimizer else ", no optimizer"
            for engine in ("interp", "vm"):
                if engine in options.engines and (only is None or engine + tag in only):
                    results[engine + tag] = run([options.lumen, "run", f"--{engine}", "p.lm"], optimizer, folder, options.timeout)
            for engine in NATIVE:
                if native and engine in options.engines and (only is None or engine + tag in only):
                    exe = str(Path(folder, f"{engine}{int(optimizer)}{EXE}"))
                    built = run([options.lumen, "build", "--backend", engine, "p.lm", "-o", exe], optimizer, folder,
                                options.timeout * 4)
                    results[engine + tag] = ("", "build: " + built[1]) if built[1] else run([exe], optimizer, folder, options.timeout)
        if variant is not None:
            Path(folder, "q.lm").write_bytes(forms.layout(text, variant))
            results[f"layout {variant}"] = run([options.lumen, "run", "--vm", "q.lm"], True, folder, options.timeout)
    return results


def problem(results):
    """Why the engines disagree or fail, or None."""
    for engine, (_, fault) in results.items():
        if fault:
            return f"{engine}: {fault}"
    first, (want, _) = next(iter(results.items()))
    for engine, (got, _) in results.items():
        if got != want:
            for a, b in zip((want + "\n<end>").split("\n"), (got + "\n<end>").split("\n")):
                if a != b:
                    return f"{engine} differs from {first}: {b[:200]!r} instead of {a[:200]!r}"
    return None


def cause(text):
    """The same words for the same fault in another program."""
    text = re.sub(r"\n\s+-->.*", "", text, flags=re.S)
    text = re.sub(r"instead of .*|: '.*", "", text, flags=re.S) if "differs from" in text else text
    return re.sub(r"\bv\d+\b|\bcase_\d+\b|\d+", "#", text)[:160]


def make(job, options):
    """The programs of one file: [(definition, call)]."""
    what, start, count = job
    made = []
    for at in range(start, start + count):
        generator = forms.Forms(options.seed + at)
        generator.names = at * 100   # variables have names of their own in a file
        if what == "random":
            made.append(generator.case(at - start))
            continue
        needs, body = ALL_PAIRS[at]
        kinds = [kind for kind, (may, *_) in forms.KINDS.items() if needs <= set(may.split())]
        # Alone, or in each kind of function in turn.
        made.append(generator.case(at - start, lambda may, body=body, g=generator: body(g, may), kinds[at % len(kinds)]))
    return made


def check(at, job, options):
    """[(cause, reason, source)] of the programs in a file that fail."""
    cases = make(job, options)
    native = options.native_every > 0 and at % options.native_every == 0
    variant = None if options.no_layout else options.seed + at
    results = outputs(forms.program(cases), options, native, variant)
    if options.plant:   # the self-test: the runner has to see this
        results["planted"] = ("planted", None)
    if problem(results) is None:
        return []
    # One program at a time, on the runs that are needed to see it.
    order = list(results)
    refused = results[order[0]][1]
    only = {order[0]} | {engine for engine in order if engine.startswith("vm") and not refused}
    if not refused:
        only |= {engine for engine, result in results.items() if result != results[order[0]]}
    failing = []
    for case in cases:
        text = forms.program([case])
        for v in (variant,) if variant is None else (variant, variant + 1, variant + 2):
            why = problem(outputs(text, options, native, None if refused else v, only))
            if why:
                failing.append((cause(why), why, text if not why.startswith("layout") else forms.layout(text, v).decode("utf-8")))
                break
            if refused:
                break
    if not failing:   # only together, or only in that layout of the whole file
        why = problem(results)
        whole = forms.program(cases)
        failing.append((cause(why), "whole file: " + why, whole))
    return failing


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--lumen", default=None)
    parser.add_argument("--pairs", type=int, default=None, help="how many pairs, spread over all (default: each)")
    parser.add_argument("--random", type=int, default=2000, help="how many random programs")
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--bundle", type=int, default=40)
    parser.add_argument("--native-every", type=int, default=4)
    parser.add_argument("--engines", default="interp,vm," + ",".join(NATIVE))
    parser.add_argument("--no-layout", action="store_true")
    parser.add_argument("--jobs", type=int, default=max(1, (os.cpu_count() or 2) - 2))
    parser.add_argument("--timeout", type=int, default=60)
    parser.add_argument("--out", default=str(HERE / "forms-failures"))
    parser.add_argument("--plant", action="store_true", help=argparse.SUPPRESS)
    options = parser.parse_args(argv)
    options.lumen = str(Path(options.lumen or lumen_bin()).resolve())
    options.engines = options.engines.split(",")

    global ALL_PAIRS
    ALL_PAIRS = list(forms.pairs())
    random.Random(1).shuffle(ALL_PAIRS)   # each file has all sorts
    pairs = len(ALL_PAIRS) if options.pairs is None else min(options.pairs, len(ALL_PAIRS))
    jobs = [("pairs", at, min(options.bundle, pairs - at)) for at in range(0, pairs, options.bundle)]
    jobs += [("random", at, min(options.bundle, options.random - at)) for at in range(0, options.random, options.bundle)]
    causes = {}
    with concurrent.futures.ThreadPoolExecutor(options.jobs) as pool:
        for at, failing in enumerate(pool.map(lambda job: check(*job, options), enumerate(jobs)), 1):
            if at % 50 == 0:
                print(f"{at} of {len(jobs)} files, {len(causes)} causes", file=sys.stderr, flush=True)
            for key, why, source in failing:
                if key not in causes:   # a run that is stopped has shown what it found
                    print(f"new cause: {why[:300]}", file=sys.stderr, flush=True)
                known = causes.setdefault(key, [0, why, source])
                known[0] += 1
                if len(source) < len(known[2]):
                    known[1:] = [why, source]
    out = Path(options.out)
    for number, (key, (count, why, source)) in enumerate(sorted(causes.items(), key=lambda c: -c[1][0]), 1):
        out.mkdir(parents=True, exist_ok=True)
        path = out / f"{number:03}.lm"
        path.write_bytes(source.encode("utf-8"))
        print(f"FAIL {count} programs, {path}\n  {why[:700]}")
    failed = sum(count for count, _, _ in causes.values())
    print(f"RESULT: {pairs + options.random - failed} passed, {failed} failed")
    return 1 if failed else 0


ALL_PAIRS = []

if __name__ == "__main__":
    sys.exit(main())
