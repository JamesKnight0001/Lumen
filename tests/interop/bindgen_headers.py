#!/usr/bin/env python3
"""`lumen bindgen` on real headers: the bindings compile, lay out and call like C.

The sample header (bindgen_sample.h) holds the declaration shapes that broke
bindgen on zlib, sqlite3 and curl: opaque handles, enum types, nested and
unnamed records, reserved names, NULL text and unsupported types. Its bindings
must print the same values on every engine. For each header, every generated
record must have the size and alignment that C reports, and every function
that is left out must be listed with a reason.

zlib, sqlite3 and curl run when the C compiler finds their headers, and
report SKIP otherwise.
"""
from __future__ import annotations

import os
import re
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from call_abi import Host  # noqa: E402
from layout import lumen_bin, run, tool  # noqa: E402

NATIVE_AND_HOSTED = ("vm", "interp", "llvm", "asm")

SAMPLE_MAIN = '''
import cffi

fn main():
    print(BS_VERSION, BS_LIMIT, BS_BLUE, BS_MODE_WRITE)
    let slot = cffi.cbuf(8)
    print(bs_open("ctx é", slot), bs_open(nil, slot))
    let ctx = cffi.get_i64(slot, 0)
    print(bs_name(ctx), bs_mode_of(ctx), bs_mode_of(nil))
    bs_close(ctx)
    print(bs_next_color(BS_RED), bs_next_color(BS_GREEN))
    print(bs_text_len(nil), bs_text_len("four"))
    print(bs_find("haystack", "st"), bs_find("haystack", "zz"))
    let ev = cffi.cbuf(sizeof(bs_event))
    bs_event_fill(ev)
    print(bs_event_sum(ev), cffi.get_i32(ev, offsetof(bs_event, type_)), cffi.get_i16(ev, offsetof(bs_event, at) + 2))
    print(bs_copy(1, 2, 3))
    print(bs_pick(0) == 0, bs_pick(1) != 0)
    let cb = cffi.callback(add_index, "i32(ptr,i32)")
    print(bs_each(4, cb, nil), bs_each(0, nil, nil))

fn add_index(user, value):
    return value * 10
'''
SAMPLE_WANT = """1.2.3 64 6 -2
0 -1
ctx é 1 -2
5 6
-1 4
stack nil
4336 1 20
123
true true
60 0
"""
# C type names and text results, declared by hand on the same library.
ALIAS_PROGRAM = '''
extern "C" from "@LIB@":
    fn bs_neg(x: c_int) -> c_int
    fn bs_neg_long(x: c_long) -> c_long
    fn bs_top(x: c_uchar) -> c_uchar
    fn bs_neg_char(x: c_schar) -> c_schar
    fn bs_half(x: c_double) -> c_double
    fn bs_halff(x: c_float) -> c_float
    fn bs_size(x: size_t) -> size_t
    fn bs_find(text: str, needle: str) -> str
    fn bs_bad_utf8() -> str?

fn main():
    print(bs_neg(5), bs_neg_long(7), bs_top(1), bs_neg_char(3))
    print(bs_half(5.0), bs_halff(0.5), bs_size(41))
    print(bs_find("héllo", "l"))
    try:
        print(bs_find("a", "z"))
    catch e:
        print("NULL is an error for str:", str(e).contains("bs_find returned NULL for str"))
    try:
        print(bs_bad_utf8())
    catch e:
        print("bad text is an error:", str(e).contains("bs_bad_utf8 returned invalid UTF-8"))
'''
ALIAS_WANT = """-5 -7 129 -3
2.5 0.25 42
llo
NULL is an error for str: true
bad text is an error: true
"""
SAMPLE_SKIPPED = {
    "bs_long_double": "long_double",
    "import": "keyword",
    "bs_inline": "static inline",
    "struct bs_wire": "#pragma pack",
    "struct bs_message": "bs_wire",
}

# header, DLL on Windows, soname elsewhere, program, expected output
REAL = [
    ("zlib.h", "zlib1.dll", "libz.so.1", '''
import cffi

fn main():
    print(zlibVersion() == ZLIB_VERSION)
    let text = "lumen lumen lumen lumen lumen lumen"
    let src = cffi.cbuf(len(text))
    for i in 0..len(text):
        cffi.set_i8(src, i, ord(text[i]))
    print(crc32(0, src, len(text)))
    let out = cffi.cbuf(256)
    let n = cffi.cbuf(8)
    cffi.set_i64(n, 0, 256)
    print(compress(out, n, src, len(text)) == Z_OK, cffi.get_i32(n, 0) < len(text))
    let back = cffi.cbuf(64)
    let m = cffi.cbuf(8)
    cffi.set_i64(m, 0, 64)
    print(uncompress(back, m, out, cffi.get_i32(n, 0)), cffi.get_i32(m, 0))
    print(zError(Z_DATA_ERROR))
''', "true\n1241940082\ntrue true\n0 35\ndata error\n"),
    ("sqlite3.h", "libsqlite3-0.dll", "libsqlite3.so.0", '''
import cffi

fn main():
    print(sqlite3_libversion() == SQLITE_VERSION)
    let slot = cffi.cbuf(8)
    print(sqlite3_open_v2(":memory:", slot, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE, nil))
    let db = cffi.get_i64(slot, 0)
    print(sqlite3_exec(db, "create table t(a, b); insert into t values (20, 'é'), (22, 'x')", nil, nil, nil))
    print(sqlite3_prepare_v2(db, "select sum(a), min(b) from t", -1, slot, nil))
    let q = cffi.get_i64(slot, 0)
    print(sqlite3_step(q) == SQLITE_ROW, sqlite3_column_int(q, 0), sqlite3_column_name(q, 0))
    print(sqlite3_finalize(q))
    print(sqlite3_exec(db, "nonsense", nil, nil, nil) == SQLITE_ERROR, sqlite3_errmsg(db))
    print(sqlite3_close(db))
''', 'true\n0\n0\n0\ntrue 42 sum(a)\n0\ntrue near "nonsense": syntax error\n0\n'),
    ("curl/curl.h", "libcurl-4.dll", "libcurl.so.4", '''
fn main():
    let h = curl_easy_init()
    print(h != 0)
    print(curl_easy_strerror(CURLE_OK))
    print(curl_easy_strerror(CURLE_URL_MALFORMAT) != nil)
    curl_easy_cleanup(h)
''', "true\nNo error\ntrue\n"),
]


def find_header(cc, name, tmp):
    """The path the C compiler resolves `#include <name>` to, or None."""
    probe = tmp / "find.c"
    probe.write_text(f"#include <{name}>\n")
    rc, out, _ = run([cc, "-M", str(probe)])
    if rc:
        return None
    for word in out.replace("\\\n", " ").replace("\\ ", "\0").split():
        path = word.replace("\0", " ").replace("\\", "/")
        if path.endswith("/" + name):
            return Path(path)
    return None


def records(bindings):
    return re.findall(r"^repr\(C[^)]*\) (?:struct|union) (\w+):", bindings, re.M)


def check_layout(host, tmp, label, header, bindings, failures):
    """Every generated record has C's sizeof and alignof."""
    names = records(bindings)
    # Names bindgen made for unnamed members do not exist in C.
    text = Path(header).read_text(encoding="utf-8", errors="replace")
    for inc in re.findall(r'#\s*include\s*"([^"]+)"', text):
        p = Path(header).parent / inc
        text += p.read_text(encoding="utf-8", errors="replace") if p.exists() else ""
    tags, plain, made = [], [], []
    for n in names:
        kind = re.search(rf"\b(struct|union)\s+{n}\b\s*\{{", text)
        if kind:
            tags.append((n, f"{kind[1]} {n}"))
        elif re.search(rf"\}}[^;{{}}]*\b{n}\b[^;{{}}]*;", text):
            plain.append((n, n))
        else:
            made.append(n)
    known = tags + plain
    if not known:
        return 0
    src = tmp / f"size_{label}.c"
    body = "".join(f'  printf("%d %d\\n", (int)sizeof({c}), (int)_Alignof({c}));\n' for _, c in known)
    src.write_text(f'#include <stdio.h>\n#include "{Path(header).as_posix()}"\nint main(void) {{\n{body}  return 0;\n}}\n')
    exe = tmp / f"size_{label}.exe"
    rc, _, err = run([host.cc, str(src), "-o", str(exe)])
    if rc:
        failures.append(f"{label}: C size probe failed: {err.strip()[:300]}")
        return 0
    want = run([str(exe)])[1].split("\n")
    lm = tmp / f"size_{label}.lm"
    lines = "".join(f"    print(sizeof({n}), alignof({n}))\n" for n, _ in known)
    lm.write_text(f"{bindings}\nfn main():\n{lines}", encoding="utf-8")
    rc, out, err = run([str(host.lumen), "run", str(lm)])
    if rc:
        failures.append(f"{label}: size program failed: {err.strip()[:300]}")
        return 0
    bad = [f"{n}: Lumen {g}, C {w}" for (n, _), g, w in zip(known, out.split("\n"), want) if g != w]
    failures.extend(f"{label} layout {b}" for b in bad)
    return len(known)


def bind(host, header, lib, out, includes, failures):
    cmd = [str(host.lumen), "bindgen", str(header), "-o", str(out), "--lib", lib]
    for inc in includes:
        cmd += ["-I", str(inc)]
    rc, so, se = run(cmd)
    if rc:
        failures.append(f"{Path(header).name}: bindgen failed: {(se or so).strip()[:300]}")
        return None
    text = out.read_text(encoding="utf-8")
    rc, so, se = run([str(host.lumen), "check", str(out)])
    if rc:
        failures.append(f"{Path(header).name}: bindings do not compile: {(se or so).strip()[:300]}")
        return None
    return text


def run_everywhere(host, tmp, label, program, want, failures, skips):
    lm = tmp / f"{label}.lm"
    lm.write_text(program, encoding="utf-8")
    passed = 0
    for eng, (cmd, extra) in host.engine_cmds(lm, NATIVE_AND_HOSTED, failures, skips).items():
        rc, so, se = host.run_engine(cmd, extra)
        if rc or so != want:
            failures.append(f"{label} {eng}: exit {rc}, got {so!r}, want {want!r} {se.strip()[:300]}")
        else:
            passed += 1
    return passed


def main():
    cc = tool([os.environ.get("CC"), "gcc", "clang", "cc"])
    if not cc:
        print("SKIP: no C compiler (set CC or install gcc/clang)")
        return 0
    if not tool(["clang"]) and not os.environ.get("LUMEN_CLANG"):
        print("NOTE: clang is not on PATH; bindgen uses the copy it finds or its own parser")
    lumen = lumen_bin()
    failures, skips = [], []
    with tempfile.TemporaryDirectory(prefix="lumen-bindgen-") as d:
        tmp = Path(d)
        host = Host(lumen, tmp, cc)
        lib = tmp / ("bs.dll" if os.name == "nt" else "libbs.so")
        flags = ["-shared", "-O2"] + ([] if os.name == "nt" else ["-fPIC"])
        rc, _, se = run([cc, *flags, str(HERE / "bindgen_sample.c"), "-o", str(lib)])
        if rc:
            print(f"FAIL: sample library build failed: {se.strip()[:400]}")
            return 1
        n = run_everywhere(host, tmp, "aliases", ALIAS_PROGRAM.replace("@LIB@", lib.as_posix()),
                           ALIAS_WANT, failures, skips)
        print(f"  C type names and text results: {n} engines")
        text = bind(host, HERE / "bindgen_sample.h", lib.as_posix(), tmp / "sample_b.lm", [], failures)
        if text:
            n = run_everywhere(host, tmp, "sample", text + SAMPLE_MAIN, SAMPLE_WANT, failures, skips)
            sizes = check_layout(host, tmp, "sample", HERE / "bindgen_sample.h", text, failures)
            for name, why in SAMPLE_SKIPPED.items():
                if not re.search(rf"^#   {re.escape(name)}: .*{re.escape(why)}", text, re.M):
                    failures.append(f"sample: '{name}' is not reported as left out because of {why!r}")
            print(f"  sample: {n} engines, {sizes} record layouts, {len(SAMPLE_SKIPPED)} reported omissions")
        for name, dll, soname, program, want in REAL:
            label = Path(name).stem
            header = find_header(cc, name, tmp)
            if not header:
                skips.append(f"{name}: not installed")
                continue
            root = header.parent.parent if "/" in name else header.parent
            lib_name = soname
            if os.name == "nt":
                # <prefix>/include/zlib.h ships with <prefix>/bin/zlib1.dll.
                host.base["PATH"] = str(root.parent / "bin") + os.pathsep + os.environ.get("PATH", "")
                lib_name = (root.parent / "bin" / dll).as_posix()
            text = bind(host, header, lib_name, tmp / f"{label}_b.lm", [root], failures)
            if not text:
                continue
            n = run_everywhere(host, tmp, label, text + program, want, failures, skips)
            sizes = check_layout(host, tmp, label, header, text, failures)
            fns = len(re.findall(r"^    fn ", text, re.M))
            left = len(re.findall(r"^#   ", text, re.M))
            print(f"  {name}: {fns} functions, {n} engines, {sizes} record layouts, {left} left out")
    for s in skips:
        print(f"SKIP: {s}")
    for f in failures:
        print(f"FAIL: {f}")
    print(f"RESULT: {'FAIL' if failures else 'PASS'}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
