#!/usr/bin/env python3
"""Target ABI oracle: Lumen `repr(C)` layouts against C (COMPAT-08).

    python Lumen/tests/interop/layout.py            # host engines + every target
    python Lumen/tests/interop/layout.py --json r.json

Every case in CASES is written once as a Lumen `repr(C)` declaration and
once as the C declaration it must match. Two checks run:

* host: a C program built with the host C compiler prints `sizeof`,
  `alignof` and each `offsetof`; the same Lumen program must print the same
  numbers on the strict VM, the interpreter, LLVM and ASM.
* targets: for each target Lumen supports, `lumen emit --backend llvm
  --target T` gives Lumen's folded constants, and `clang --target=T -S
  -emit-llvm` on the C declarations gives C's. Nothing runs, so every
  target is checked on any host with clang.

A mismatch prints the case, target and both values and fails the run. A
missing tool is reported as SKIP with its reason, never as a pass.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
EXE = ".exe" if os.name == "nt" else ""
BOX_BASE = 9221401712017801216  # Lumen's boxed-int tag; value = word - base

C_TYPES = {
    "i8": "signed char", "i16": "short", "i32": "int", "i64": "long long",
    "u8": "unsigned char", "u16": "unsigned short", "u32": "unsigned int", "u64": "unsigned long long",
    "f32": "float", "f64": "double", "bool": "_Bool", "ptr": "void *", "*u8": "unsigned char *",
    "*i64": "long long *",
}

# (name, lumen repr, kind, fields). Field type "[T; N]" is an inline array,
# a capitalised name is a nested case.
CASES = [
    ("Bytes", "C", "struct", [("a", "u8"), ("b", "u8"), ("c", "u8")]),
    ("PadInt", "C", "struct", [("a", "u8"), ("b", "i32")]),
    ("PadDouble", "C", "struct", [("a", "u8"), ("b", "f64"), ("c", "u16")]),
    ("PadI64", "C", "struct", [("a", "i16"), ("b", "i64"), ("c", "u8")]),
    ("Mixed", "C", "struct", [("a", "bool"), ("b", "i16"), ("c", "f32"), ("d", "u8"), ("e", "u64")]),
    ("WithPtr", "C", "struct", [("a", "u8"), ("p", "ptr"), ("b", "u16")]),
    ("TypedPtrs", "C", "struct", [("s", "*u8"), ("n", "i32"), ("q", "*i64")]),
    ("Arrays", "C", "struct", [("a", "[u8; 3]"), ("b", "u32"), ("c", "[u16; 3]"), ("d", "[f64; 2]")]),
    ("Nested", "C", "struct", [("tag", "u8"), ("inner", "PadDouble"), ("tail", "u8")]),
    ("NestedPtr", "C", "struct", [("tag", "u16"), ("w", "WithPtr")]),
    ("Packed", "C, packed", "struct", [("a", "u8"), ("b", "u32"), ("c", "u16"), ("d", "f64")]),
    ("Aligned16", "C, align(16)", "struct", [("a", "u8"), ("b", "u32")]),
    ("Aligned64", "C, align(64)", "struct", [("x", "f32"), ("y", "f32"), ("z", "f32")]),
    ("Reg", "C", "union", [("raw", "u32"), ("bytes", "[u8; 4]")]),
    ("Wide", "C", "union", [("b", "u8"), ("d", "f64"), ("h", "[u16; 5]")]),
    ("PtrUnion", "C", "union", [("p", "ptr"), ("n", "u32")]),
]

# Known mismatches, each owned by an open task. A known mismatch that no
# longer happens also fails the run, so the entry is removed with the fix.
KNOWN = {
    # COMPAT-09: cabi.rs folds every pointer as 8 bytes, but wasm32 pointers
    # are 4 bytes, so cases holding a pointer get LP64 layouts.
    "wasm32-wasi": {"WithPtr", "TypedPtrs", "NestedPtr", "PtrUnion"},
}

TARGETS = ["x86_64-pc-windows-gnu", "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu",
           "x86_64-apple-darwin", "aarch64-apple-darwin", "wasm32-wasi"]


def values_spec():
    """(label, C expression, Lumen expression) for every number checked."""
    out = []
    for name, _, _, fields in CASES:
        out.append((f"sizeof({name})", f"sizeof({name})", f"sizeof({name})"))
        out.append((f"alignof({name})", f"_Alignof({name})", f"alignof({name})"))
        for f, _ in fields:
            out.append((f"offsetof({name}, {f})", f"__builtin_offsetof({name}, {f})", f"offsetof({name}, {f})"))
    return out


def c_field(fname, ty):
    m = re.fullmatch(r"\[(.+); (\d+)\]", ty)
    if m:
        return f"{c_type(m.group(1))} {fname}[{m.group(2)}]"
    return f"{c_type(ty)} {fname}"


def c_type(ty):
    if ty in C_TYPES:
        return C_TYPES[ty]
    return ty  # a nested case, declared as a typedef


def c_source(main):
    lines = []
    for name, rep, kind, fields in CASES:
        attrs = []
        if "packed" in rep:
            attrs.append("packed")
        m = re.search(r"align\((\d+)\)", rep)
        if m:
            attrs.append(f"aligned({m.group(1)})")
        attr = f" __attribute__(({', '.join(attrs)}))" if attrs else ""
        body = " ".join(f"{c_field(f, t)};" for f, t in fields)
        lines.append(f"typedef {kind}{attr} {{ {body} }} {name};")
    spec = values_spec()
    if main:
        lines.append("int printf(const char *, ...);")
        lines.append("int main(void) {")
        for _, cexpr, _ in spec:
            lines.append(f'    printf("%lld\\n", (long long)({cexpr}));')
        lines.append("    return 0;\n}")
    else:
        vals = ", ".join(f"(long long)({c})" for _, c, _ in spec)
        lines.append(f"const long long lumen_layout_values[] = {{ {vals} }};")
    return "\n".join(lines) + "\n"


def lumen_source():
    lines = []
    for name, rep, kind, fields in CASES:
        lines.append(f"repr({rep}) {kind} {name}:")
        for f, t in fields:
            lines.append(f"    {f}: {t}")
        lines.append("")
    lines.append("fn main():")
    for _, _, lexpr in values_spec():
        lines.append(f"    print({lexpr})")
    return "\n".join(lines) + "\n"


def run(cmd, env=None, timeout=300):
    try:
        p = subprocess.run(cmd, capture_output=True, encoding="utf-8", errors="replace",
                           timeout=timeout, env=env)
    except (OSError, subprocess.TimeoutExpired) as e:
        return 1, "", str(e)
    return p.returncode, p.stdout.replace("\r\n", "\n"), p.stderr


def lumen_bin():
    for var in ("LUMEN_BIN", "LUMEN_TEST_COMPILER"):
        if os.environ.get(var):
            return Path(os.environ[var])
    for prof in ("debug", "release"):
        p = ROOT / "compiler" / "target" / prof / f"lumen{EXE}"
        if p.exists():
            return p
    return ROOT / "compiler" / "target" / "debug" / f"lumen{EXE}"


def tool(names):
    for n in names:
        if n and shutil.which(n):
            return shutil.which(n)
    return None


def parse_numbers(text, what):
    try:
        return [int(x) for x in text.split()]
    except ValueError:
        raise SystemExit(f"FAIL: {what} printed non-numbers: {text[:200]!r}")


def case_of(label):
    return re.search(r"\((\w+)", label).group(1)


def compare(where, got, want, failures, known=None):
    spec = values_spec()
    if len(got) != len(want):
        failures.append(f"{where}: {len(got)} values, expected {len(want)}")
        return
    known = known if known is not None else []
    seen = set()
    for (label, _, _), g, w in zip(spec, got, want):
        if g != w:
            if case_of(label) in KNOWN.get(where, ()):
                seen.add(case_of(label))
                known.append(f"{where}: {label} = {g}, C says {w}")
            else:
                failures.append(f"{where}: {label} = {g}, C says {w}")
    for case in sorted(set(KNOWN.get(where, ())) - seen):
        failures.append(f"{where}: {case} now matches C; remove it from KNOWN")


def host_checks(lumen, tmp, results, failures, skips):
    cc = tool([os.environ.get("CC"), "gcc", "clang", "cc"])
    if not cc:
        skips.append("host: no C compiler (set CC or install gcc/clang)")
        return
    csrc = tmp / "layout.c"
    csrc.write_text(c_source(main=True))
    cexe = tmp / f"layout_c{EXE}"
    rc, so, se = run([cc, str(csrc), "-o", str(cexe)])
    if rc:
        failures.append(f"host C build failed: {se.strip()[:300]}")
        return
    rc, so, se = run([str(cexe)])
    want = parse_numbers(so, "host C program")
    results["host_c"] = want
    lm = tmp / "layout.lm"
    lm.write_text(lumen_source())
    base = {k: v for k, v in os.environ.items()
            if k not in ("LUMEN_VM", "LUMEN_VM_STRICT", "LUMEN_RUN_NATIVE", "LUMEN_NO_OPT")}
    engines = {
        "vm": ([str(lumen), "run", "--vm", str(lm)], {"LUMEN_VM_STRICT": "1", "LUMEN_RUN_NATIVE": "0"}),
        "interp": ([str(lumen), "run", "--interp", str(lm)], {"LUMEN_RUN_NATIVE": "0"}),
    }
    for backend in ("llvm", "asm") if os.name == "nt" else ("llvm",):
        out = tmp / f"layout_{backend}{EXE}"
        rc, so, se = run([str(lumen), "build", "--backend", backend, str(lm), "-o", str(out)], base)
        if rc:
            if backend == "llvm" and not tool(["clang"]):
                skips.append("host llvm: clang not on PATH")
                continue
            failures.append(f"host {backend}: build failed: {(se or so).strip()[:300]}")
            continue
        engines[backend] = ([str(out)], {})
    for name, (cmd, extra) in engines.items():
        env = dict(base, **extra)
        rc, so, se = run(cmd, env)
        if rc:
            failures.append(f"host {name}: exit {rc}: {se.strip()[:300]}")
            continue
        got = parse_numbers(so, f"host {name}")
        results[f"host_{name}"] = got
        compare(f"host {name}", got, want, failures)


def ir_values(ir, what):
    m = re.search(r"define [^\n]*@lm_main\(\)[^\n]*\{(.*?)\n\}", ir, re.S)
    if not m:
        raise SystemExit(f"FAIL: no lm_main in {what}")
    return [int(x) - BOX_BASE for x in re.findall(r"call void @lumen_print\(i64 (\d+)\)", m.group(1))]


def c_ir_values(ir):
    m = re.search(r"@lumen_layout_values = [^\[]*\[\d+ x i64\] \[([^\]]*)\]", ir)
    if not m:
        return None
    return [int(x.split()[-1]) for x in m.group(1).split(",")]


KNOWN_SEEN: list = []


def target_checks(lumen, tmp, results, failures, skips):
    clang = tool(["clang"])
    if not clang:
        skips.append("targets: clang not on PATH")
        return
    lm = tmp / "layout.lm"
    lm.write_text(lumen_source())
    csrc = tmp / "layout_vals.c"
    csrc.write_text(c_source(main=False))
    for t in TARGETS:
        ctriple = "wasm32-wasip1" if t == "wasm32-wasi" else t
        rc, ir, se = run([clang, f"--target={ctriple}", "-S", "-emit-llvm", "-O0", str(csrc), "-o", "-"])
        want = c_ir_values(ir) if rc == 0 else None
        if want is None:
            rc2, ir, se2 = run([clang, f"--target={t}", "-S", "-emit-llvm", "-O0", str(csrc), "-o", "-"])
            want = c_ir_values(ir) if rc2 == 0 else None
        if want is None:
            skips.append(f"{t}: clang cannot target it here: {(se or '').strip()[:160]}")
            continue
        rc, lir, lse = run([str(lumen), "emit", "--backend", "llvm", "--target", t, str(lm)])
        if rc:
            failures.append(f"{t}: lumen emit failed: {(lse or lir).strip()[:300]}")
            continue
        got = ir_values(lir, f"{t} IR")
        results[t] = {"lumen": got, "c": want}
        compare(t, got, want, failures, KNOWN_SEEN)


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--json", help="write the per-platform numbers here")
    ap.add_argument("--host-only", action="store_true")
    ap.add_argument("--targets-only", action="store_true")
    args = ap.parse_args(argv)
    lumen = lumen_bin()
    if not lumen.exists():
        print(f"FAIL: compiler not found at {lumen} (build it or set LUMEN_BIN)")
        return 1
    results, failures, skips = {}, [], []
    with tempfile.TemporaryDirectory(prefix="lumen_layout_") as d:
        tmp = Path(d)
        if not args.targets_only:
            host_checks(lumen, tmp, results, failures, skips)
        if not args.host_only:
            target_checks(lumen, tmp, results, failures, skips)
    for s in skips:
        print(f"SKIP {s}")
    for k in KNOWN_SEEN:
        print(f"KNOWN {k}")
    for f in failures:
        print(f"MISMATCH {f}")
    checked = [k for k in results if k != "host_c"]
    if args.json:
        Path(args.json).write_text(json.dumps({"values": [v[0] for v in values_spec()], "results": results,
                                               "failures": failures, "known": KNOWN_SEEN, "skips": skips}, indent=2))
    n = len(values_spec())
    if failures:
        print(f"FAIL: {len(failures)} mismatches across {', '.join(checked)} ({n} values each)")
        return 1
    extra = f"; {len(KNOWN_SEEN)} known mismatches (COMPAT-09)" if KNOWN_SEEN else ""
    print(f"PASS: {', '.join(checked)} agree with C on {n} layout values{extra}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
