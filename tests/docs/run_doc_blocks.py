#!/usr/bin/env python3
"""Run every Lumen example in Lumen/docs/ and check what it prints (TEST-06).

    python Lumen/tests/docs/run_doc_blocks.py                 # strict VM and LLVM
    python Lumen/tests/docs/run_doc_blocks.py --engines vm    # one engine
    python Lumen/tests/docs/run_doc_blocks.py --page syntax/lists.md

Fence info strings (the text after the opening ```):
  lumen                  runs on its own and must exit 0
  lumen,no-run: <why>    listed but not run; the reason is required
  lumen,native           runs only as a native program (thread.spawn)
  lumen,after-previous   runs after the page's previous Lumen block
  lumen,error            must fail; its last `# error: <text>` comment must
                         appear in the diagnostic
  lumen,file: <name>     not run; saved as <name> beside the page's later
                         blocks (multi-file examples such as imports)

A top-level `print(...)  # expected` line asserts one line of output. Text
after two or more spaces and a `(` is an explanation. A block's output is
checked only when every print in it is such a line; otherwise the block is
run-only. Each failure names the page and line.
"""
from __future__ import annotations

import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
from dataclasses import dataclass, field
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
DOCS = ROOT / "docs"
EXE = ".exe" if os.name == "nt" else ""
FENCE = re.compile(r"^```([^\n]*)\n(.*?)^```", re.M | re.S)
ASSERT = re.compile(r"^print\((.*)\)\s+#\s?(.*)$")
EXPLAIN = re.compile(r"\s{2,}\(.*\)$")
CLEARED_ENV = ("LUMEN_VM", "LUMEN_VM_STRICT", "LUMEN_RUN_NATIVE", "LUMEN_NO_OPT",
               "LUMEN_GC_STRESS", "LUMEN_CYCLE_STRESS")


@dataclass
class Block:
    page: str
    line: int
    info: str
    body: str
    mode: str = "run"          # run | native | no-run | error | file
    reason: str = ""
    after_previous: bool = False
    source: str = ""           # what actually runs (with previous blocks if asked)
    expected: list | None = field(default=None)


class DocError(Exception):
    pass


def parse_info(info):
    """(mode, reason, after_previous) for a fence info string."""
    parts = [p.strip() for p in info.split(",", 1)]
    if parts[0] != "lumen":
        return None
    rest = parts[1] if len(parts) > 1 else ""
    if not rest:
        return "run", "", False
    if rest == "after-previous":
        return "run", "", True
    if rest == "native":
        return "native", "", False
    if rest == "error":
        return "error", "", False
    if rest.startswith("file:"):
        return "file", rest[len("file:"):].strip(), False
    if rest.startswith("no-run"):
        reason = rest[len("no-run"):].lstrip(":").strip()
        return "no-run", reason, False
    raise DocError(f"unknown fence option {rest!r} (use no-run: <why>, native, after-previous or error)")


def expectations(body):
    """Expected output lines, or None when the block is run-only."""
    expected = []
    for line in body.splitlines():
        m = ASSERT.match(line)
        if m:
            expected.append(EXPLAIN.sub("", m.group(2)).strip())
        elif "print(" in line and not line.lstrip().startswith("#"):
            return None
    return expected or None


def discover(page, text):
    blocks, previous, problems = [], None, []
    for m in re.finditer(r"^~~~+", text, re.M):
        line = text[: m.start()].count("\n") + 1
        problems.append(f"{page}:{line}: write the fence as ```; blocks in ~~~ are not checked")
    for m in FENCE.finditer(text):
        line = text[: m.start()].count("\n") + 1
        try:
            parsed = parse_info(m.group(1).strip())
        except DocError as e:
            problems.append(f"{page}:{line}: {e}")
            continue
        if parsed is None:
            continue
        mode, reason, after = parsed
        b = Block(page, line, m.group(1).strip(), m.group(2), mode, reason, after)
        if mode == "file" and (not re.fullmatch(r"\w[\w./-]*", reason) or ".." in reason):
            problems.append(f"{page}:{line}: lumen,file: needs a relative file name")
        if mode == "no-run" and not reason:
            problems.append(f"{page}:{line}: lumen,no-run needs a reason (lumen,no-run: <why>)")
        if after:
            if previous is None:
                problems.append(f"{page}:{line}: after-previous on the page's first Lumen block")
                b.source = b.body
            else:
                b.source = previous.source + "\n" + b.body
        else:
            b.source = b.body
        if mode in ("run", "native"):
            # Combined source: earlier blocks' annotated prints run again.
            b.expected = expectations(b.source)
        blocks.append(b)
        previous = b
    return blocks, problems


def run(cmd, env, cwd, timeout=60):
    try:
        p = subprocess.run(cmd, capture_output=True, encoding="utf-8", errors="replace", timeout=timeout, env=env, cwd=cwd,
                           stdin=subprocess.DEVNULL)
    except subprocess.TimeoutExpired:
        return None, "", f"timed out after {timeout}s"
    return p.returncode, p.stdout.replace("\r\n", "\n"), p.stderr.replace("\r\n", "\n")


def base_env():
    return {k: v for k, v in os.environ.items() if k not in CLEARED_ENV}


def engine_runner(lumen, engine, tmp):
    """A function taking a .lm path and returning (rc, stdout, stderr)."""
    if engine == "vm":
        def go(path):
            env = dict(base_env(), LUMEN_VM_STRICT="1", LUMEN_RUN_NATIVE="0")
            return run([str(lumen), "run", "--vm", str(path)], env, path.parent)
        return go
    if engine == "llvm":
        def go(path):
            exe = path.with_suffix(EXE or ".bin")
            rc, so, se = run([str(lumen), "build", "--backend", "llvm", str(path), "-o", str(exe)],
                             base_env(), path.parent, timeout=300)
            if rc != 0:
                return rc, so, se
            return run([str(exe)], base_env(), path.parent)
        return go
    raise DocError(f"unknown engine {engine}")


def check_block(b, engine, go, tmp, n, files=()):
    """None when the block passes on `engine`, else a failure line.
    `files` are the page's earlier `lumen,file:` blocks."""
    work = Path(tmp) / f"b{n}_{engine}"
    work.mkdir(parents=True, exist_ok=True)
    for f in files:
        dest = work / f.reason
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(f.body, encoding="utf-8")
    path = work / "main.lm"
    path.write_text(b.source, encoding="utf-8")
    rc, out, err = go(path)
    where = f"{b.page}:{b.line} [{engine}]"
    if b.mode == "error":
        want = None
        for line in b.body.splitlines():
            m = re.match(r"\s*#\s*error:\s*(.*)", line)
            if m:
                want = m.group(1).strip()
        if rc == 0:
            return f"{where}: expected an error, but the block ran"
        if want and want not in err + out:
            return f"{where}: error output lacks {want!r}: {(err or out).strip()[:200]}"
        return None
    if rc is None or rc != 0:
        first = (err.strip().splitlines() or [""])[0]
        return f"{where}: exit {rc}: {first[:200]}"
    if b.expected is not None:
        got = [g.strip() for g in out.strip().splitlines()]
        if got != b.expected:
            for i, (g, e) in enumerate(zip(got, b.expected)):
                if g != e:
                    return f"{where}: print {i + 1} gave {g!r}, the comment says {e!r}"
            return f"{where}: {len(got)} output lines, {len(b.expected)} annotated prints"
    return None


def lumen_bin():
    for var in ("LUMEN_BIN", "LUMEN_TEST_COMPILER"):
        if os.environ.get(var):
            return Path(os.environ[var])
    return ROOT / "compiler" / "target" / "debug" / f"lumen{EXE}"


def main(argv=None, runner_factory=engine_runner):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--engines", default="vm,llvm")
    ap.add_argument("--page", help="one page, relative to Lumen/docs")
    ap.add_argument("--docs", default=str(DOCS))
    args = ap.parse_args(argv)
    docs = Path(args.docs)
    pages = [docs / args.page] if args.page else sorted(docs.rglob("*.md"))
    lumen = lumen_bin()
    engines = [e for e in args.engines.split(",") if e]
    if "llvm" in engines and not shutil.which("clang") and runner_factory is engine_runner:
        print("SKIP llvm: clang not on PATH")
        engines.remove("llvm")
    if runner_factory is engine_runner and not lumen.exists():
        print(f"FAIL: compiler not found at {lumen}")
        return 1
    blocks, problems = [], []
    for page in pages:
        rel = page.relative_to(docs).as_posix()
        bs, ps = discover(rel, page.read_text(encoding="utf-8"))
        blocks += bs
        problems += ps
    failures = list(problems)
    counts = {"checked": 0, "run-only": 0, "error": 0, "no-run": 0, "file": 0}
    with tempfile.TemporaryDirectory(prefix="lumen_docs_") as tmp:
        runners = {e: runner_factory(lumen, e, tmp) for e in engines}
        files = {}
        for n, b in enumerate(blocks):
            if os.name != "nt" and re.search(r'from "\w+\.dll"', b.source):
                counts["no-run"] += 1  # calls a Windows system library
                continue
            if b.mode in ("no-run", "file"):
                counts[b.mode] += 1
                if b.mode == "file":
                    files.setdefault(b.page, []).append(b)
                continue
            if b.mode == "native" and "llvm" not in runners:
                counts["no-run"] += 1
                continue
            counts["error" if b.mode == "error" else ("checked" if b.expected else "run-only")] += 1
            for e, go in runners.items():
                if b.mode == "native" and e != "llvm":
                    continue
                f = check_block(b, e, go, tmp, n, files.get(b.page, ()))
                if f:
                    failures.append(f)
    for f in failures:
        print(f"FAIL {f}")
    total = sum(counts.values())
    summary = (f"{len(blocks)} blocks discovered = {counts['checked']} checked + {counts['run-only']} run-only"
               f" + {counts['error']} error + {counts['no-run']} no-run + {counts['file']} file,"
               f" on {', '.join(engines)}")
    if total != len(blocks):
        failures.append("reconciliation")
        print(f"FAIL reconciliation: {summary}")
    if failures:
        print(f"FAIL: {len(failures)} problems; {summary}")
        return 1
    print(f"PASS: {summary}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
