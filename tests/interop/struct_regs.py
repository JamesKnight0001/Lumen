#!/usr/bin/env python3
"""Registers for by-value structs: Lumen's LLVM IR against clang's (COMPAT-15).

    python Lumen/tests/interop/struct_regs.py
    python Lumen/tests/interop/struct_regs.py --seed 7 --count 400
    python Lumen/tests/interop/struct_regs.py --mutate      # must fail

call_abi.py runs real calls, so it covers only the host. This check covers
every hosted 64-bit target from any host. It generates random `repr(C)` structs
and function signatures, emits the calls with `lumen emit --target T` and with
`clang --target=T -emit-llvm`, and compares what each argument and result
becomes: an integer register, a vector register, a stack copy or a pointer.
A missing clang is reported as SKIP, never as a pass.
"""
from __future__ import annotations

import argparse
import random
import re
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from layout import C_TYPES, lumen_bin, run, tool  # noqa: E402

TARGETS = ["x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "x86_64-apple-darwin",
           "aarch64-apple-darwin", "x86_64-pc-windows-gnu"]
SCALARS = ["i8", "u16", "i32", "i64", "f32", "f64", "ptr"]
FIXED = [
    ("Float1", "C", "struct", [("a", "f32")]),
    ("Float2", "C", "struct", [("a", "f32"), ("b", "f32")]),
    ("Float3", "C", "struct", [("a", "f32"), ("b", "f32"), ("c", "f32")]),
    ("Double2", "C", "struct", [("a", "f64"), ("b", "f64")]),
    ("Double4", "C", "struct", [("a", "[f64; 4]")]),
    ("DoubleInt", "C", "struct", [("a", "f64"), ("b", "i64")]),
    ("FloatInt", "C", "struct", [("a", "f32"), ("b", "i32")]),
    ("Pair", "C", "struct", [("a", "i64"), ("b", "i64")]),
    ("Big", "C", "struct", [("a", "i64"), ("b", "i64"), ("c", "i64")]),
    ("PackedMix", "C, packed", "struct", [("a", "u8"), ("b", "f32")]),
    ("Aligned", "C, align(16)", "struct", [("a", "u8"), ("b", "u32")]),
    ("AlignedPair", "C, align(16)", "struct", [("a", "f64"), ("b", "i64")]),
    ("HoldsAligned", "C", "struct", [("a", "Aligned")]),
    ("Overlap", "C", "union", [("a", "f64"), ("b", "i32")]),
    ("Floats", "C", "union", [("a", "f32"), ("b", "[f32; 3]")]),
]


def random_structs(rng, n):
    out = list(FIXED)
    for i in range(n):
        # Half of the structs use few types, so same-type floats are common.
        pool = SCALARS if rng.random() < 0.5 else [rng.choice(["f32", "f64"])] * 3 + ["i32"]
        fields = []
        for j in range(rng.randint(1, 5)):
            ty = rng.choice(pool)
            roll = rng.random()
            if roll < 0.12 and ty != "ptr":
                ty = f"[{ty}; {rng.randint(1, 3)}]"
            elif roll < 0.2:
                ty = rng.choice(out)[0]
            fields.append((f"m{j}", ty))
        kind = "union" if rng.random() < 0.1 else "struct"
        repr_ = "C, packed" if kind == "struct" and rng.random() < 0.08 else "C"
        out.append((f"R{i}", repr_, kind, fields))
    return out


def random_functions(rng, structs, n):
    names = [s[0] for s in structs]
    out = [(f"one_{s}", [s], s) for s in names]
    for i in range(n):
        params = [rng.choice(names if rng.random() < 0.5 else SCALARS) for _ in range(rng.randint(1, 9))]
        out.append((f"fn_{i}", params, rng.choice(names) if rng.random() < 0.5 else None))
    return out


def c_source(structs, funcs):
    names = {s[0] for s in structs}

    def decl(ty, name):
        m = re.fullmatch(r"\[(\w+); (\d+)\]", ty)
        if m:
            return f"{C_TYPES[m[1]]} {name}[{m[2]}]"
        return f"{ty if ty in names else C_TYPES[ty]} {name}"

    lines = []
    for name, repr_, kind, fields in structs:
        attrs = ["packed"] if "packed" in repr_ else []
        m = re.search(r"align\((\d+)\)", repr_)
        attrs += [f"aligned({m[1]})"] if m else []
        attr = f" __attribute__(({', '.join(attrs)}))" if attrs else ""
        body = " ".join(decl(t, f) + ";" for f, t in fields)
        lines.append(f"typedef {kind} {name} {{ {body} }}{attr} {name};")
    for name, params, ret in funcs:
        ps = ", ".join(decl(t, f"p{i}") for i, t in enumerate(params))
        lines.append(f"extern {ret or 'void'} {name}({ps});")
        body = " ".join(f"static {decl(t, f'p{i}')};" for i, t in enumerate(params))
        lines.append(f"void use_{name}(void) {{ {body} "
                     f"{name}({', '.join(f'p{i}' for i in range(len(params)))}); }}")
    return "\n".join(lines) + "\n"


def lumen_source(structs, funcs):
    lines = []
    for name, repr_, kind, fields in structs:
        lines += [f"repr({repr_}) {kind} {name}:"] + [f"    {f}: {t}" for f, t in fields]
    lines.append('extern "C" from "libdemo.so":')
    for name, params, ret in funcs:
        ps = ", ".join(f"p{i}: {t}" for i, t in enumerate(params))
        lines.append(f"    fn {name}({ps})" + (f" -> {ret}" if ret else ""))
    lines.append("fn calls(z):")
    for i, (name, params, _) in enumerate(funcs):
        args = ", ".join("1.0" if t in ("f32", "f64") else "z" for t in params)
        lines.append(f"    let r{i} = {name}({args})")
    lines += ["fn main():", "    calls(0)"]
    return "\n".join(lines) + "\n"


def lumen_exports(structs, funcs):
    """The same signatures as `export fn`, for the C side of a DLL."""
    lines = []
    for name, repr_, kind, fields in structs:
        lines += [f"repr({repr_}) {kind} {name}:"] + [f"    {f}: {t}" for f, t in fields]
    for name, params, ret in funcs:
        ps = ", ".join(f"p{i}: {t}" for i, t in enumerate(params))
        lines.append(f"export unsafe fn {name}({ps})" + f" -> {ret or 'nil'}:")
        # Only the signature matters, so the body is a call that type-checks.
        lines.append(f"    return {name}({', '.join(f'p{i}' for i in range(len(params)))})" if ret else "    return")
    return "\n".join(lines) + "\n"


def lumen_nogc(structs, funcs):
    """The same calls from `@nogc` code, inside `@nogc` functions of the same shape."""
    lines = []
    for name, repr_, kind, fields in structs:
        lines += [f"repr({repr_}) {kind} {name}:"] + [f"    {f}: {t}" for f, t in fields]
    sigs = [(name, ", ".join(f"p{i}: {t}" for i, t in enumerate(params)), len(params), ret)
            for name, params, ret in funcs]
    lines.append('extern "C" from "libdemo.so":')
    lines += [f"    fn {name}({ps})" + (f" -> {ret}" if ret else "") for name, ps, _, ret in sigs]
    for name, ps, n, ret in sigs:
        call = f"{name}({', '.join(f'p{i}' for i in range(n))})"
        lines += ["@nogc", f"fn in_{name}({ps})" + (f" -> {ret}:" if ret else ":"), "    unsafe:",
                  f"        return {call}" if ret else f"        {call}"]
    # Taking the address keeps a function that nothing calls.
    lines += ["fn main():", "    unsafe:"] + [f"        print(&in_{name})" for name, _, _ in funcs]
    return "\n".join(lines) + "\n"


def split_top(s):
    parts, depth, cur = [], 0, ""
    for ch in s:
        depth += ch in "([{<"
        depth -= ch in ")]}>"
        if ch == "," and depth == 0:
            parts.append(cur.strip())
            cur = ""
        else:
            cur += ch
    return parts + [cur.strip()] if cur.strip() else parts


def closing(s, at):
    depth = 0
    for i in range(at, len(s)):
        depth += s[i] in "([{<"
        depth -= s[i] in ")]}>"
        if depth == 0:
            return i
    raise ValueError(s[:120])


def classes(ty, named, arm):
    """What one IR type occupies: I (integer), S (vector), copies or groups."""
    ty = ty.strip()
    m = re.match(r"ptr\b.*?\b(byval|sret)\b", ty)
    if m and m[1] == "sret":
        return ["sret"]
    if m:
        a = re.search(r"\balign (\d+)", ty)
        return [f"copy align {a[1] if a else '?'}"]
    if ty.startswith("%"):
        return classes(named[re.match(r"%[\w.\"]+", ty)[0]], named, arm)
    if ty[0] == "{" or ty.startswith("<{"):
        end = closing(ty, 0)
        body = ty[1:end].strip().lstrip("{").rstrip("}")
        return [c for part in split_top(body) for c in classes(part, named, arm)]
    if ty[0] == "[":
        m = re.match(r"\[(\d+) x (.*)\]", ty[:closing(ty, 0) + 1])
        return classes(m[2], named, arm) * int(m[1])
    if ty.startswith("i128"):
        return ["I128"]
    if re.match(r"<\d+ x (float|half|bfloat|double)>|float\b|double\b|half\b|bfloat\b", ty):
        # On AAPCS64 each float member has its own register, so width matters.
        return [f"S{re.match(r'[a-z]+', ty)[0]}" if arm else "S"]
    if re.match(r"i\d+\b|ptr\b", ty):
        return ["I"]
    if ty.startswith("void"):
        return []
    raise ValueError(f"unknown IR type {ty!r}")


def signatures(ir, arm, keyword="declare"):
    named = dict(re.findall(r"^(%[\w.\"]+) = type (.*)$", ir, re.M))
    out = {}
    for m in re.finditer(rf"^{keyword} (?:dso_local |dllimport |dllexport )*(.*?) ?@(?:lumen_export_|lmc_in_)?(\w+)\(", ir, re.M):
        end = closing(ir, m.end() - 1)
        ret = re.sub(r"^(?:(?:signext|zeroext|noundef|inreg) )+", "", m[1])
        params = [classes(p, named, arm) for p in split_top(ir[m.end():end])]
        if not arm:
            # clang passes the two halves of a struct as two parameters. LLVM
            # assigns `{ double, i64 }` the same registers.
            params = [c for p in params for c in p]
        # An i128 result comes back in the same two registers as [2 x i64].
        result = [c for r in classes(ret, named, arm) for c in (["I", "I"] if r == "I128" else [r])]
        out[m[2]] = (params, result)
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--seed", type=int, default=15)
    ap.add_argument("--count", type=int, default=150, help="random structs, and random signatures")
    ap.add_argument("--mutate", action="store_true", help="swap f32 and i32 in the C program; must fail")
    args = ap.parse_args()
    clang = tool(["clang"])
    if not clang:
        print("SKIP: clang not on PATH\nRESULT: SKIP")
        return 0
    rng = random.Random(args.seed)
    structs = random_structs(rng, args.count)
    funcs = random_functions(rng, structs, args.count)
    shape = {s[0]: s for s in structs}
    failures, checked = [], 0
    with tempfile.TemporaryDirectory() as td:
        lm, dll, nogc, c = (Path(td) / n for n in ("regs.lm", "exports.lm", "nogc.lm", "regs.c"))
        lm.write_text(lumen_source(structs, funcs))
        dll.write_text(lumen_exports(structs, funcs))
        nogc.write_text(lumen_nogc(structs, funcs))
        text = c_source(structs, funcs)
        if args.mutate:
            text = text.replace("float a; int b;", "int a; int b;").replace("float a; float b;", "int a; float b;")
        c.write_text(text)
        for t in TARGETS:
            rc, cir, err = run([clang, f"--target={t}", "-S", "-emit-llvm", "-O0", str(c), "-o", "-"])
            if rc:
                failures.append(f"{t}: clang failed: {err.strip()[:300]}")
                continue
            arm = t.startswith("aarch64")
            want = signatures(cir, arm)
            for side, src, kind, keyword in (("call", lm, "exe", "declare"), ("export", dll, "cdylib", "define"),
                                             ("@nogc call", nogc, "exe", "declare"),
                                             ("@nogc fn", nogc, "exe", "define")):
                rc, lir, err = run([str(lumen_bin()), "emit", str(src), "--backend", "llvm",
                                    "--kind", kind, "--target", t])
                if rc:
                    failures.append(f"{t} {side}: lumen emit failed: {(err or lir).strip()[:300]}")
                    continue
                got = signatures(lir, arm, keyword)
                for name, params, ret in funcs:
                    checked += 1
                    if got.get(name) != want[name]:
                        used = {p for p in params + [ret] if p in shape}
                        failures.append(f"{t} {side} {name}({', '.join(params)}) -> {ret}\n    C     {want[name]}\n"
                                        f"    Lumen {got.get(name)}\n    " +
                                        "\n    ".join(str(shape[u]) for u in sorted(used)))
    for f in failures[:12]:
        print(f"FAIL: {f}")
    print(f"{checked} signatures on {len(TARGETS)} targets, seed {args.seed}")
    if failures or not checked:
        print(f"RESULT: FAIL ({len(failures)} mismatches)")
        return 1
    print("RESULT: PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
