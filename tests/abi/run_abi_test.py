#!/usr/bin/env python3
"""External C ABI v2 test for Lumen.

For both native backends this script:

* builds a DLL and checks the export table is exactly the declared functions
  plus the documented helpers;
* links the same C fixture against the import library and runs it (layout,
  strings, handles, and status codes);
* builds a static library, links the same fixture against it, and runs it;
* builds a relocatable object and checks the export wrapper is present.

The generated header's `_Static_assert` layout checks must compile, so a layout
mismatch fails the C build rather than silently corrupting memory.
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
COMPILER = ROOT / "compiler" / "target" / "debug" / "lumen.exe"
HERE = Path(__file__).resolve().parent
LIB = HERE / "structlib.lm"
CONSUMER = HERE / "consumer.c"

EXPORTED_FNS = {
    "vec_len2",
    "vec_scale",
    "rect_area",
    "rect_tag",
    "mmio_step",
    "add_i8",
    "add_u32",
    "str_len",
    "greet",
    "divide",
    "counter_new",
    "counter_add",
    "counter_release",
}
HELPERS = {
    "lumen_string_free",
    "lumen_handle_release",
    "lumen_last_error",
    "lumen_set_allocator",
    "lumen_thread_attach",
    "lumen_thread_detach",
}
EXPECTED_OUTPUT = [
    "layout Vec2=16/8 Rect=48/8 tag=32 id=40",
    "abi: PASS",
]


def run(cmd, cwd=None):
    return subprocess.run(
        [str(c) for c in cmd],
        cwd=str(cwd) if cwd else None,
        text=True,
        capture_output=True,
    )


def require(ok, message):
    if not ok:
        print(f"FAIL: {message}", file=sys.stderr)
        raise SystemExit(1)


def exported_names(dll: Path) -> set[str]:
    out = run(["objdump", "-p", dll])
    require(out.returncode == 0, f"objdump failed:\n{out.stderr}")
    names = set()
    in_table = False
    for line in out.stdout.splitlines():
        if "Ordinal/Name Pointer" in line:
            in_table = True
            continue
        if in_table:
            if not line.strip():
                break
            if line.lstrip().startswith("["):
                parts = line.split()
                if parts:
                    names.add(parts[-1])
    return names


def main() -> int:
    if os.name != "nt":
        print("SKIP: the ABI test requires Windows")
        return 0
    if not COMPILER.exists():
        print(f"FAIL: compiler not found at {COMPILER}", file=sys.stderr)
        return 1
    if shutil.which("gcc") is None or shutil.which("objdump") is None:
        print("FAIL: gcc and objdump must be on PATH", file=sys.stderr)
        return 1

    with tempfile.TemporaryDirectory(prefix="lumen_abi_") as td:
        base = Path(td)
        for backend in ("asm", "llvm"):
            outdir = base / backend
            outdir.mkdir()
            dll = outdir / "structlib.dll"
            build = run(
                [
                    COMPILER,
                    "build",
                    LIB,
                    "--kind",
                    "cdylib",
                    "--backend",
                    backend,
                    "-o",
                    dll,
                    "--repro",
                ]
            )
            require(
                build.returncode == 0,
                f"{backend}: DLL build failed:\n{build.stdout}\n{build.stderr}",
            )
            report = outdir / "structlib.dll.build.json"
            require(report.exists(), f"{backend}: --repro did not write a build report")
            import json

            meta = json.loads(report.read_text(encoding="utf-8"))
            require(meta.get("schema") == 1, f"{backend}: bad report schema")
            require(
                meta.get("target") == "x86_64-pc-windows-gnu",
                f"{backend}: report target mismatch",
            )
            require(meta.get("source_sha256"), f"{backend}: report has no source hash")
            require(
                any(p.get("clang") for p in [meta.get("toolchain", {})]),
                f"{backend}: report has no toolchain version",
            )
            first_bytes = dll.read_bytes()
            rebuild = run(
                [
                    COMPILER,
                    "build",
                    LIB,
                    "--kind",
                    "cdylib",
                    "--backend",
                    backend,
                    "-o",
                    dll,
                    "--repro",
                ]
            )
            require(rebuild.returncode == 0, f"{backend}: rebuild failed")
            require(
                first_bytes == dll.read_bytes(),
                f"{backend}: DLL rebuild is not byte-identical",
            )
            for f in ("structlib.h", "structlib.dll.a"):
                require((outdir / f).exists(), f"{backend}: missing {f}")

            header = (outdir / "structlib.h").read_text(encoding="utf-8")
            require("volatile uint32_t status;" in header, f"{backend}: volatile field missing from header")
            require("lumen_set_allocator" in header, f"{backend}: allocator API missing from header")
            if backend == "llvm":
                ir = (outdir / "structlib.ll").read_text(encoding="utf-8")
                require("load volatile i32" in ir, "llvm: volatile load not emitted")
                require("store volatile i32" in ir, "llvm: volatile store not emitted")
            else:
                asm = (outdir / "structlib.s").read_text(encoding="utf-8")
                require("volatile MMIO load" in asm, "asm: volatile load marker missing")
                require("volatile MMIO store" in asm, "asm: volatile store marker missing")

            names = exported_names(dll)
            expected = EXPORTED_FNS | HELPERS
            require(
                names == expected,
                f"{backend}: exports are {sorted(names)}, expected {sorted(expected)}",
            )
            require(
                not any(n.startswith("lm_") for n in names),
                f"{backend}: internal lm_* symbol leaked",
            )
            require("main" not in names, f"{backend}: DLL exports an entry point")

            shutil.copy(CONSUMER, outdir / "consumer.c")
            cc = run(
                [
                    "gcc",
                    "consumer.c",
                    "-I.",
                    "structlib.dll.a",
                    "-o",
                    "consumer.exe",
                ],
                cwd=outdir,
            )
            require(
                cc.returncode == 0,
                f"{backend}: DLL consumer build failed:\n{cc.stdout}\n{cc.stderr}",
            )
            ran = run([outdir / "consumer.exe"], cwd=outdir)
            require(
                ran.returncode == 0,
                f"{backend}: DLL consumer failed ({ran.returncode}):\n{ran.stdout}\n{ran.stderr}",
            )
            require(
                ran.stdout.splitlines() == EXPECTED_OUTPUT,
                f"{backend}: DLL consumer output mismatch:\n{ran.stdout}\n{ran.stderr}",
            )
            # Deterministic allocation behavior: the same consumer binary must
            # report identical allocator counters on a second run.
            stats_env = dict(os.environ, LUMEN_ABI_STATS="1")
            stats1 = subprocess.run(
                [str(outdir / "consumer.exe")], cwd=str(outdir), text=True,
                capture_output=True, env=stats_env,
            )
            stats2 = subprocess.run(
                [str(outdir / "consumer.exe")], cwd=str(outdir), text=True,
                capture_output=True, env=stats_env,
            )
            require(stats1.returncode == 0, f"{backend}: stats run failed:\n{stats1.stderr}")
            line1 = [l for l in stats1.stdout.splitlines() if l.startswith("allocator:")]
            line2 = [l for l in stats2.stdout.splitlines() if l.startswith("allocator:")]
            require(len(line1) == 1 and line1 == line2,
                    f"{backend}: allocator counters are not deterministic: {line1} vs {line2}")
            print(f"PASS: {backend} DLL ABI v2 + C consumer ({line1[0]})")

            # Static library: header + archive, linked into the same C program.
            static = outdir / "structlib.a"
            build = run(
                [
                    COMPILER,
                    "build",
                    LIB,
                    "--kind",
                    "staticlib",
                    "--backend",
                    backend,
                    "-o",
                    static,
                ]
            )
            require(
                build.returncode == 0,
                f"{backend}: staticlib build failed:\n{build.stdout}\n{build.stderr}",
            )
            require(static.exists(), f"{backend}: static archive missing")
            require(
                (outdir / "structlib.h").exists(),
                f"{backend}: staticlib header missing",
            )
            cc = run(
                [
                    "gcc",
                    "consumer.c",
                    "-I.",
                    static,
                    "-o",
                    "static_consumer.exe",
                    "-lws2_32",
                    "-lwinhttp",
                    "-lm",
                ],
                cwd=outdir,
            )
            require(
                cc.returncode == 0,
                f"{backend}: static consumer build failed:\n{cc.stdout}\n{cc.stderr}",
            )
            ran = run([outdir / "static_consumer.exe"], cwd=outdir)
            require(
                ran.returncode == 0,
                f"{backend}: static consumer failed ({ran.returncode}):\n{ran.stdout}\n{ran.stderr}",
            )
            require(
                ran.stdout.splitlines() == EXPECTED_OUTPUT,
                f"{backend}: static consumer output mismatch:\n{ran.stdout}\n{ran.stderr}",
            )
            print(f"PASS: {backend} static library + C consumer (host allocator)")

            # Relocatable object output (library mode: no main).
            obj = outdir / "structlib.o"
            build = run(
                [
                    COMPILER,
                    "build",
                    LIB,
                    "--kind",
                    "obj",
                    "--backend",
                    backend,
                    "-o",
                    obj,
                ]
            )
            require(
                build.returncode == 0,
                f"{backend}: object build failed:\n{build.stdout}\n{build.stderr}",
            )
            require(obj.exists(), f"{backend}: object missing")
            syms = run(["objdump", "-t", obj])
            require(
                syms.returncode == 0 and "lumen_export_greet" in syms.stdout,
                f"{backend}: object is missing the greet export wrapper",
            )
            require(
                "lm_main" not in syms.stdout and "lumen_user_main" not in syms.stdout,
                f"{backend}: library object contains an executable entry point",
            )
            print(f"PASS: {backend} relocatable object")

    # repr(C) structs may be exported by value (ABI v3); the integration test
    # exported_repr_c_struct_parameters_arrive_by_value_from_c calls them from C.
    # Negative: raw pointers require the unsafe marker.
    with tempfile.TemporaryDirectory(prefix="lumen_abi_bad_") as td:
        bad = Path(td) / "bad.lm"
        bad.write_text(
            "repr(C) struct S:\n    x: i64\n\nexport fn f(s: S) -> i64:\n    return s.x\n",
            encoding="utf-8",
        )
        res = run([COMPILER, "build", bad, "--kind", "cdylib", "-o", Path(td) / "b.dll"])
        require(res.returncode == 0, "repr(C) by-value parameter failed to compile:\n" + res.stderr)

        bad.write_text(
            "export fn f(p: ptr) -> i64:\n    return 0\n", encoding="utf-8"
        )
        res = run([COMPILER, "build", bad, "--kind", "cdylib", "-o", Path(td) / "b.dll"])
        require(res.returncode != 0, "raw pointer export without unsafe compiled")
        require(
            "unsafe" in (res.stdout + res.stderr),
            "missing unsafe-pointer diagnostic",
        )

    print("PASS: ABI v2 test")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
