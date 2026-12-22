#!/usr/bin/env python3
"""Call ABI oracle: Lumen `extern` calls against C (COMPAT-10).

    python Lumen/tests/interop/call_abi.py
    python Lumen/tests/interop/call_abi.py --mutate mixed.1=f64   # must fail

Every case in CASES is written once. From that table the script generates:

* a C shared library with each function;
* a C driver that calls each function and prints the results (the oracle);
* a Lumen program that declares the same functions in an `extern` block,
  makes the same calls and prints the same values.

Scalar and pointer cases must print C's values on the strict VM, the
interpreter, LLVM and ASM. By-value struct cases run on LLVM and ASM; the
interpreted engines must reject them with the documented error.

A run then mutates one declared parameter type (an f32 declared as f64)
and checks that the oracle reports the mismatch, so a check that compares
nothing cannot pass. A missing tool is reported as SKIP, never as a pass.
"""
from __future__ import annotations

import argparse
import os
import re
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from layout import EXE, lumen_bin, run, tool  # noqa: E402

C_SCALAR = {
    "i8": "int8_t", "i16": "int16_t", "i32": "int32_t", "i64": "int64_t",
    "u8": "uint8_t", "u16": "uint16_t", "u32": "uint32_t", "u64": "uint64_t",
    "f32": "float", "f64": "double", "bool": "_Bool",
}
SIZES = {"i8": 1, "u8": 1, "bool": 1, "i16": 2, "u16": 2, "i32": 4, "u32": 4, "f32": 4,
         "i64": 8, "u64": 8, "f64": 8}

# repr(C) structs used by value and through pointers. The sizes cover each
# x86-64 classification: one integer register (P8), two SSE registers on
# SysV (D16), memory / hidden pointer (L24), mixed INTEGER+INTEGER (M16),
# two floats packed in one register (F8) and an odd size passed by
# reference on Win64 (S3).
STRUCTS = {
    "P8": [("a", "i32"), ("b", "i32")],
    "D16": [("x", "f64"), ("y", "f64")],
    "L24": [("a", "i64"), ("b", "i64"), ("c", "i64")],
    "M16": [("t", "i8"), ("f", "f32"), ("n", "i64")],
    "F8": [("x", "f32"), ("y", "f32")],
    "S3": [("a", "u8"), ("b", "u8"), ("c", "u8")],
}


def S(name, *vals):
    """A struct argument: the field values in declaration order."""
    return (name, vals)


# (name, [(param, type)], return type, C body, [arguments])
CASES = [
    ("add_i8", [("a", "i8"), ("b", "i8")], "i8", "return (int8_t)(a + b);", [-100, 27]),
    ("add_u8", [("a", "u8"), ("b", "u8")], "u8", "return (uint8_t)(a + b);", [200, 55]),
    ("neg_i16", [("a", "i16")], "i16", "return (int16_t)-a;", [32767]),
    ("add_u16", [("a", "u16"), ("b", "u16")], "u16", "return (uint16_t)(a + b);", [65000, 535]),
    ("mul_i32", [("a", "i32"), ("b", "i32")], "i32", "return a * b;", [-46341, 46340]),
    ("add_u32", [("a", "u32"), ("b", "u32")], "u32", "return a + b;", [4000000000, 294967295]),
    ("add_i64", [("a", "i64"), ("b", "i64")], "i64", "return a + b;", [-9000000000000000000, 123]),
    ("id_u64", [("a", "u64")], "u64", "return a;", [9223372036854775807]),
    ("not_bool", [("a", "bool")], "bool", "return !a;", [False]),
    ("scale_f32", [("a", "f32"), ("b", "f32")], "f32", "return a * b;", [1.5, -2.25]),
    ("div_f64", [("a", "f64"), ("b", "f64")], "f64", "return a / b;", [1.0, 8.0]),
    ("mixed", [("a", "i8"), ("b", "f32"), ("c", "i64"), ("d", "f64"),
               ("e", "u16"), ("f", "i32"), ("g", "f32"), ("h", "i64")], "f64",
     "return a + b * 2 + c * 3 + d * 4 + e * 5 + f * 6 + g * 7 + h * 8;",
     [1, 0.5, 2, 1.5, 3, 4, 0.25, 5]),
    # Ten arguments: the last ones go on the stack on both ABIs.
    ("spill", [(f"p{i}", "f64" if i % 2 else "i32") for i in range(10)], "f64",
     "return " + " + ".join(f"p{i} * {i + 1}" for i in range(10)) + ";",
     [i * 2 if i % 2 == 0 else i + 0.5 for i in range(10)]),
    # By value: native engines only.
    ("mk_p8", [("a", "i32"), ("b", "i32")], "P8", "P8 r = {a * 3, b - 1}; return r;", [5, 7]),
    ("sum_p8", [("p", "P8")], "i64", "return (int64_t)p.a * 1000 + p.b;", [S("P8", 15, -6)]),
    ("mk_d16", [("x", "f64"), ("y", "f64")], "D16", "D16 r = {x * 2, y + 0.5}; return r;", [1.25, 2.0]),
    ("sum_d16", [("d", "D16")], "f64", "return d.x * 10 + d.y;", [S("D16", 2.5, 0.125)]),
    ("mk_l24", [("a", "i64")], "L24", "L24 r = {a, a * 2, -a * 3}; return r;", [4]),
    ("sum_l24", [("l", "L24")], "i64", "return l.a + 10 * l.b + 100 * l.c;", [S("L24", 4, 8, -12)]),
    ("mk_m16", [("t", "i8"), ("f", "f32"), ("n", "i64")], "M16",
     "M16 r = {(int8_t)-t, f * 2, n + 1}; return r;", [3, 1.5, 7]),
    ("sum_m16", [("m", "M16")], "i64", "return m.t * 1000000 + (int64_t)(m.f * 100) + m.n;",
     [S("M16", 3, 1.5, 7)]),
    ("mk_f8", [("x", "f32"), ("y", "f32")], "F8", "F8 r = {y, x}; return r;", [0.75, -3.5]),
    ("sum_f8", [("v", "F8"), ("k", "f32")], "f64", "return (double)v.x * 10 + v.y * k;",
     [S("F8", 1.5, 0.25), 4.0]),
    ("mk_s3", [("a", "u8")], "S3", "S3 r = {a, (uint8_t)(a + 1), (uint8_t)(a * 2)}; return r;", [100]),
    ("sum_s3", [("s", "S3"), ("k", "i32")], "i32", "return (s.a * 65536 + s.b * 256 + s.c) * k;",
     [S("S3", 1, 2, 3), -2]),
    ("two_structs", [("p", "P8"), ("d", "D16"), ("n", "i32")], "f64",
     "return p.a + p.b * 10 + d.x * 100 + d.y * 1000 + n;", [S("P8", 1, 2), S("D16", 0.5, 0.25), 9]),
]

# Pointer cases: C fills or reads a struct through a pointer to a cbuf.
OUT_CASES = [
    ("fill_m16", "M16", "out->t = -5; out->f = 0.5f; out->n = -77;"),
    ("fill_d16", "D16", "out->x = 3.25; out->y = -0.125;"),
]


def layout(struct):
    off, align, offs = 0, 1, []
    for name, ty in STRUCTS[struct]:
        size = SIZES[ty]
        off = (off + size - 1) // size * size
        offs.append((name, ty, off))
        off += size
        align = max(align, size)
    return offs, (off + align - 1) // align * align


def is_struct(ty):
    return ty in STRUCTS


def by_value(case):
    _, params, ret, _, _ = case
    return is_struct(ret) or any(is_struct(t) for _, t in params)


def c_type(ty):
    return ty if is_struct(ty) else C_SCALAR[ty]


def c_lit(v, ty):
    if isinstance(v, tuple):
        name, vals = v
        fields = STRUCTS[name]
        return f"({name}){{" + ", ".join(c_lit(x, t) for x, (_, t) in zip(vals, fields)) + "}"
    if isinstance(v, bool):
        return "1" if v else "0"
    if ty == "i64" and v < -(2 ** 62):
        return f"({v + 1}LL - 1)"
    if ty in ("u64", "u32"):
        return f"{v}ULL"
    if ty == "f32":
        return f"{v!r}f"
    if ty == "f64":
        return repr(float(v))
    return f"{v}LL" if ty == "i64" else str(v)


def lm_lit(v, ty):
    if isinstance(v, tuple):
        name, vals = v
        fields = STRUCTS[name]
        return f"{name}(" + ", ".join(f"{f}: {lm_lit(x, t)}" for x, (f, t) in zip(vals, fields)) + ")"
    if isinstance(v, bool):
        return "true" if v else "false"
    if ty in ("f32", "f64"):
        return repr(float(v))
    return str(v)


def struct_decls_c():
    out = []
    for name, fields in STRUCTS.items():
        out.append("typedef struct { " + " ".join(f"{C_SCALAR[t]} {f};" for f, t in fields)
                   + f" }} {name};")
    return "\n".join(out)


def c_library():
    lines = ["#include <stdint.h>", "#ifdef _WIN32", "#define X __declspec(dllexport)",
             "#else", "#define X __attribute__((visibility(\"default\")))", "#endif",
             struct_decls_c()]
    for name, params, ret, body, _ in CASES:
        ps = ", ".join(f"{c_type(t)} {p}" for p, t in params)
        lines.append(f"X {c_type(ret)} {name}({ps}) {{ {body} }}")
    for name, st, body in OUT_CASES:
        lines.append(f"X void {name}({st} *out) {{ {body} }}")
    return "\n".join(lines) + "\n"


def c_print(expr, ty):
    if ty in ("f32", "f64"):
        return f'printf("%.17g\\n", (double)({expr}));'
    if ty.startswith("u") or ty == "bool":
        return f'printf("%llu\\n", (unsigned long long)({expr}));'
    return f'printf("%lld\\n", (long long)({expr}));'


def c_driver(cases):
    lines = ["#include <stdio.h>", "#include <stdint.h>", struct_decls_c()]
    for name, params, ret, _, _ in cases:
        ps = ", ".join(c_type(t) for _, t in params)
        lines.append(f"{c_type(ret)} {name}({ps});")
    for name, st, _ in OUT_CASES:
        lines.append(f"void {name}({st} *out);")
    lines.append("int main(void) {")
    for name, params, ret, _, args in cases:
        call = f"{name}(" + ", ".join(c_lit(a, t) for a, (_, t) in zip(args, params)) + ")"
        if is_struct(ret):
            lines.append(f"  {{ {ret} r = {call};")
            for f, t in STRUCTS[ret]:
                lines.append("    " + c_print(f"r.{f}", t))
            lines.append("  }")
        else:
            lines.append("  " + c_print(call, ret))
    if cases is CASES or not any(by_value(c) for c in cases):
        for name, st, _ in OUT_CASES:
            lines.append(f"  {{ {st} r = {{0}}; {name}(&r);")
            for f, t in STRUCTS[st]:
                lines.append("    " + c_print(f"r.{f}", t))
            lines.append("  }")
    lines.append("  return 0;\n}")
    return "\n".join(lines) + "\n"


def lm_program(lib, cases, mutate=None, with_out=True):
    lines = []
    for name, fields in STRUCTS.items():
        lines.append(f"repr(C) struct {name}:")
        lines += [f"    {f}: {t}" for f, t in fields]
    lines.append(f'extern "C" from "{lib}":')
    for name, params, ret, _, _ in cases:
        ps = []
        for i, (p, t) in enumerate(params):
            if mutate and mutate[0] == name and mutate[1] == i:
                t = mutate[2]
            ps.append(f"{p}: {t}")
        lines.append(f"    fn {name}({', '.join(ps)}) -> {ret}")
    if with_out:
        for name, st, _ in OUT_CASES:
            lines.append(f"    fn {name}(out: *{st})")
    lines.append("fn main():")
    for k, (name, params, ret, _, args) in enumerate(cases):
        call = f"{name}(" + ", ".join(lm_lit(a, t) for a, (_, t) in zip(args, params)) + ")"
        if is_struct(ret):
            lines.append(f"    let r{k} = {call}")
            lines += [f"    print(r{k}.{f})" for f, _ in STRUCTS[ret]]
        elif ret == "bool":
            lines.append(f"    print(1 if {call} else 0)")
        else:
            lines.append(f"    print({call})")
    if with_out:
        getter = {"i8": "i8", "f32": "f32", "i64": "i64", "f64": "f64"}
        for k, (name, st, _) in enumerate(OUT_CASES):
            offs, size = layout(st)
            lines.append(f"    let b{k} = cffi.cbuf({size})")
            lines.append(f"    {name}(b{k})")
            lines += [f"    print(cffi.get_{getter[t]}(b{k}, {o}))" for _, t, o in offs]
    return "\n".join(lines) + "\n"


def values(text):
    out = []
    for tok in text.split():
        try:
            out.append(int(tok))
        except ValueError:
            try:
                out.append(float(tok))
            except ValueError:
                out.append(tok)
    return out


def labels(cases, with_out=True):
    out = []
    for name, _, ret, _, _ in cases:
        out += [f"{name}().{f}" for f, _ in STRUCTS[ret]] if is_struct(ret) else [f"{name}()"]
    if with_out:
        for name, st, _ in OUT_CASES:
            out += [f"{name}(&out).{f}" for f, _ in STRUCTS[st]]
    return out


def compare(where, got, want, labs, failures):
    if got == want:
        return True
    n = 0
    for i, lab in enumerate(labs):
        g = got[i] if i < len(got) else "<missing>"
        w = want[i] if i < len(want) else "<missing>"
        if g != w:
            failures.append(f"{where}: {lab} = {g}, C says {w}")
            n += 1
    if len(got) != len(want):
        failures.append(f"{where}: {len(got)} values, expected {len(want)}")
    return n == 0 and len(got) == len(want)


# The ASM backend builds Windows programs only.
NATIVE = ("llvm", "asm") if os.name == "nt" else ("llvm",)


class Host:
    def __init__(self, lumen, tmp, cc):
        self.lumen, self.tmp, self.cc = lumen, tmp, cc
        self.base = {k: v for k, v in os.environ.items()
                     if k not in ("LUMEN_VM", "LUMEN_VM_STRICT", "LUMEN_RUN_NATIVE", "LUMEN_NO_OPT")}

    def build_lib(self):
        src = self.tmp / "callabi.c"
        src.write_text(c_library())
        lib = self.tmp / ("callabi.dll" if os.name == "nt" else "libcallabi.so")
        flags = ["-shared", "-O2"] + ([] if os.name == "nt" else ["-fPIC"])
        rc, _, se = run([self.cc, *flags, str(src), "-o", str(lib)])
        if rc:
            raise SystemExit(f"FAIL: C library build failed: {se.strip()[:400]}")
        return lib

    def c_values(self, lib, cases, tag):
        src = self.tmp / f"driver_{tag}.c"
        src.write_text(c_driver(cases))
        exe = self.tmp / f"driver_{tag}{EXE}"
        extra = [] if os.name == "nt" else [f"-Wl,-rpath,{self.tmp}"]
        rc, _, se = run([self.cc, "-O2", str(src), str(lib), "-o", str(exe), *extra])
        if rc:
            raise SystemExit(f"FAIL: C driver build failed: {se.strip()[:400]}")
        rc, so, se = run([str(exe)])
        if rc:
            raise SystemExit(f"FAIL: C driver exited {rc}: {se.strip()[:400]}")
        return values(so)

    def engine_cmds(self, lm, engines, failures, skips):
        cmds = {}
        if "vm" in engines:
            cmds["vm"] = ([str(self.lumen), "run", "--vm", str(lm)],
                          {"LUMEN_VM_STRICT": "1", "LUMEN_RUN_NATIVE": "0"})
        if "interp" in engines:
            cmds["interp"] = ([str(self.lumen), "run", "--interp", str(lm)], {"LUMEN_RUN_NATIVE": "0"})
        for backend in NATIVE:
            if backend not in engines:
                continue
            out = lm.with_name(f"{lm.stem}_{backend}{EXE}")
            if out.exists():
                out.unlink()
            rc, so, se = run([str(self.lumen), "build", "--backend", backend, str(lm), "-o", str(out)],
                             self.base)
            if rc:
                if backend == "llvm" and not tool(["clang"]):
                    skips.append(f"{lm.stem} llvm: clang not on PATH")
                    continue
                failures.append(f"{lm.stem} {backend}: build failed: {(se or so).strip()[:300]}")
                continue
            cmds[backend] = ([str(out)], {})
        return cmds

    def run_engine(self, cmd, extra):
        rc, so, se = run(cmd, dict(self.base, **extra))
        return rc, so, se


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("--mutate", help="CASE.PARAM_INDEX=TYPE: declare one parameter wrongly")
    args = ap.parse_args(argv)
    cc = tool([os.environ.get("CC"), "gcc", "clang", "cc"])
    if not cc:
        print("SKIP: no C compiler (set CC or install gcc/clang)")
        return 0
    lumen = lumen_bin()
    if not lumen.exists():
        print(f"FAIL: compiler not found at {lumen}")
        return 1
    mutate = None
    if args.mutate:
        lhs, ty = args.mutate.split("=")
        name, idx = lhs.split(".")
        mutate = (name, int(idx), ty)
    failures, skips = [], []
    with tempfile.TemporaryDirectory(prefix="lumen-callabi-") as d:
        tmp = Path(d)
        host = Host(lumen, tmp, cc)
        lib = host.build_lib()
        lib_path = lib.as_posix()
        scalar = [c for c in CASES if not by_value(c)]
        struct = [c for c in CASES if by_value(c)]
        checks = 0
        # Scalars and pointers: every hosted engine.
        want = host.c_values(lib, scalar, "scalar")
        lm = tmp / "scalar.lm"
        lm.write_text(lm_program(lib_path, scalar, mutate))
        for eng, (cmd, extra) in host.engine_cmds(lm, ("vm", "interp", *NATIVE),
                                                 failures, skips).items():
            rc, so, se = host.run_engine(cmd, extra)
            if rc:
                failures.append(f"scalar {eng}: exit {rc}: {(se or so).strip()[:300]}")
                continue
            if compare(f"scalar {eng}", values(so), want, labels(scalar), failures):
                checks += 1
        # By-value structs: native engines must match C.
        want_s = host.c_values(lib, struct, "struct")
        lm_s = tmp / "struct.lm"
        lm_s.write_text(lm_program(lib_path, struct, mutate, with_out=False))
        for eng, (cmd, extra) in host.engine_cmds(lm_s, NATIVE, failures, skips).items():
            rc, so, se = host.run_engine(cmd, extra)
            if rc:
                failures.append(f"struct {eng}: exit {rc}: {(se or so).strip()[:300]}")
                continue
            if compare(f"struct {eng}", values(so), want_s, labels(struct, with_out=False), failures):
                checks += 1
        # ...and the interpreted engines must refuse them with the documented error.
        for eng, (cmd, extra) in host.engine_cmds(lm_s, ("vm", "interp"), failures, skips).items():
            rc, so, se = host.run_engine(cmd, extra)
            if rc == 0 or "by-value struct" not in (se + so):
                failures.append(f"struct {eng}: expected the by-value struct error, got exit {rc}: "
                                f"{(se or so).strip()[:200]}")
            else:
                checks += 1
        # A field read straight off a by-value struct call has no variable to
        # carry the type; native builds must say how to fix it.
        lm_f = tmp / "field_on_call.lm"
        lm_f.write_text(lm_program(lib_path, struct[:1], with_out=False).replace(
            "    let r0 = mk_p8(5, 7)\n    print(r0.a)\n    print(r0.b)\n", "    print(mk_p8(5, 7).a)\n"))
        for backend in NATIVE:
            rc, so, se = run([str(lumen), "build", "--backend", backend, str(lm_f),
                              "-o", str(tmp / f"field_on_call_{backend}{EXE}")], host.base)
            msg = se + so
            if rc and "bind it first" in msg and re.search(r"^\s*\d+ \|", msg, re.M):
                checks += 1
            elif not (backend == "llvm" and not tool(["clang"])):
                failures.append(f"field on call {backend}: expected the bind-first error, got "
                                f"exit {rc}: {msg.strip()[:200]}")
        # The oracle must notice a wrong declaration.
        if not mutate:
            lm_m = tmp / "mutated.lm"
            lm_m.write_text(lm_program(lib_path, scalar, ("mixed", 1, "f64")))
            caught = None
            for eng, (cmd, extra) in host.engine_cmds(lm_m, NATIVE, [], []).items():
                rc, so, se = host.run_engine(cmd, extra)
                caught = rc != 0 or values(so) != want
                break
            if caught is None:
                skips.append("mutation: no native engine built the mutated program")
            elif not caught:
                failures.append("mutation: mixed(b: f64) for a C float parameter went unnoticed")
            else:
                checks += 1
    for s in skips:
        print(f"SKIP: {s}")
    for f in failures:
        print(f"FAIL: {f}")
    print(f"{len(scalar)} scalar + {len(OUT_CASES)} pointer cases, {len(struct)} by-value cases; "
          f"{checks} engine checks agreed with C")
    if failures:
        print(f"RESULT: FAIL ({len(failures)} mismatches)")
        return 1
    print("RESULT: PASS")
    return 0


if __name__ == "__main__":
    sys.exit(main())
