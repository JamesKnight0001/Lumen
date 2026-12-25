"""Compare what the four hosted engines make of broken input.

`parsers.lm` cuts, doubles, swaps and replaces parts of valid texts and gives
them to every standard library function that reads a format. The interpreter
and the VM answer in Rust, the native engines in C, so one line of output that
differs is a fault in one of the two. A crash or a hang shows as a wrong exit
code or a timeout.

    python tests/fuzz/parsers.py                     # 400 texts per reader
    python tests/fuzz/parsers.py --seed 7 --count 5000
"""
import argparse
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
SOURCE = os.path.join(HERE, "parsers.lm")
SHOWN = 5


def compiler():
    name = "lumen.exe" if os.name == "nt" else "lumen"
    return os.environ.get("LUMEN_BIN") or os.path.join(ROOT, "compiler", "target", "debug", name)


def run(command, env, timeout):
    """The output lines of a program, or what went wrong with it."""
    try:
        done = subprocess.run(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=timeout)
    except subprocess.TimeoutExpired:
        return None, f"no end after {timeout} s"
    lines = done.stdout.replace(b"\r\n", b"\n").split(b"\n")
    if done.returncode != 0:
        tail = b" / ".join(line for line in lines[-6:] if line)
        return None, f"exit code {done.returncode}: {shown(tail)}"
    return lines, None


def shown(line):
    text = line.decode("utf-8", "backslashreplace").encode("ascii", "backslashreplace").decode()
    return text if len(text) <= 400 else f"{text[:200]} ... {text[-200:]}"


def main():
    options = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    options.add_argument("--seed", type=int, default=1)
    options.add_argument("--count", type=int, default=400, help="texts per reader")
    options.add_argument("--timeout", type=int, default=600, help="seconds for one engine")
    args = options.parse_args()
    lumen = compiler()
    numbers = [str(args.seed), str(args.count)]
    env = {**os.environ, "LUMEN_RUN_NATIVE": "0"}
    failed = 0
    with tempfile.TemporaryDirectory(prefix="lumen-parsers-") as folder:
        commands = {
            "interpreter": [lumen, "run", "--interp", SOURCE],
            "vm": [lumen, "run", "--vm", SOURCE],
        }
        for backend in ("llvm", "asm") if os.name == "nt" else ("llvm",):
            program = os.path.join(folder, f"{backend}.exe")
            built = subprocess.run([lumen, "build", "--backend", backend, SOURCE, "-o", program],
                                   stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            if built.returncode != 0:
                print(f"FAIL {backend}: the program does not build\n{built.stdout.decode('utf-8', 'replace')}")
                failed += 1
                continue
            commands[backend] = [program]
        wanted = None
        for engine, command in commands.items():
            lines, problem = run(command + numbers, env, args.timeout)
            if problem is None and len(lines) < args.count:
                problem = f"only {len(lines)} lines of output"
            if problem is not None:
                print(f"FAIL {engine}: {problem}")
                failed += 1
            elif wanted is None:
                wanted = lines
                print(f"ok   {engine}: {len(lines) - 1} answers")
            else:
                other = [(a, b) for a, b in zip(wanted, lines) if a != b]
                if not other and len(lines) == len(wanted):
                    print(f"ok   {engine}: the same answers")
                    continue
                failed += 1
                print(f"FAIL {engine}: {len(other)} answers differ, {len(lines)} lines for {len(wanted)}")
                for a, b in other[:SHOWN]:
                    print(f"  first engine: {shown(a)}\n  {engine}: {shown(b)}")
    if failed:
        print(f"Replay: python tests/fuzz/parsers.py --seed {args.seed} --count {args.count}")
    print(f"RESULT: {4 - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
