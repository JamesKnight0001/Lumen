#!/usr/bin/env python3
"""Whole programs of 300 lines and more, each on every engine.

    python tests/run_programs.py [NAME...] [--update-golden]

`tests/programs/*.lm` are programs as people write them who come from Python, C
or Rust: servers, a database, games, a kernel. Each runs on the VM, the
interpreter, LLVM and x86-64 ASM (Windows), with the optimizer on and off, in an
empty folder, and must print what `programs/expected/NAME.txt` has.

The kernel and the network driver run in QEMU, built with and without the
optimizer. Set LUMEN_TEST_COMPILER to test another compiler.
"""
import argparse
import concurrent.futures
import difflib
import os
import queue
import subprocess
import sys
import tempfile
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "freestanding"))
import hosttools  # noqa: E402

FOLDER = os.path.join(HERE, "programs")
WINDOWS = os.name == "nt"
SUFFIX = ".exe" if WINDOWS else ""
COMPILER = os.environ.get("LUMEN_TEST_COMPILER") or os.path.join(HERE, "..", "compiler", "target", "debug", "lumen" + SUFFIX)
COMPILER = os.path.abspath(COMPILER)
SECONDS = 600
INTERPRETERS = ("vm", "interp")
ENGINES = (*INTERPRETERS, "llvm", "asm") if WINDOWS else (*INTERPRETERS, "llvm")

# These start threads, which the interpreters refuse with this text.
THREADS = dict.fromkeys(("coding_assistant", "http_api", "ray_tracer"),
                        "thread.spawn requires native LLVM compilation")
# Win32 windows.
WINDOWS_ONLY = {"paint"}
# Freestanding programs: what QEMU gets besides the kernel, the commands that
# are typed at each prompt, and the exit value. One command of the kernel is
# meant to fail. QEMU ends with 2 n + 1 for the exit value n.
MACHINES = {
    "kernel": ([], ["help", "mem", "tasks", "pci", "sum 12 -5 1000", "sum 1 x", "wrong", "screen", "halt"], 1),
    "network_driver": (["-nic", "user,model=e1000"], [], 0),
}
PROMPT = b"> "


def text(data):
    return data.decode("utf-8", "replace").replace("\r\n", "\n")


def run(command, folder, seconds=SECONDS, **env):
    """The status and the output, with stderr behind stdout."""
    try:
        done = subprocess.run(command, cwd=folder, env={**os.environ, **env}, stdin=subprocess.DEVNULL,
                              capture_output=True, timeout=seconds)
    except subprocess.TimeoutExpired as e:
        return "timeout", text((e.stdout or b"") + (e.stderr or b""))
    return done.returncode, text(done.stdout) + text(done.stderr)


def on_engine(source, engine, optimize):
    with tempfile.TemporaryDirectory(prefix="lumen_program_", ignore_cleanup_errors=True) as folder:
        env = {} if optimize else {"LUMEN_NO_OPT": "1"}
        if engine in INTERPRETERS:
            env.update(LUMEN_RUN_NATIVE="0", LUMEN_VM_STRICT="1")
            return run([COMPILER, "run", "--" + engine, source], folder, **env)
        exe = os.path.join(folder, "program" + SUFFIX)
        status, out = run([COMPILER, "build", "--backend", engine, source, "-o", exe], folder, **env)
        if status != 0:
            return f"build {status}", out
        os.makedirs(os.path.join(folder, "empty"))
        return run([exe], os.path.join(folder, "empty"), **env)


def in_machine(source, name, optimize):
    """What the freestanding program writes to the serial port."""
    options, commands, _ = MACHINES[name]
    qemu = hosttools.qemu("i386") or hosttools.qemu("x86_64")
    with tempfile.TemporaryDirectory(prefix="lumen_program_", ignore_cleanup_errors=True) as folder:
        elf = os.path.join(folder, name + ".elf")
        env = {} if optimize else {"LUMEN_NO_OPT": "1"}
        build = ["build", source, "--kind", "freestanding", "--target", "i686-unknown-none", "-o", elf]
        status, out = run([COMPILER, *build], folder, **env)
        if status != 0:
            return f"build {status}", out
        machine = subprocess.Popen(
            [str(qemu), "-kernel", elf, "-m", "64M", "-display", "none", "-serial", "stdio", "-monitor", "none",
             "-no-reboot", "-device", "isa-debug-exit,iobase=0xf4,iosize=0x04", *options],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        received = queue.Queue()

        def pump():
            while byte := machine.stdout.read(1):
                received.put(byte)
            received.put(b"")

        threading.Thread(target=pump, daemon=True).start()
        waiting, seen, end = list(commands), b"", time.monotonic() + 120
        try:
            while True:
                byte = received.get(timeout=max(0.1, end - time.monotonic()))
                if not byte:
                    break
                seen += byte
                # The serial port of a PC holds 16 bytes, so the next command
                # waits for the prompt and goes out byte by byte. QEMU on
                # Windows drops a carriage return that it reads.
                if waiting and (seen.endswith(b"\n" + PROMPT) or seen == PROMPT):
                    for c in waiting.pop(0).encode() + b"\n":
                        machine.stdin.write(bytes([c]))
                        machine.stdin.flush()
                        time.sleep(0.005)
            return machine.wait(10), text(seen)
        except (queue.Empty, subprocess.TimeoutExpired):
            return "timeout", text(seen)
        finally:
            machine.kill()


def cases(name):
    """Each way to run the program: a label, a function, and the reason if the
    engine refuses it."""
    source = os.path.join(FOLDER, name + ".lm")
    for optimize in (True, False):
        mode = "opt" if optimize else "no opt"
        if name in MACHINES:
            yield f"i686, {mode}", lambda o=optimize: in_machine(source, name, o), None
            continue
        for engine in ENGINES:
            refusal = THREADS.get(name) if engine in INTERPRETERS else None
            yield f"{engine}, {mode}", lambda e=engine, o=optimize: on_engine(source, e, o), refusal


def good_status(name):
    return 2 * MACHINES[name][2] + 1 if name in MACHINES else 0


def check(name, result, refusal, expected):
    status, out = result
    if refusal is not None:
        return None if status == 1 and refusal in out else f"expected the refusal {refusal!r}, got status {status}\n{out[-800:]}"
    if status != good_status(name):
        return f"status {status}\n{out[-1500:]}"
    if out != expected:
        diff = difflib.unified_diff(expected.splitlines(), out.splitlines(), "expected", "got", lineterm="", n=1)
        return "\n".join(list(diff)[:30])
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("names", nargs="*")
    parser.add_argument("--update-golden", action="store_true", help="take the output of the first engine")
    args = parser.parse_args()
    names = args.names or sorted(f[:-3] for f in os.listdir(FOLDER) if f.endswith(".lm"))
    passed = failed = 0
    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
        for name in names:
            if name in WINDOWS_ONLY and not WINDOWS:
                print(f"[SKIP] {name}: it needs Windows")
                continue
            if name in MACHINES and hosttools.qemu("i386") is None and hosttools.qemu("x86_64") is None:
                print(hosttools.missing_qemu_line(name))
                continue
            began = time.monotonic()
            jobs = [(label, pool.submit(work), refusal) for label, work, refusal in cases(name)]
            golden = os.path.join(FOLDER, "expected", name + ".txt")
            if args.update_golden:
                status, out = next(job.result() for _, job, refusal in jobs if refusal is None)
                if status == good_status(name):
                    with open(golden, "w", encoding="utf-8", newline="\n") as f:
                        f.write(out)
            expected = ""
            if os.path.exists(golden):
                with open(golden, encoding="utf-8", newline="") as f:
                    expected = f.read().replace("\r\n", "\n")
            problems = [(label, problem) for label, job, refusal in jobs
                        if (problem := check(name, job.result(), refusal, expected)) is not None]
            for label, problem in problems:
                print(f"[FAIL] {name} on {label}: {problem}")
            if problems:
                failed += 1
            else:
                passed += 1
                print(f"[PASS] {name}: {len(jobs)} runs, {time.monotonic() - began:.1f} s", flush=True)
    print(f"RESULT: {passed} passed, {failed} failed")
    return 1 if failed or not passed else 0


if __name__ == "__main__":
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    sys.exit(main())
