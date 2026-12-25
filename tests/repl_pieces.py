"""Enter each test program into `lumen repl` piece by piece, and compare what it
prints with `lumen run`. The REPL has the rules of a file (LANG-29).

    python tests/repl_pieces.py [--lumen EXE] [file.lm ...]
"""
import argparse
import concurrent.futures
import glob
import os
import re
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
PROGRAMS = ["tests/regressions/*.lm", "examples/*.lm"]

LATER = "uses a name at once that a later input defines"
CHAIN = "goes on with a line that starts with a dot, which an input cannot know"
ELSE = "has a complete `if` on one line, which runs before its `else` is there"
REPLACED = "gives a variable the name of a function or module, which it replaces in the REPL"
# The programs that differ, and why.
DIFFERENT = {
    "const_of_any_value.lm": LATER,
    "const_of_any_value_mod.lm": LATER,
    "functions_in_statics.lm": LATER,
    "list_pop_at.lm": LATER,
    "scope_unset.lm": LATER,
    "systems_memory.lm": LATER,
    "transformer_layer.lm": LATER,
    "continued_lines.lm": CHAIN,
    "one_line_blocks.lm": ELSE,
    "peer_addresses_and_sha1.lm": ELSE,
    "shadow_module_names.lm": REPLACED,
    "shadow_names_in_scopes.lm": REPLACED,
    "lib_same_values.lm": "reads files of the checkout, and the REPL starts beside the program",
    "yield_as_name.lm": "has a function `yield`, which only its own input knows",
}
GOES_ON = re.compile(r"(else|elif|catch|finally)\b")
PROMPT = re.compile(r"(lumen> |  \.\.\. )")


def pieces(source):
    """The top-level statements of a program, each with its block."""
    out, current, quote, depth = [], [], None, 0
    for line in source.replace("\r\n", "\n").split("\n"):
        is_start = (
            quote is None and depth <= 0 and line and line[0] not in " \t#)]}"
            and not GOES_ON.match(line) and not (current and current[-1].startswith("@"))
        )
        if is_start and current:
            out.append(current)
            current = []
        i = 0
        while i < len(line):
            if quote:
                if line[i] == "\\":
                    i += 2
                elif line.startswith(quote, i):
                    i += len(quote)
                    quote = None
                else:
                    i += 1
                continue
            c = line[i]
            if c == "#":
                break
            if c in "\"'":
                quote = c * 3 if line.startswith(c * 3, i) else c
                i += len(quote)
                continue
            depth += (c in "([{") - (c in ")]}")
            i += 1
        if quote and len(quote) == 1:
            quote = None
        if line.strip() or quote:
            current.append(line)
    if current:
        out.append(current)
    return ["\n".join(p) for p in out]


def execute(command, text=None, cwd=None):
    env = dict(os.environ, LUMEN_RUN_NATIVE="0")
    env["LUMEN_HISTORY"] = os.path.join(tempfile.gettempdir(), f"lumen_repl_pieces_{os.getpid()}")
    done = subprocess.run(command, input=text, capture_output=True, timeout=300, cwd=cwd, env=env)
    decode = lambda b: b.decode("utf-8", "replace").replace("\r\n", "\n")
    return done.returncode, decode(done.stdout), decode(done.stderr)


def compare(lumen, path):
    """None if both print the same, "skip" for a program that ends with an
    error, or the first difference."""
    with open(path, encoding="utf-8", errors="replace", newline="") as f:
        source = f.read()
    status, wanted, errors = execute([lumen, "run", "--interp", path])
    if status != 0:
        return "skip"
    inputs = pieces(source)
    is_main = re.search(r"^(pub |export )*(async )?fn main\(", source, re.M)
    if is_main and not re.search(r"^main\(\)", source, re.M):
        inputs.append("main()")
    text = "\n\n".join(p + "\n" for p in inputs)
    _, got, wrong = execute([lumen, "repl"], text.encode(), os.path.dirname(os.path.abspath(path)))
    if wrong.strip() and not errors.strip():
        return wrong.strip().split("\n")[0]
    got = iter([line for line in PROMPT.sub("", got).split("\n") if line])
    # The REPL prints the values of expressions too.
    for line in filter(None, wanted.split("\n")):
        if not any(line == other for other in got):
            return f"{line!r} is missing"
    return None


def main():
    parser = argparse.ArgumentParser()
    exe = "lumen.exe" if os.name == "nt" else "lumen"
    built = os.path.join(ROOT, "compiler", "target", "debug", exe)
    parser.add_argument("--lumen", default=os.environ.get("LUMEN_BIN") or built)
    parser.add_argument("files", nargs="*")
    args = parser.parse_args()
    files = args.files or sorted(f for p in PROGRAMS for f in glob.glob(os.path.join(ROOT, p)))
    passed = failed = 0
    with concurrent.futures.ThreadPoolExecutor(min(6, os.cpu_count() or 1)) as pool:
        for path, difference in zip(files, pool.map(lambda f: compare(args.lumen, f), files)):
            name = os.path.basename(path)
            if difference == "skip":
                continue
            if (difference is None) == (name not in DIFFERENT):
                passed += 1
                continue
            failed += 1
            print(f"[FAIL] {name}: {difference or 'is the same now; remove it from DIFFERENT'}")
    print(f"RESULT: {passed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
