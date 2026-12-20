#!/usr/bin/env python3
"""
Lumen differential conformance test runner.

For each .lm program, this runs it through BOTH the Tier-0 interpreter
(`lumen run`) and the native backend (`lumen build` + execute the .exe), and
checks THREE things for a "both" case:

  1. interp stdout == native stdout   (the byte-identical backend contract)
  2. interp stdout == EXPECTED stdout  (the output is actually CORRECT, not just
     agreed-upon — two backends could agree on a wrong answer)

Expected outputs are golden files under tests/expected/<name>.txt, captured from
the interpreter and reviewed for correctness. Regenerate them after an
intentional output change with:

    python run_tests.py --update-golden

Usage:
    python run_tests.py
"""

import subprocess
import sys
import os
import re
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
IS_WIN = sys.platform == "win32"
EXE_EXT = ".exe" if IS_WIN else ""
DEFAULT_BIN = os.path.join(ROOT, "compiler", "target", "debug", "lumen" + EXE_EXT)
LUMEN = os.environ.get("LUMEN_TEST_COMPILER", os.environ.get("LUMEN_BIN", DEFAULT_BIN))
EXAMPLES = os.path.join(ROOT, "examples")
EXPECTED_DIR = os.path.join(HERE, "expected")

# (file, mode, expected_stdout)
#   mode "both"       -> run interpreter AND native; require interp == native AND
#                        both == the golden expected output (tests/expected/*.txt)
#   mode "both_llvm"  -> "both" without the hosted assembly backend, for programs
#                        using constructs it does not support (`static`)
#   mode "build"      -> native must build + run with exit 0
#   mode "error_line" -> runtime error must report the given source line (both backends)
#
# The examples are a curated language tour plus the AI/ neural-network showcase;
# together they exercise every language feature. The differential check keeps the
# two backends identical; the golden check keeps the actual values correct.

# Fixed stdin scripts for interactive (`both_stdin`) examples. The same bytes are
# piped to BOTH backends and their stdout must match exactly. input() returns nil
# at end-of-stream, so the program terminates cleanly when the script runs out.
STDIN = {
    "28_calc_repl.lm":
        "3 + 4 * 2\n"
        "(3 + 4) * 2\n"
        "ans * 10\n"
        "let x = 9\n"
        "x * x\n"
        "let y = x + 1\n"
        "y * 2\n"
        "-5 + 2\n"
        "2 * (3 + -4)\n"
        "7 / 2\n"
        "1 / 0\n"
        "bogus +\n"
        "vars\n"
        "\n"
        "quit\n",
}

CASES = [
    # --- language tour (01–15): every feature, each byte-identical + goldened ---
    ("01_hello.lm",        "both",       None),
    ("02_variables.lm",    "both",       None),
    ("03_control_flow.lm", "both",       None),
    ("04_operators.lm",    "both",       None),
    ("05_strings.lm",      "both",       None),
    ("06_lists.lm",        "both",       None),
    ("07_maps.lm",         "both",       None),
    ("08_functions.lm",    "both",       None),
    ("09_structs.lm",      "both",       None),
    ("10_errors.lm",       "both",       None),   # try / catch / raise
    ("11_uncaught.lm",     "error_line", 5),      # uncaught fault reports its line
    ("12_modules.lm",      "both",       None),
    ("13_math.lm",         "both",       None),
    ("14_data.lm",         "both",       None),   # rand / json / time
    ("15_system.lm",       "both",       None),   # os.exec / system / args / exit
    ("16_files.lm",        "both",       None),   # os.mkdir / write / read / listdir / rename / remove / rmdir
    ("17_ffi_float.lm" if IS_WIN else "17_ffi_linux.lm", "both", None),   # FFI: float args/returns via libc/libm/msvcrt
    ("18_cbuf.lm",         "both",       None),   # FFI: C buffers (cffi) for structs/out-params
    ("19_net.lm",         "both",       None),   # net: TCP/UDP loopback (Winsock2)
    ("20_defaults.lm",    "both",       None),   # default function arguments
    ("21_maps.lm",        "both",       None),   # hashed interp map (S6): build/get/remove/iterate
    ("22_numkeys.lm",     "both",       None),   # int/float map keys unify (1 == 1.0), both backends
    ("23_optfix.lm",      "both",       None),   # optimizer fixpoint (S5): nested inline+fold collapses
    ("24_intlist.lm",     "both",       None),   # int-list unboxed read/store fast path (S3)
    ("25_intaccum.lm",    "both",       None),   # int-accumulator register promotion (S10)
    ("26_modpow2.lm",     "both",       None),   # x % 2^k via mask, not divide (S11)
    # --- newer features (40–44): str methods, match, destructuring, enums ---
    ("40_str_methods.lm",  "both",       None),
    ("41_match.lm",        "both",       None),
    ("42_destructure.lm",  "both",       None),
    ("43_enum.lm",         "both",       None),
    ("44_map_items.lm",    "both",       None),
    # --- edge-case goldens from tests/ (previously orphaned, never run) ---
    ("tests/golden_unicode.lm",      "both", None),  # bytes-everywhere string model
    ("tests/golden_int_edges.lm",    "both", None),  # int()/round() saturation edges
    ("tests/golden_tco_recursion.lm","both", None),  # deep recursion / tail calls
    ("tests/g_inf.lm",               "both", None),  # inf printing + int(inf)
    ("tests/g_nan.lm",               "both", None),  # NaN printing + int/round(NaN)
    # --- regression corpus for the P0/P1 fixes ---
    ("tests/regressions/top_dce.lm",         "both", None),
    ("tests/regressions/main_once.lm",       "both", None),
    ("tests/regressions/method_dispatch.lm", "both", None),
    ("tests/regressions/list_and_arena.lm",  "both", None),
    ("tests/regressions/fstr_nested.lm",     "both", None),
    ("tests/regressions/fromdot/main.lm",    "both", None),
    ("tests/regressions/pkgimport/main.lm",  "both", None),
    ("tests/regressions/range_cap.lm",       "both", None),
    ("tests/regressions/ascii_case.lm",      "both", None),
    ("tests/regressions/function_defaults.lm", "both", None),
    ("tests/regressions/nulstr.lm",          "both", None),
    ("tests/regressions/fndupe/main.lm",     "both", None),
    ("tests/regressions/recvfrom_clamp.lm",  "both", None),
    ("tests/regressions/bom.lm",             "both", None),
    ("tests/regressions/raw_calls.lm",       "both", None),
    ("tests/regressions/map_index.lm",       "both", None),
    ("tests/regressions/list_fastpath.lm",   "both", None),
    ("tests/regressions/gc_churn.lm",        "both", None),
    # Pass-3 regressions (P3-01..P3-11). Each failed on the pre-fix tree.
    ("tests/regressions/arena_user_method.lm", "both", None),
    ("tests/regressions/dispatch_unknown_receiver.lm", "both", None),
    ("tests/regressions/dispatch_runtime_tag.lm", "both", None),
    ("tests/regressions/dispatch_defaults_wide.lm", "both", None),
    ("tests/regressions/dispatch_arity_error.lm", "error_line", 16),
    ("tests/regressions/map_on_param.lm",    "both", None),
    ("tests/regressions/filter_on_param.lm", "both", None),
    ("tests/regressions/closure_param_cell.lm", "both", None),
    ("tests/regressions/lambda_block_let.lm", "both", None),
    ("tests/regressions/desugar_branch_kind.lm", "both", None),
    ("tests/regressions/deep_value_gc.lm",   "both", None),
    ("tests/regressions/lambda_name_collision.lm", "both", None),
    ("tests/regressions/typed_float_params.lm", "both", None),
    ("tests/regressions/bitwise_const.lm", "both", None),
    ("tests/regressions/systems_memory.lm", "both", None),
    ("tests/regressions/int64_range.lm",    "both", None),  # i64 range, wrap and saturation on every engine
    ("tests/regressions/ordered_map_deletion.lm", "both", None),
    ("tests/regressions/boxed_nan_keys.lm", "both", None),
    ("tests/regressions/closure_forms.lm", "both", None),
    ("tests/regressions/reference_equality_aliases.lm", "both", None),
    ("tests/regressions/gc_loop_list_lifetime.lm", "both", None),
    ("tests/regressions/vm_try_catch_errors.lm", "both", None),
    ("tests/regressions/static_globals.lm", "both_llvm", None),
    ("tests/regressions/print_args_then_output.lm", "both", None),
    ("tests/regressions/vm_catchable_loop_errors.lm", "both", None),
    ("tests/regressions/field_on_non_struct.lm", "both", None),
    # --- multi-file showcases (kept) ---
    ("project/main.lm",    "both",       None),
    ("relimports/main.lm", "both",       None),   # relative imports (.mod / ..mod)
    ("stocksim/main.lm",   "both",       None),
    ("dodge/replay_fixture.lm", "both", None),
]

def case_path(fname):
    # "tests/..." entries resolve against the repo root (edge-case goldens that
    # live beside this runner); everything else is an examples/ tour file.
    if fname.startswith("tests/"):
        return os.path.join(ROOT, fname)
    return os.path.join(EXAMPLES, fname)

def golden_path(fname):
    return os.path.join(EXPECTED_DIR, fname.replace("/", "__") + ".txt")

def load_expected(fname):
    p = golden_path(fname)
    if not os.path.exists(p):
        return None
    with open(p, newline="") as fh:
        return norm(fh.read())

# Every native build gets its own executable in a per-run directory. One
# shared %TEMP%\lumen_test.exe broke concurrent runs and failed with
# "Permission denied" whenever the previous executable was still locked
# (for example while a virus scanner held it).
_EXE_DIR = tempfile.mkdtemp(prefix="lumen_tests_")
_exe_count = [0]

# Cases whose cost grows quadratically when the collector runs at every safe
# point. Under LUMEN_GC_STRESS / LUMEN_CYCLE_STRESS they run without those
# variables, and their result line says so.
STRESS_VARS = ("LUMEN_GC_STRESS", "LUMEN_CYCLE_STRESS")
STRESS_EXEMPT = {
    "tests/regressions/deep_value_gc.lm":
        "each collection walks the 60000-deep list, so stress mode is quadratic",
}
_drop_env = []


def case_env():
    env = dict(os.environ)
    for k in _drop_env:
        env.pop(k, None)
    return env


def fresh_exe():
    _exe_count[0] += 1
    return os.path.join(_EXE_DIR, f"t{_exe_count[0]}{EXE_EXT}")

def norm(s):
    return s.replace("\r\n", "\n")

def run_interp(path, stdin=None, optimize=True):
    env = case_env()
    if not optimize:
        env["LUMEN_NO_OPT"] = "1"
    r = subprocess.run([LUMEN, "run", path], capture_output=True, text=True,
                       input=stdin, env=env)
    return r.returncode, norm(r.stdout)

def run_interp_err(path, stdin=None):
    r = subprocess.run([LUMEN, "run", path], capture_output=True, text=True, input=stdin,
                       env=case_env())
    return r.returncode, norm(r.stdout), norm(r.stderr)

def run_native(path, stdin=None, backend=None, optimize=True):
    exe = fresh_exe()
    env = case_env()
    if not optimize:
        env["LUMEN_NO_OPT"] = "1"
    cmd = [LUMEN, "build", path, "-o", exe]
    if backend:
        cmd += ["--backend", backend]
    b = subprocess.run(cmd, capture_output=True, text=True, env=env)
    if b.returncode != 0:
        return None, "BUILD FAILED:\n" + b.stderr
    r = subprocess.run([exe], capture_output=True, text=True, input=stdin, env=case_env())
    return r.returncode, norm(r.stdout)

def run_native_err(path, stdin=None, backend=None):
    exe = fresh_exe()
    cmd = [LUMEN, "build", path, "-o", exe]
    if backend:
        cmd += ["--backend", backend]
    b = subprocess.run(cmd, capture_output=True, text=True, env=case_env())
    if b.returncode != 0:
        return None, "BUILD FAILED:\n" + b.stderr, ""
    r = subprocess.run([exe], capture_output=True, text=True, input=stdin, env=case_env())
    return r.returncode, norm(r.stdout), norm(r.stderr)

def main():
    if not os.path.exists(LUMEN):
        print("ERROR: build the compiler first: cd compiler && cargo build")
        sys.exit(2)

    update = "--update-golden" in sys.argv
    if update:
        os.makedirs(EXPECTED_DIR, exist_ok=True)
        n = 0
        for fname, mode, _ in CASES:
            if mode not in ("both", "build"):
                continue
            _, io = run_interp(case_path(fname))
            with open(golden_path(fname), "w", newline="") as fh:
                fh.write(io)
            n += 1
        print(f"updated {n} golden files in {EXPECTED_DIR}")
        return

    passed = 0
    failed = 0
    for fname, mode, expected in CASES:
        path = case_path(fname)
        exempt = STRESS_EXEMPT.get(fname)
        _drop_env[:] = [k for k in STRESS_VARS if exempt and os.environ.get(k)]
        if _drop_env:
            print(f"       note: {fname} runs without {', '.join(_drop_env)}: {exempt}")
        if mode in ("both", "both_llvm"):
            irc, io = run_interp(path)
            nrc, no = run_native(path, backend="llvm")
            if IS_WIN and mode == "both":
                arc, no_asm = run_native(path, backend="asm")
            else:
                arc, no_asm = irc, io
            golden_key = "17_ffi_float.lm" if fname == "17_ffi_linux.lm" else fname
            want = load_expected(golden_key)
            # Fold-equivalence guard (T-A): the optimizer must be
            # semantics-preserving. Same program, optimization disabled, must
            # print the exact same bytes. Catches OPT-1-class fold bugs.
            i0rc, io_noopt = run_interp(path, optimize=False)
            n0rc, no_noopt = run_native(path, backend="llvm", optimize=False)
            llvm_agree = irc == nrc == 0 and io == no
            asm_agree = (irc == arc == 0 and io == no_asm) if IS_WIN else True
            folds_match = i0rc == n0rc == 0 and io == io_noopt == no_noopt
            correct = (want is not None) and (io == want)
            ok = llvm_agree and asm_agree and correct and folds_match
            tag = "PASS" if ok else "FAIL"
            label = "interp == llvm == asm == expected == noopt" if IS_WIN and mode == "both" else "interp == llvm == expected == noopt"
            print(f"[{tag}] {fname}  ({label})")
            if not ok:
                print(f"       exit codes (interp/llvm/asm/interp-noopt/llvm-noopt): {irc}, {nrc}, {arc}, {i0rc}, {n0rc}")
                if not llvm_agree:
                    print(f"       interp: {io!r}")
                    print(f"       llvm:   {no!r}")
                if not asm_agree:
                    print(f"       interp: {io!r}")
                    print(f"       asm:    {no_asm!r}")
                if not folds_match:
                    print(f"       optimized:   {io!r}")
                    print(f"       interp -O0:  {io_noopt!r}")
                    print(f"       native -O0:  {no_noopt!r}")
                if want is None:
                    print(f"       MISSING golden: {golden_path(fname)}")
                    print("       run: python run_tests.py --update-golden")
                elif io != want:
                    print(f"       got:      {io!r}")
                    print(f"       expected: {want!r}")
            passed += ok; failed += (not ok)
        elif mode == "both_stdin":
            stdin = STDIN.get(fname, "")
            _, io = run_interp(path, stdin)
            _, no = run_native(path, stdin)
            ok = (io == no) and not str(no).startswith("BUILD FAILED")
            tag = "PASS" if ok else "FAIL"
            print(f"[{tag}] {fname}  (interp == native, piped stdin)")
            if not ok:
                print(f"       interp: {io!r}")
                print(f"       native: {no!r}")
            passed += ok; failed += (not ok)
        elif mode == "build":
            rc, no = run_native(path)
            ok = (rc == 0) and not str(no).startswith("BUILD FAILED")
            tag = "PASS" if ok else "FAIL"
            print(f"[{tag}] {fname}  (native build + run, exit 0)")
            if not ok:
                print(f"       result: rc={rc} out={no!r}")
            passed += ok; failed += (not ok)
        elif mode == "error_line":
            # expected is the source line the runtime error must report. Verify
            # stdout matches AND both backends point at line N on stderr. The
            # native runtime prints "  --> line N"; the interpreter CLI renders
            # a source snippet ("   N | ..."). Accept either form per backend.
            def reports_line(stderr, n):
                return (
                    ("(line %d)" % n) in stderr
                    or ("--> line %d" % n) in stderr
                    or re.search(r"(^|\n)\s*%d \|" % n, stderr) is not None
                )
            irc, io, ierr = run_interp_err(path)
            nrc, no, nerr = run_native_err(path)
            ok = (
                io == no
                and not str(no).startswith("BUILD FAILED")
                and irc != 0 and nrc != 0
                and reports_line(ierr, expected) and reports_line(nerr, expected)
            )
            need = "line %d" % expected
            tag = "PASS" if ok else "FAIL"
            print(f"[{tag}] {fname}  (runtime error reports {need})")
            if not ok:
                print(f"       interp: rc={irc} out={io!r} err={ierr!r}")
                print(f"       native: rc={nrc} out={no!r} err={nerr!r}")
            passed += ok; failed += (not ok)
        else:
            _, io = run_interp(path)
            ok = (io == expected)
            tag = "PASS" if ok else "FAIL"
            print(f"[{tag}] {fname}  (interp == expected)")
            if not ok:
                print(f"       got:      {io!r}")
                print(f"       expected: {expected!r}")
            passed += ok; failed += (not ok)

    print("=" * 50)
    print(f"RESULT: {passed} passed, {failed} failed")
    sys.exit(0 if failed == 0 else 1)

if __name__ == "__main__":
    try:
        main()
    finally:
        import shutil
        shutil.rmtree(_EXE_DIR, ignore_errors=True)
