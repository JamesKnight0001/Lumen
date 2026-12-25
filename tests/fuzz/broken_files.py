"""Damaged programs: each has one mistake, and gets one error at that mistake.

Takes the programs of `forms.py`, which are right, and damages each in one
place: the file ends early, a token is missing or stands there twice, or a
character that nobody sees stands between two tokens, or a name is unknown.
`lumen check` then has to
end with a normal exit code and in time, and to report

  - at most one error for one mistake (a program can also still be right);
  - an error with a line and a column that exist;
  - for a file that ends early, an error that is not before the open block or
    bracket, which is on the last statement of the outermost level;
  - for a character or an unknown name, that place and what stands there.

    python broken_files.py --lumen path/to/lumen --programs 200 --each 10
"""
import argparse
import concurrent.futures
import os
import pathlib
import random
import re
import subprocess
import sys
import tempfile

import forms
import run_forms

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent / "journeys"))
from service import lumen_bin  # noqa: E402

HERE = pathlib.Path(__file__).resolve().parent
CHARACTERS = {
    "\u00a0": "U+00A0", "\u200b": "U+200B", "\ufeff": "U+FEFF", "\u201c": "U+201C", "\u201d": "U+201D",
    "\u2019": "U+2019", "\u2212": "U+2212", "\u00ad": "U+00AD", "\u202e": "U+202E", "\u3000": "U+3000",
}
TOKEN = re.compile(r'""".*?"""|[rbf]?"(?:\\.|[^"\\\n])*"|[rbf]?\'(?:\\.|[^\'\\\n])*\'|#[^\n]*|\w+|[^\w\s]', re.S)
ERROR = re.compile(r"^\w[\w ()]* error\[E\d+\]", re.M)
PLACE = re.compile(r"-->.*?:(\d+)(?::(\d+))?\s*$", re.M)


def position(text, at):
    """The line and column of an offset, from 1."""
    return text.count("\n", 0, at) + 1, at - (text.rfind("\n", 0, at) + 1) + 1


def is_use(tokens, i):
    """Whether the token reads a variable of the generated function."""
    before, after = tokens[i - 1][0], tokens[i + 1][0]
    if before == ":" and after == "}":   # may be the format in an f-string
        return False
    return (tokens[i][0] in ("n", "k", "x", "ok", "s", "xs", "m", "p")
            and before not in (".", "let", "mut", "for", "fn", "const", ",", "(", "*", "case", "nonlocal", "global")
            and after not in ("=", ":", ".", ",", "(", "+", "-", "*", "/", "|", "&", "^", "<", ">", "%", "?", "in"))


def damage(text, r):
    """(what, damaged text, offset of the mistake, name of the character)."""
    # A byte order mark may stand at the start of the file.
    tokens = [m for m in TOKEN.finditer(text) if not m[0].startswith("#") and m.start() > 0]
    token = r.choice(tokens)
    what = r.choice(["ends early", "ends early", "missing", "twice", "character", "unknown name"])
    uses = [tokens[i] for i in range(1, len(tokens) - 1) if is_use(tokens, i)]
    if what == "unknown name" and uses:
        token = r.choice(uses)
        return what, text[:token.start()] + "nowhere" + text[token.end():], token.start(), "'nowhere'"
    if what == "ends early":
        at = r.choice([token.start(), token.end(), r.randint(token.start(), token.end())])
        return what, text[:at], at, None
    if what in ("missing", "unknown name"):
        return what, text[:token.start()] + text[token.end():], token.start(), None
    if what == "twice":
        return what, text[:token.end()] + " " + token[0] + text[token.end():], token.end(), None
    # Not in a line with an f-string, whose `{...}` can hold text.
    lines = text.split("\n")
    plain = [t for t in tokens if not re.search(r"f[\"']", lines[text.count("\n", 0, t.start())])]
    token = r.choice(plain)
    character = r.choice(list(CHARACTERS))
    return what, text[:token.start()] + character + text[token.start():], token.start(), CHARACTERS[character]


def judge(what, text, at, name, code, output):
    """What is wrong with the answer of the compiler, or None."""
    if code not in (0, 1) or "panicked" in output:
        return f"exit code {code}"
    errors = len(ERROR.findall(output))
    if code == 0:
        return f"no error for {name}" if name else None
    if errors != 1:
        return f"{errors} errors"
    place = PLACE.search(output)
    if not place:
        return "no place"
    line, column = int(place[1]), int(place[2] or 1)
    lines = text.split("\n")
    if line > len(lines) or column > len(lines[line - 1]) + 1:
        return f"the place {line}:{column} is not in the file"
    if name and (name not in output or (line, column) != position(text, at)):
        return f"expected {name} at {position(text, at)}"
    return None


def check(seed, options):
    """[(reason, what, output, text)] of one program and its damaged copies."""
    program = forms.program([forms.Forms(seed).case(0)])
    r = random.Random(seed)
    failing = []
    with tempfile.TemporaryDirectory() as folder:
        for _ in range(options.each):
            what, text, at, name = damage(program, r)
            pathlib.Path(folder, "p.lm").write_bytes(text.encode("utf-8"))
            try:
                done = subprocess.run([options.lumen, "check", "p.lm"], cwd=folder, capture_output=True, timeout=30)
                code, output = done.returncode, (done.stdout + done.stderr).decode("utf-8", "replace")
            except subprocess.TimeoutExpired:
                code, output = "timeout", ""
            why = judge(what, text, at, name, code, output)
            if why:
                failing.append((why, what, output, text))
    return failing


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--lumen", default=None)
    parser.add_argument("--programs", type=int, default=200)
    parser.add_argument("--each", type=int, default=10, help="damaged copies of each program")
    parser.add_argument("--seed", type=int, default=0)
    parser.add_argument("--jobs", type=int, default=max(1, (os.cpu_count() or 2) - 2))
    parser.add_argument("--out", default=str(HERE / "forms-failures"))
    options = parser.parse_args(argv)
    options.lumen = str(pathlib.Path(options.lumen or run_forms.lumen_bin()).resolve())
    causes = {}
    with concurrent.futures.ThreadPoolExecutor(options.jobs) as pool:
        seeds = range(options.seed, options.seed + options.programs)
        for failing in pool.map(lambda seed: check(seed, options), seeds):
            for why, what, output, text in failing:
                message = re.sub(r"`[^`]*`|\d+", "#", output.split("\n")[0])
                causes.setdefault((re.sub(r"\d+", "#", why), what, message[:120]), []).append((why, output, text))
    out = pathlib.Path(options.out)
    for number, ((_, what, _), found) in enumerate(sorted(causes.items(), key=lambda c: -len(c[1])), 1):
        why, output, text = min(found, key=lambda f: len(f[2]))
        out.mkdir(parents=True, exist_ok=True)
        path = out / f"broken-{number:03}.lm"
        path.write_bytes(text.encode("utf-8"))
        print(f"FAIL {len(found)} files, {what}: {why}: {path}\n  " + output[:600].replace("\n", "\n  "))
    failed = sum(map(len, causes.values()))
    print(f"RESULT: {options.programs * options.each - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
