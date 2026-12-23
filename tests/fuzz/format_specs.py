"""Compare the format specs of f-strings with Python's.

Writes one program that prints numbers and texts with random specs, such as
`{x:>+12,.2f}`, runs it on the four hosted engines and compares each line with
what Python's `format` gives. The specs are ones that mean the same in both.

    python tests/fuzz/format_specs.py                     # 1000 specs
    python tests/fuzz/format_specs.py --seed 7 --count 5000
"""
import argparse
import os
import random
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
SHOWN = 5
PER_FUNCTION = 100

FLOATS = [0.0, -0.0, 0.5, 1.5, 2.5, 0.125, 1e10, 1e-5, 9.995, 99999.5, 999999.5, 1e100, -1e-7]
INTEGERS = [0, 1, -1, 7, 255, 1000, -1000, 999999, 1234567, 2**63 - 1]
TEXTS = ["", "a", "héllo", "日本語", "a b", "é" * 40]


def compiler():
    name = "lumen.exe" if os.name == "nt" else "lumen"
    return os.environ.get("LUMEN_BIN") or os.path.join(ROOT, "compiler", "target", "debug", name)


def pick_spec(rng, kinds, number):
    kind = rng.choice(kinds)
    base = kind in ("x", "X", "o", "b")
    spec = ""
    if rng.random() < 0.5:
        spec += rng.choice(["", "*", "é", "0", "x"]) + rng.choice("<>^=" if number else "<>^")
    if number:
        spec += rng.choice(["", "", "+", "-"])
        spec += "#" if base and rng.random() < 0.5 else ""
        spec += rng.choice(["", "", "0"])
    if rng.random() < 0.7:
        spec += str(rng.randint(1, 30))
    if number and rng.random() < 0.4:
        spec += "_" if base else rng.choice(",_")
    if kind not in ("d", "x", "X", "o", "b") and (kind or not number) and rng.random() < 0.7:
        spec += f".{rng.randint(0, 40)}"
    return spec + kind


def pick_row(rng):
    """A spec, a value and the value as Lumen source."""
    pick = rng.random()
    if pick < 0.35:
        value = rng.choice(INTEGERS + [rng.randint(-(10**12), 10**12)])
        spec = pick_spec(rng, ["", "d", "x", "X", "o", "b", "f", "e", "E", "g", "G", "%"], True)
        # Lumen shows the 64 bits of a negative number, as C does.
        value = abs(value) if spec[-1:] in ("x", "X", "o", "b") else value
        return spec, value, str(value)
    if pick < 0.75:
        value = rng.choice(FLOATS + [round(rng.uniform(-1e6, 1e6), rng.randint(0, 6))] * 5)
        if rng.random() < 0.5:
            value = rng.uniform(-1, 1) * 10.0 ** rng.randint(-20, 20)
        return pick_spec(rng, ["f", "F", "e", "E", "g", "G", "%"], True), value, f"float('{value!r}')"
    value = rng.choice(TEXTS)
    return pick_spec(rng, ["", "s"], False), value, f"'{value}'"


def write_program(rows):
    source = []
    for i, (spec, _, literal) in enumerate(rows):
        if i % PER_FUNCTION == 0:
            source.append(f"fn part{i // PER_FUNCTION}():")
        source.append(f'    print(f"[{{{literal}:{spec}}}]")')
    source += [f"part{i}()" for i in range((len(rows) + PER_FUNCTION - 1) // PER_FUNCTION)]
    return "\n".join(source) + "\n"


def main():
    options = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    options.add_argument("--seed", type=int, default=1)
    options.add_argument("--count", type=int, default=1000)
    options.add_argument("--timeout", type=int, default=600, help="seconds for one engine")
    args = options.parse_args()
    rng = random.Random(args.seed)
    rows = [pick_row(rng) for _ in range(args.count)]
    wanted = [f"[{format(value, spec)}]" for spec, value, _ in rows]
    lumen = compiler()
    env = {**os.environ, "LUMEN_RUN_NATIVE": "0"}
    failed = 0
    with tempfile.TemporaryDirectory(prefix="lumen-format-") as folder:
        source = os.path.join(folder, "specs.lm")
        with open(source, "w", encoding="utf-8", newline="\n") as out:
            out.write(write_program(rows))
        for engine in ("interpreter", "vm", "llvm", *(["asm"] if os.name == "nt" else [])):
            program = os.path.join(folder, f"{engine}.exe")
            command = [lumen, "run", "--interp" if engine == "interpreter" else "--vm", source]
            if engine in ("llvm", "asm"):
                build = [lumen, "build", "--backend", engine, source, "-o", program]
                built = subprocess.run(build, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
                if built.returncode != 0:
                    print(f"FAIL {engine}: {built.stdout.decode('utf-8', 'replace')}")
                    failed += 1
                    continue
                command = [program]
            done = subprocess.run(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=args.timeout)
            lines = done.stdout.decode("utf-8", "backslashreplace").replace("\r\n", "\n").split("\n")[:-1]
            other = [(row, a, b) for row, a, b in zip(rows, wanted, lines) if a != b]
            if done.returncode == 0 and not other and len(lines) == len(wanted):
                print(f"ok   {engine}: {len(lines)} specs as in Python")
                continue
            failed += 1
            print(f"FAIL {engine}: exit code {done.returncode}, {len(lines)} lines for {len(wanted)}, {len(other)} differ")
            for (spec, value, _), a, b in other[:SHOWN]:
                print(f"  {value!r} with '{spec}'\n    Python: {a}\n    Lumen:  {b}")
    if failed:
        print(f"Replay: python tests/fuzz/format_specs.py --seed {args.seed} --count {args.count}")
    print(f"RESULT: {4 - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
