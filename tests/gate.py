#!/usr/bin/env python3
"""One-command verification gate for the Lumen checkout.

    python Lumen/tests/gate.py fast      # build, cargo test, VM differential suite
    python Lumen/tests/gate.py full      # fast + clippy, interpreter suite, stress
                                         # sweeps, C harnesses, DLL/thread/trace and
                                         # freestanding suites, sibling repositories

Options:
    --scope checkout|workspace   checkout runs only this repository's suites;
                                 workspace also requires Lumenlance, Lumen_lang
                                 and packages. Default: workspace when the
                                 sibling folders exist next to this checkout.
    --only NAME[,NAME]           run only the named suites (still records the rest
                                 as SKIP so the report stays complete).
    --changed BASE               run only the suites for the files that differ from
                                 where this branch left BASE (tests/touched.py). A
                                 file of the C runtime always selects the C and
                                 threads suites. With --list, print the reasons.
    --report PATH                JSON report path (default tests/gate-report.json).
    --list                       print the suite plan and exit.

Every suite ends as PASS, FAIL or SKIP with a reason. A child that prints a
line starting with "SKIP" and exits 0 is reported as SKIP, never PASS. A
suite that runs zero cases, times out, or is missing a required input fails.
The console and the JSON report come from the same records. Logs for every
suite are kept under tests/.gate-logs/<run id>/.
"""

import argparse
import datetime
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time

import touched
from processes import run_limited

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)              # the Lumen checkout
WORKSPACE = os.path.dirname(ROOT)
IS_WIN = sys.platform == "win32"
EXE = ".exe" if IS_WIN else ""
LUMEN = os.path.join(ROOT, "compiler", "target", "debug", "lumen" + EXE)
MANIFEST = os.path.join(ROOT, "compiler", "Cargo.toml")
SIBLINGS = ("Lumenlance", "Lumen_lang", "packages")


class Suite:
    def __init__(self, name, cmd, *, level, cwd=ROOT, env=None, timeout=1800,
                 counter=None, needs=(), windows_only=False, linux_only=False, workspace=False,
                 min_cases=1, why=""):
        self.name, self.cmd, self.level, self.cwd = name, cmd, level, cwd
        self.env, self.timeout, self.counter = env or {}, timeout, counter
        self.needs, self.windows_only, self.linux_only = needs, windows_only, linux_only
        self.workspace = workspace
        self.min_cases, self.why = min_cases, why


# ---- case counters: parse a child's output into (passed, failed) ----

def count_cargo(out):
    passed = sum(int(m) for m in re.findall(r"test result: \w+\. (\d+) passed", out))
    failed = sum(int(m) for m in re.findall(r"(\d+) failed;", out))
    return passed, failed


def count_runner(out):
    m = re.findall(r"RESULT: (\d+) passed, (\d+) failed", out)
    return (int(m[-1][0]), int(m[-1][1])) if m else (0, 0)


def count_pass_lines(out):
    return len(re.findall(r"^PASS\b", out, re.M)), len(re.findall(r"^FAIL\b", out, re.M))


def count_unittest(out):
    m = re.search(r"^Ran (\d+) tests?", out, re.M)
    ran = int(m.group(1)) if m else 0
    bad = sum(int(x) for x in re.findall(r"(?:failures|errors)=(\d+)", out))
    return ran - bad, bad


# Each level runs its own suites and every lower level's.
LEVELS = {"fast": 0, "full": 1, "nightly": 2}


def py(*parts):
    return [sys.executable, os.path.join(HERE, *parts)]


def c_harness(src):
    """Compile and run a C harness that links nothing but libc and sockets."""
    out = os.path.join(tempfile.gettempdir(), f"lumen-gate-{os.path.basename(src)}-{os.getpid()}{EXE}")
    libs = ["-lm"] + (["-lws2_32"] if IS_WIN else ["-lpthread"])
    return ["__c_harness__", src, out] + libs


def nightly_seed():
    """First seed of fuzz-nightly. CI sets LUMEN_FUZZ_FIRST_SEED per run, so
    every night covers new programs; the report's command shows the seed."""
    seed = os.environ.get("LUMEN_FUZZ_FIRST_SEED", "1001")
    if not seed.isdigit():
        sys.exit(f"gate: LUMEN_FUZZ_FIRST_SEED must be a whole number, got {seed!r}")
    return seed


def suites():
    lumen_env = {"LUMEN_BIN": LUMEN, "LUMEN_TEST_COMPILER": LUMEN}
    s = [
        Suite("build", ["cargo", "build", "--manifest-path", MANIFEST], level="fast",
              min_cases=0, why="debug CLI used by every later suite"),
        Suite("versions", py("check_versions.py"), level="fast", counter=count_runner,
              needs=[os.path.join(HERE, "check_versions.py")],
              why="README, Cargo URLs, release workflow and website agree with Cargo.toml"),
        Suite("format", py("check_format.py"), level="fast", counter=count_runner,
              needs=[os.path.join(HERE, "check_format.py")],
              why="rustfmt and whitespace checks, as in CI"),
        Suite("gate-selftest", [sys.executable, "-m", "unittest", "discover", "-s", HERE,
                                "-p", "test_gate.py"], level="fast", counter=count_unittest,
              needs=[os.path.join(HERE, "test_gate.py")],
              why="the gate's own failure and skip contract (TEST-07)"),
        Suite("cargo-test", ["cargo", "test", "--no-fail-fast", "--manifest-path", MANIFEST], level="fast",
              counter=count_cargo, timeout=2400),
        Suite("differential", py("run_tests.py"), level="fast", counter=count_runner, env=lumen_env,
              needs=[os.path.join(HERE, "run_tests.py")],
              why="every case on the strict VM, interpreter, LLVM and ASM, optimizer on and off"),
        Suite("runner-selftest", [sys.executable, "-m", "unittest", "discover", "-s", HERE,
                                  "-p", "test_run_tests.py"], level="fast", counter=count_unittest,
              needs=[os.path.join(HERE, "test_run_tests.py")],
              why="planted wrong statuses, outputs and engine labels fail the runner (TEST-08)"),
        Suite("bench-selftest", [sys.executable, "-m", "unittest", "discover", "-s", os.path.join(ROOT, "bench"),
                                 "-p", "test_runner.py"], level="fast", counter=count_unittest,
              needs=[os.path.join(ROOT, "bench", "test_runner.py")],
              why="the benchmark runner checks every sample and fails on wrong output, timeouts and failed builds"),
        Suite("docs-selftest", [sys.executable, "-m", "unittest", "discover", "-s", os.path.join(HERE, "docs"),
                                "-p", "test_doc_blocks.py"], level="fast", counter=count_unittest,
              needs=[os.path.join(HERE, "docs", "test_doc_blocks.py")],
              why="the doc checker fails on wrong annotations, reasonless no-run blocks and failing blocks"),
        Suite("fuzz-selftest", [sys.executable, "-m", "unittest", "discover", "-s", os.path.join(HERE, "fuzz"),
                                "-p", "test_*.py"], level="fast", counter=count_unittest,
              needs=[os.path.join(HERE, "fuzz", "test_run_fuzz.py")],
              why="the fuzz runner flags divergence, timeouts, failed builds and missing output, and replays"),
        Suite("clippy", ["cargo", "clippy", "--manifest-path", MANIFEST, "--all-targets",
                         "--", "-D", "warnings"], level="full", min_cases=0),
        Suite("repl", py("repl_pieces.py"), level="full", env=lumen_env,
              needs=[os.path.join(HERE, "repl_pieces.py")], timeout=1200,
              why="each fixture and example, entered into `lumen repl` piece by piece, prints what `lumen run` prints"),
        Suite("library-examples", py("docs", "run_library.py"), level="full", env=lumen_env,
              counter=count_pass_lines, needs=[os.path.join(HERE, "docs", "run_library.py")],
              why="every example of the library reference, on every engine (DOC-04)"),
        Suite("split-units", py("run_tests.py"), level="full", counter=count_runner,
              env={**lumen_env, "LUMEN_LLVM_UNITS": "5", "LUMEN_TEST_ENGINE": "llvm"},
              needs=[os.path.join(HERE, "run_tests.py")], timeout=3600,
              why="programs behave the same when LLVM compiles them in units, as it does for large ones (PERF-28)"),
        Suite("debug-builds", py("run_tests.py"), level="full", counter=count_runner,
              env={**lumen_env, "LUMEN_TEST_DEBUG_BUILDS": "1", "LUMEN_TEST_ENGINE": "llvm"},
              needs=[os.path.join(HERE, "run_tests.py")], timeout=3600,
              why="programs behave the same when they are built with -g (TOOL-09)"),
        Suite("debugger", py("toolchain", "debugger.py"), level="full", env=lumen_env, counter=count_runner,
              needs=[os.path.join(HERE, "toolchain", "debugger.py")],
              why="breakpoints, steps, frames and values of a program and the symbols of a driver, in a real debugger"),
        Suite("check-targets", py("check_targets.py"), level="full", counter=count_pass_lines,
              needs=[os.path.join(HERE, "check_targets.py")],
              why="the compiler type-checks for the other hosts, whose code this build leaves out (TEST-18)"),
        Suite("c-warnings", py("check_c_warnings.py"), level="full", counter=count_pass_lines,
              needs=[os.path.join(HERE, "check_c_warnings.py")],
              why="the C runtime compiles without a warning; `lumen build` would not show one"),
        Suite("stress-sweep", py("run_tests.py"), level="full", counter=count_runner,
              env={**lumen_env, "LUMEN_GC_STRESS": "1", "LUMEN_CYCLE_STRESS": "1"},
              needs=[os.path.join(HERE, "run_tests.py")], timeout=3600,
              why="native GC stress and VM cycle-collector stress over every case"),
        Suite("c-ordered-map", c_harness(os.path.join(ROOT, "compiler", "tests", "ordered_map_runtime.c")),
              level="full", min_cases=0, needs=[os.path.join(ROOT, "compiler", "tests", "ordered_map_runtime.c")]),
        Suite("c-alloc-accounting", c_harness(os.path.join(HERE, "alloc_accounting.c")),
              level="full", min_cases=0, needs=[os.path.join(HERE, "alloc_accounting.c")],
              why="live/total block counts per allocation, resize and release; allocator switch rules"),
        Suite("c-scratch-unwind", c_harness(os.path.join(HERE, "scratch_unwind.c")),
              level="full", min_cases=0, needs=[os.path.join(HERE, "scratch_unwind.c")],
              why="runtime scratch buffers are freed when a raise inside a decoder is caught"),
        Suite("c-literal-race", c_harness(os.path.join(HERE, "literal_race.c")),
              level="full", min_cases=0, needs=[os.path.join(HERE, "literal_race.c")],
              why="threads racing on a literal's first use share one string and leak no copy"),
        Suite("c-runtime-safety", c_harness(os.path.join(HERE, "phase0_runtime_safety.c")),
              level="full", min_cases=0, needs=[os.path.join(HERE, "phase0_runtime_safety.c")]),
        Suite("dll", py("dll", "run_dll_test.py"), level="full", env=lumen_env, min_cases=0,
              windows_only=True, needs=[os.path.join(HERE, "dll", "run_dll_test.py")]),
        Suite("dll-gc", py("dll", "run_dll_gc_test.py"), level="full", env=lumen_env, min_cases=0,
              windows_only=True, needs=[os.path.join(HERE, "dll", "run_dll_gc_test.py")]),
        Suite("ffi-windows", ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                              os.path.join(ROOT, "examples", "ffi", "run-windows.ps1")],
              level="full", env={**lumen_env, "LUMEN_EXE": LUMEN}, min_cases=0, windows_only=True,
              needs=[os.path.join(ROOT, "examples", "ffi", "run-windows.ps1")],
              why="typed externs, call_raw and callbacks against a gcc-built DLL on both engines"),
        Suite("ffi-linux", ["sh", os.path.join(ROOT, "examples", "ffi", "run-linux.sh")],
              level="full", env={**lumen_env, "LUMEN_EXE": LUMEN}, min_cases=0, linux_only=True,
              needs=[os.path.join(ROOT, "examples", "ffi", "run-linux.sh")],
              why="the same against a shared library built by cc"),
        Suite("abi", py("abi", "run_abi_test.py"), level="full", env=lumen_env, min_cases=0,
              counter=count_pass_lines, needs=[os.path.join(HERE, "abi", "run_abi_test.py")]),
        Suite("stacktrace", py("diagnostics", "run_stacktrace_test.py"), level="full", env=lumen_env,
              min_cases=0, needs=[os.path.join(HERE, "diagnostics", "run_stacktrace_test.py")]),
        Suite("threads", py("concurrency", "run_mt_test.py"), level="full", env=lumen_env,
              min_cases=0, needs=[os.path.join(HERE, "concurrency", "run_mt_test.py")]),
        Suite("encrypted-websockets", py("tls", "ws_client.py"), level="full", env=lumen_env,
              counter=count_pass_lines, needs=[os.path.join(HERE, "tls", "ws_client.py")],
              why="wss:// clients talk to a checked server and refuse wrong certificates, on every engine (LIB-25)"),
        Suite("encrypted-connections", py("tls", "net_client.py"), level="full", env=lumen_env,
              counter=count_pass_lines, needs=[os.path.join(HERE, "tls", "net_client.py")],
              why="net.tls_recv gives every byte, and a send to a closed connection is an error (LIB-36, LIB-37)"),
        Suite("freestanding", py("freestanding", "run_freestanding_test.py"), level="full",
              env=lumen_env, min_cases=0, needs=[os.path.join(HERE, "freestanding", "run_freestanding_test.py")]),
        Suite("freestanding-tools", py("freestanding", "test_hosttools.py"), level="full", env=lumen_env,
              counter=count_unittest, needs=[os.path.join(HERE, "freestanding", "test_hosttools.py")],
              why="compiler and QEMU discovery; a missing QEMU ends in SKIP after the image checks"),
        Suite("docs", py("docs", "run_doc_blocks.py"), level="full", env=lumen_env, min_cases=0,
              needs=[os.path.join(HERE, "docs", "run_doc_blocks.py")], timeout=2400,
              why="every Lumen block in Lumen/docs runs on the strict VM and LLVM and prints what it claims"),
        Suite("fuzz", py("fuzz", "run_fuzz.py") + ["--seeds", "200"], level="full", env=lumen_env,
              counter=count_runner, needs=[os.path.join(HERE, "fuzz", "run_fuzz.py")], timeout=3600,
              why="200 generated programs per generator agree on interp and strict VM, every fifth on LLVM and ASM"),
        Suite("low-level", py("fuzz", "low_level.py") + ["--files", "80"], level="full", env=lumen_env,
              counter=count_runner, needs=[os.path.join(HERE, "fuzz", "low_level.py")], timeout=1800,
              why="random arithmetic of @nogc functions gives the same on the interpreters and LLVM"),
        Suite("forms", py("fuzz", "run_forms.py") + ["--pairs", "4000", "--random", "2000", "--native-every", "10"],
              level="full", env=lumen_env, counter=count_runner, timeout=3600,
              needs=[os.path.join(HERE, "fuzz", "run_forms.py")],
              why="documented forms inside each other, in odd layouts, are accepted and print the same on each engine"),
        Suite("broken-files", py("fuzz", "broken_files.py") + ["--programs", "300", "--each", "10"], level="full",
              env=lumen_env, counter=count_runner, timeout=1800,
              needs=[os.path.join(HERE, "fuzz", "broken_files.py")],
              why="a program with one mistake gets one error at that place, without a crash or a hang"),
        Suite("programs", py("run_programs.py"), level="full", env=lumen_env,
              counter=count_runner, needs=[os.path.join(HERE, "run_programs.py")], timeout=5400,
              why="whole programs, a server, a database, games, a kernel, print the same on every engine"),
        Suite("parsers", py("fuzz", "parsers.py"), level="full", env=lumen_env,
              counter=count_runner, needs=[os.path.join(HERE, "fuzz", "parsers.py")], timeout=2700,
              why="broken JSON, archives, dates, patterns and numbers get the same answer on all four engines"),
        Suite("wrong-arguments", py("fuzz", "wrong_arguments.py"), level="full", env=lumen_env,
              counter=count_runner, needs=[os.path.join(HERE, "fuzz", "wrong_arguments.py")], timeout=2700,
              why="no library function or method ends the program or hangs when it gets a wrong argument"),
        Suite("format-specs", py("fuzz", "format_specs.py"), level="full", env=lumen_env,
              counter=count_runner, needs=[os.path.join(HERE, "fuzz", "format_specs.py")], timeout=900,
              why="1,000 random f-string format specs print what Python prints, on all four engines"),
        Suite("memory-limits", py("memory", "limits.py"), level="full", env=lumen_env,
              counter=count_runner, needs=[os.path.join(HERE, "memory", "limits.py")], timeout=900,
              why="a native program without memory ends with a message, not with a crash"),
        Suite("tensor-memory", py("memory", "tensors.py"), level="full", env=lumen_env,
              counter=count_runner, needs=[os.path.join(HERE, "memory", "tensors.py")], timeout=1800,
              why="an f32 tensor takes 4 bytes per element, and the machine's memory is the limit, on all four engines"),
        Suite("parsers-nightly", py("fuzz", "parsers.py") + ["--count", "5000", "--seed", nightly_seed()],
              level="nightly", env=lumen_env, counter=count_runner, timeout=2700,
              needs=[os.path.join(HERE, "fuzz", "parsers.py")],
              why="5,000 further texts per reader, from a seed of the night"),
        Suite("low-level-nightly", py("fuzz", "low_level.py") + ["--files", "1000", "--seed", nightly_seed()],
              level="nightly", env=lumen_env, counter=count_runner, timeout=7200,
              needs=[os.path.join(HERE, "fuzz", "low_level.py")],
              why="new random arithmetic of @nogc functions gives the same on the interpreters and LLVM"),
        Suite("forms-nightly", py("fuzz", "run_forms.py") + ["--random", "20000", "--seed", nightly_seed()],
              level="nightly", env=lumen_env, counter=count_runner, timeout=7200,
              needs=[os.path.join(HERE, "fuzz", "run_forms.py")],
              why="each documented form inside each other one, and new random programs of them"),
        Suite("fuzz-nightly", py("fuzz", "run_fuzz.py") + ["--seeds", "1000", "--first-seed", nightly_seed()],
              level="nightly", env=lumen_env, counter=count_runner, timeout=7200,
              needs=[os.path.join(HERE, "fuzz", "run_fuzz.py")],
              why="1,000 further programs per generator, past the seeds the full gate covers"),
        Suite("interop-layout", py("interop", "layout.py"), level="full", env=lumen_env, min_cases=0,
              needs=[os.path.join(HERE, "interop", "layout.py")],
              why="repr(C) sizeof/alignof/offsetof on every engine and target agree with C"),
        Suite("examples", py("examples.py"), level="full", env=lumen_env,
              min_cases=0, needs=[os.path.join(HERE, "examples.py")],
              why="every example builds, runs in some suite and is in the index; windows open and close (TEST-17, DEMO-02)"),
        Suite("interop-struct-regs", py("interop", "struct_regs.py"), level="full", env=lumen_env,
              min_cases=0, needs=[os.path.join(HERE, "interop", "struct_regs.py")],
              why="by-value structs use clang's registers on every hosted 64-bit target (COMPAT-15)"),
        Suite("interop-call-abi", py("interop", "call_abi.py"), level="full", env=lumen_env,
              min_cases=0, needs=[os.path.join(HERE, "interop", "call_abi.py")],
              why="extern calls with mixed scalars, pointers and by-value repr(C) structs return C's values"),
        Suite("todo-cli-journey", py("journeys", "todo_cli.py"), level="full", env=lumen_env,
              counter=count_pass_lines, needs=[os.path.join(HERE, "journeys", "todo_cli.py")],
              why="the todo CLI in docs/guides runs add, list and complete across processes (DOC-02)"),
        Suite("python-ports", py("ports", "run_ports_test.py"), level="full", env=lumen_env,
              counter=count_pass_lines, needs=[os.path.join(HERE, "ports", "run_ports_test.py")],
              why="the ports in examples/ports answer as CPython 3.11 does (COMPAT-04)"),
        Suite("library-journey", py("journeys", "library.py"), level="full", env=lumen_env,
              counter=count_pass_lines, needs=[os.path.join(HERE, "journeys", "library.py")],
              why="a library is created, documented and used by an app, and mistakes name file and line (PKG-01)"),
        Suite("database-journey", py("journeys", "database.py"), level="full", env=lumen_env,
              counter=count_pass_lines, needs=[os.path.join(HERE, "journeys", "database.py")],
              why="the database in examples/ keeps confirmed changes when killed or cut off, under load (APP-08)"),
        Suite("notes-journey", py("journeys", "notes.py"), level="full", env=lumen_env,
              counter=count_pass_lines, needs=[os.path.join(HERE, "journeys", "notes.py")],
              why="the notes service in examples/ answers an HTTP client on every engine and keeps its data (APP-01)"),
        Suite("notes-web-journey", py("journeys", "notes.py") + ["--case", "web"], level="full", env=lumen_env,
              counter=count_pass_lines, needs=[os.path.join(HERE, "journeys", "notes.py")],
              why="the notes site works in a real browser and shows hostile text as text (APP-03)"),
        Suite("notes-load-journey", py("journeys", "notes.py") + ["--case", "load"], level="full", env=lumen_env,
              counter=count_pass_lines, needs=[os.path.join(HERE, "journeys", "notes.py")],
              why="the notes service survives crowds, broken clients and a stop signal without losing a note (APP-02)"),
        Suite("interop-bindgen", py("interop", "bindgen_headers.py"), level="full", env=lumen_env,
              min_cases=0, needs=[os.path.join(HERE, "interop", "bindgen_headers.py")],
              why="bindings generated from real C headers compile, match C layouts and call the library"),
        Suite("os64", py("freestanding", "run_os64_test.py"), level="full", env=lumen_env,
              min_cases=0, needs=[os.path.join(HERE, "freestanding", "run_os64_test.py")]),
        Suite("freestanding-core", py("freestanding", "run_core_test.py"), level="full", env=lumen_env,
              min_cases=0, needs=[os.path.join(HERE, "freestanding", "run_core_test.py")]),
        Suite("kernel-example", py("freestanding", "run_kernel_example_test.py"), level="full", env=lumen_env,
              min_cases=0, needs=[os.path.join(HERE, "freestanding", "run_kernel_example_test.py")]),
        Suite("baremetal-driver", py("freestanding", "run_baremetal_driver_test.py"), level="full",
              env=lumen_env, min_cases=0,
              needs=[os.path.join(HERE, "freestanding", "run_baremetal_driver_test.py")]),
        Suite("dodge-replay", [LUMEN, "run", os.path.join(ROOT, "examples", "dodge", "replay_fixture.lm")],
              level="full", min_cases=0),
        Suite("dodge-service", [sys.executable, os.path.join(ROOT, "examples", "dodge", "test_service.py"),
                                "--lumen", LUMEN], level="full", min_cases=0,
              needs=[os.path.join(ROOT, "examples", "dodge", "test_service.py")],
              why="score server and client over TCP on the VM, interpreter, LLVM and ASM"),
        Suite("lumenlance", ["cargo", "test", "--manifest-path",
                             os.path.join(WORKSPACE, "Lumenlance", "server", "Cargo.toml")],
              needs=[os.path.join(WORKSPACE, "Lumenlance")], level="full", workspace=True, counter=count_cargo, timeout=2400),
        Suite("lumen-lang", ["npm", "--prefix", os.path.join(WORKSPACE, "Lumen_lang"), "test"],
              needs=[os.path.join(WORKSPACE, "Lumen_lang")], level="full", workspace=True, min_cases=0),
        Suite("packages", (["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File",
                            os.path.join(WORKSPACE, "packages", "verify.ps1")] if IS_WIN else
                           ["pwsh", "-NoProfile", "-File", os.path.join(WORKSPACE, "packages", "verify.ps1")]),
              needs=[os.path.join(WORKSPACE, "packages")], level="full", workspace=True, env=lumen_env, min_cases=0),
    ]
    return s


def git_head(repo):
    try:
        r = subprocess.run(["git", "-C", repo, "rev-parse", "--short", "HEAD"],
                           capture_output=True, text=True, timeout=30)
        d = subprocess.run(["git", "-C", repo, "status", "--porcelain"],
                           capture_output=True, text=True, timeout=30)
        return {"head": r.stdout.strip() or None, "dirty": bool(d.stdout.strip())}
    except (OSError, subprocess.SubprocessError):
        return {"head": None, "dirty": None}


def run_cmd(cmd, cwd, env, timeout, log_path):
    """Run cmd, tee output to log_path. Returns (exit code or None on timeout, output)."""
    if cmd and cmd[0] == "__c_harness__":
        src, exe, libs = cmd[1], cmd[2], cmd[3:]
        rc, out = run_cmd(["gcc", "-O2"] + ([] if IS_WIN else ["-D_GNU_SOURCE"]) + [src, "-o", exe] + libs, cwd, env, timeout, log_path)
        if rc != 0:
            return rc, out
        rc2, out2 = run_cmd([exe], cwd, env, timeout, log_path + ".run")
        try:
            os.remove(exe)
        except OSError:
            pass
        return rc2, out + out2
    full_env = dict(os.environ)
    full_env.update(env)
    exe = shutil.which(cmd[0]) or cmd[0]
    try:
        rc, out, err = run_limited([exe] + cmd[1:], cwd=cwd, env=full_env, timeout=timeout)
        out += err
    except OSError as e:
        out, rc = f"cannot start {cmd[0]}: {e}", 127
    with open(log_path, "w", encoding="utf-8") as fh:
        fh.write(out)
    return rc, out


def evaluate(suite, rc, out, elapsed):
    rec = {"suite": suite.name, "level": suite.level, "command": suite.cmd,
           "env": suite.env, "seconds": round(elapsed, 1), "exit": rc}
    if rc is None:
        rec.update(status="FAIL", reason=f"timed out after {suite.timeout}s")
        return rec
    passed, failed = suite.counter(out) if suite.counter else (None, None)
    rec.update(passed=passed, failed=failed)
    skip = re.search(r"^\s*SKIP\b[:\s-]*(.*)$", out, re.M)
    if rc != 0:
        lines = out.splitlines()
        first = next((l for l in lines if re.match(r"\s*\[?FAIL", l) or "panicked" in l
                      or re.match(r"(error|ERROR)\b", l)), "")
        if not first:
            first = next((l for l in reversed(lines) if l.strip()), "")
        rec.update(status="FAIL", reason=f"exit {rc}" + (f": {first.strip()[:200]}" if first else ""))
    elif skip and not passed:
        rec.update(status="SKIP", reason="child reported SKIP: " + skip.group(1).strip()[:200])
    elif suite.counter and (passed or 0) < suite.min_cases:
        rec.update(status="FAIL", reason=f"ran {passed or 0} cases, expected at least {suite.min_cases}")
    elif failed:
        rec.update(status="FAIL", reason=f"{failed} failed")
    else:
        rec.update(status="PASS", reason="")
    return rec


def shown_path(path, start=os.curdir):
    """`path` from `start`, or in full when it is on another drive."""
    try:
        return os.path.relpath(path, start)
    except ValueError:
        return path


FAILURE_LINE = re.compile(r"FAIL|MISMATCH|panicked|\berror\b|Error:|Traceback", re.I)


def github_annotation(name, reason, out):
    """A GitHub workflow command that shows a failing suite on the run page.

    Job logs and artifacts need a login; annotations do not. It carries the
    lines that look like failures, then the end of the output.
    """
    lines = [ln.rstrip() for ln in out.splitlines() if ln.strip()]
    # A Rust panic states its message on the lines after "panicked at".
    # The fixture runner explains a failure in the lines after "[FAIL]".
    failing = [ln[:300] for i, ln in enumerate(lines)
               if not ln.startswith("[PASS]") and (
                   FAILURE_LINE.search(ln)
                   or any("panicked at" in p for p in lines[max(0, i - 20):i])
                   or any(p.startswith("[FAIL]") for p in lines[max(0, i - 8):i]))][:40]
    text = "\n".join([reason, "-- failing lines --", *failing,
                      "-- end of output --", *(ln[:300] for ln in lines[-15:])])[:6000]
    text = text.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    return f"::error title=gate {name}::{text}"


def main():
    ap = argparse.ArgumentParser(description="Lumen verification gate")
    ap.add_argument("level", choices=list(LEVELS))
    ap.add_argument("--scope", choices=["checkout", "workspace"])
    ap.add_argument("--only")
    ap.add_argument("--changed", metavar="BASE")
    ap.add_argument("--report", default=os.path.join(HERE, "gate-report.json"))
    ap.add_argument("--list", action="store_true")
    a = ap.parse_args()

    scope = a.scope or ("workspace" if all(os.path.isdir(os.path.join(WORKSPACE, d)) for d in SIBLINGS)
                        else "checkout")
    only = set(a.only.split(",")) if a.only else None
    plan = [s for s in suites() if LEVELS[s.level] <= LEVELS[a.level]]
    if only:
        unknown = only - {s.name for s in plan}
        if unknown:
            sys.exit(f"gate: unknown suite(s) for '{a.level}': {', '.join(sorted(unknown))}")
    if a.changed:
        try:
            files = touched.files_since(a.changed, ROOT)
        except ValueError as problem:
            sys.exit(f"gate: --changed {a.changed}: {problem}")
        chosen, reasons = touched.suites_for(files, plan)
        only = chosen if only is None else only | chosen
        for file, names in reasons.items():
            print(f"changed {file}: {' '.join(names) or 'the fast level'}")
        if not files:
            sys.exit(f"gate: nothing differs from {a.changed}")
    if a.list:
        for s in plan:
            if a.changed and s.name not in only:
                continue
            shown = [os.path.relpath(c, ROOT) if os.path.isabs(c) and c.startswith(ROOT) else
                     os.path.basename(c) if os.path.isabs(c) else c for c in s.cmd]
            print(f"{s.level:7} {s.name:20} {' '.join(shown)[:110]}")
        return

    run_id = datetime.datetime.now().strftime("%Y%m%d-%H%M%S") + f"-{os.getpid()}"
    log_dir = os.path.join(HERE, ".gate-logs", run_id)
    os.makedirs(log_dir, exist_ok=True)
    report = {
        "run_id": run_id, "level": a.level, "scope": scope, "status": "running",
        "started": datetime.datetime.now().isoformat(timespec="seconds"),
        "platform": f"{platform.system()} {platform.release()} {platform.machine()}",
        "python": platform.python_version(), "compiler": LUMEN,
        "command": " ".join([os.path.basename(sys.argv[0])] + sys.argv[1:]),
        "lumen": git_head(ROOT), "siblings": {}, "suites": [], "log_dir": log_dir,
    }
    if scope == "workspace":
        report["siblings"] = {d: git_head(os.path.join(WORKSPACE, d)) for d in SIBLINGS}

    def save():
        with open(a.report, "w", encoding="utf-8") as fh:
            json.dump(report, fh, indent=2)
    save()   # a stale report from an earlier run never survives a new one

    t0 = time.time()
    built = True
    print(f"Lumen gate {a.level} ({scope}) run {run_id} at {report['lumen']['head']}")
    for s in plan:
        rec = None
        if only and s.name not in only:
            rec = {"suite": s.name, "level": s.level, "status": "SKIP", "reason": "not selected by --only"}
        elif s.windows_only and not IS_WIN:
            rec = {"suite": s.name, "level": s.level, "status": "SKIP", "reason": "Windows-only suite"}
        elif s.linux_only and sys.platform != "linux":
            rec = {"suite": s.name, "level": s.level, "status": "SKIP", "reason": "Linux-only suite"}
        elif s.workspace and scope == "checkout":
            rec = {"suite": s.name, "level": s.level, "status": "SKIP",
                   "reason": "checkout scope: sibling repositories not required"}
        elif not built and s.name != "build":
            rec = {"suite": s.name, "level": s.level, "status": "FAIL", "reason": "build failed"}
        else:
            missing = [n for n in s.needs if not os.path.exists(n)]
            if missing:
                rec = {"suite": s.name, "level": s.level, "status": "FAIL",
                       "reason": "missing required input: " + shown_path(missing[0], ROOT)}
        out = ""
        if rec is None:
            print(f"  ... {s.name}", flush=True)
            st = time.time()
            rc, out = run_cmd(s.cmd, s.cwd, s.env, s.timeout, os.path.join(log_dir, s.name + ".log"))
            rec = evaluate(s, rc, out, time.time() - st)
            if s.name == "build" and rec["status"] != "PASS":
                built = False
        report["suites"].append(rec)
        save()
        counts = f" {rec['passed']} passed" if rec.get("passed") is not None else ""
        secs = f" {rec['seconds']}s" if "seconds" in rec else ""
        reason = f" - {rec['reason']}" if rec.get("reason") else ""
        print(f"{rec['status']:4} {s.name}{counts}{secs}{reason}", flush=True)
        if rec["status"] == "FAIL" and os.environ.get("GITHUB_ACTIONS") == "true":
            print(github_annotation(s.name, rec.get("reason") or "failed", out), flush=True)

    statuses = [r["status"] for r in report["suites"]]
    report["status"] = "FAIL" if "FAIL" in statuses else "PASS"
    report["seconds"] = round(time.time() - t0, 1)
    report["finished"] = datetime.datetime.now().isoformat(timespec="seconds")
    save()
    n = {k: statuses.count(k) for k in ("PASS", "FAIL", "SKIP")}
    print(f"GATE {report['status']}: {n['PASS']} pass, {n['FAIL']} fail, {n['SKIP']} skip "
          f"in {report['seconds']}s. Report: {shown_path(a.report)}")
    sys.exit(0 if report["status"] == "PASS" else 1)


if __name__ == "__main__":
    main()
