"""An f32 tensor takes 4 bytes per element, and the memory of the machine limits its size.

Runs `tensors.lm` on the four engines, with the optimizer on and off, and
measures the memory of the process from outside:

- a tensor takes the bytes of its type for each element, and an addition needs
  no memory besides its result;
- a tensor larger than the memory of the machine raises an error at once, also
  when the number of its elements does not fit in 64 bits;
- a tensor that fits in the machine but gets no memory raises an error, and the
  program goes on.

    python tests/memory/tensors.py [vm|interp|llvm|asm ...]
"""
import ctypes
import math
import os
import subprocess
import sys
import tempfile
import time

from limits import ExtendedLimits, compiler

HERE = os.path.dirname(os.path.abspath(__file__))
SOURCE = os.path.join(HERE, "tensors.lm")
IS_WINDOWS = os.name == "nt"
# The ASM backend builds programs for Windows only.
ENGINES = ("interp", "vm", "llvm", "asm") if IS_WINDOWS else ("interp", "vm", "llvm")
ELEMENTS = 1 << 24
OLD_LIMIT = 1 << 28  # elements, for every type
QUICK = 10  # seconds for an answer that must not need the memory it refuses


class MemoryStatus(ctypes.Structure):
    _fields_ = [("length", ctypes.c_uint32), ("load", ctypes.c_uint32), ("physical", ctypes.c_uint64),
                ("rest", ctypes.c_uint64 * 6)]


class ProcessMemory(ctypes.Structure):
    _fields_ = [("size", ctypes.c_uint32), ("faults", ctypes.c_uint32), ("peak_working_set", ctypes.c_size_t),
                ("working_set", ctypes.c_size_t), ("quotas", ctypes.c_size_t * 4), ("private", ctypes.c_size_t),
                ("peak_private", ctypes.c_size_t)]


def machine_memory():
    if IS_WINDOWS:
        status = MemoryStatus(length=ctypes.sizeof(MemoryStatus))
        ctypes.windll.kernel32.GlobalMemoryStatusEx(ctypes.byref(status))
        return status.physical
    return os.sysconf("SC_PHYS_PAGES") * os.sysconf("SC_PAGE_SIZE")


def process_memory(process):
    """The bytes that a process uses now, and the most it used so far."""
    if IS_WINDOWS:
        query = ctypes.WinDLL("psapi").GetProcessMemoryInfo
        query.argtypes = [ctypes.c_void_p, ctypes.c_void_p, ctypes.c_uint32]
        counters = ProcessMemory(size=ctypes.sizeof(ProcessMemory))
        if not query(int(process._handle), ctypes.byref(counters), counters.size):
            raise ctypes.WinError()
        return counters.private, counters.peak_private
    fields = {}
    with open(f"/proc/{process.pid}/status", encoding="ascii", errors="replace") as status:
        for line in status:
            name, _, value = line.partition(":")
            if name in ("VmRSS", "VmHWM"):
                fields[name] = int(value.split()[0]) * 1024
    return fields["VmRSS"], fields["VmHWM"]


def limit_growth(process, more):
    """Give the running process at most `more` bytes on top of what it has."""
    if not IS_WINDOWS:
        import resource
        with open(f"/proc/{process.pid}/statm", encoding="ascii") as statm:
            limit = int(statm.read().split()[0]) * os.sysconf("SC_PAGE_SIZE") + more
        resource.prlimit(process.pid, resource.RLIMIT_AS, (limit, limit))
        return None
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.CreateJobObjectW.restype = ctypes.c_void_p
    kernel.CreateJobObjectW.argtypes = [ctypes.c_void_p, ctypes.c_wchar_p]
    kernel.SetInformationJobObject.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_uint32]
    kernel.AssignProcessToJobObject.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
    limits = ExtendedLimits()
    limits.basic.flags = 0x100  # JOB_OBJECT_LIMIT_PROCESS_MEMORY
    limits.process_memory = process_memory(process)[0] + more
    job = kernel.CreateJobObjectW(None, None)
    if not (kernel.SetInformationJobObject(job, 9, ctypes.byref(limits), ctypes.sizeof(limits))
            and kernel.AssignProcessToJobObject(job, int(process._handle))):
        raise ctypes.WinError(ctypes.get_last_error())
    return job


class Program:
    """`tensors.lm` on one engine, answering one step at a time."""

    def __init__(self, command, env):
        self.process = subprocess.Popen(command, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                        stderr=subprocess.PIPE, text=True, encoding="utf-8")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.process.kill()
        self.process.communicate()

    def ask(self, *words):
        started = time.monotonic()
        try:
            self.process.stdin.write(" ".join(map(str, words)) + "\n")
            self.process.stdin.flush()
        except OSError:
            pass
        answer = self.process.stdout.readline().rstrip("\n")
        self.seconds = time.monotonic() - started
        if not answer:
            code = self.process.wait()
            raise AssertionError(f"{' '.join(map(str, words))}: the program ended with exit code {code}: "
                                 f"{self.process.stderr.read()[-300:]!r}")
        return answer


def expect(condition, message):
    if not condition:
        raise AssertionError(message)


def takes_the_bytes_of_its_type(start):
    measured = []
    for step, dtype, size in (("make", "f32", 4), ("make", "f64", 8), ("make_matrix", "f32", 4)):
        with start() as program:
            program.ask("try_nd", dtype, 1)
            empty, _ = process_memory(program.process)
            program.ask(step, dtype, 1024, ELEMENTS // 1024)
            one, _ = process_memory(program.process)
            used = (one - empty) / ELEMENTS
            expect(abs(used - size) < 0.2, f"{step} {dtype}: {used:.2f} bytes per element, not {size}")
            measured.append(f"{step} {dtype} {used:.2f}")
            if step == "make_matrix":
                continue
            program.ask("add", dtype)
            two, peak = process_memory(program.process)
            used, extra = (two - one) / ELEMENTS, (peak - two) / ELEMENTS
            expect(abs(used - size) < 0.2, f"sum of two {dtype}: {used:.2f} bytes per element, not {size}")
            measured.append(f"add {dtype} {used + extra:.2f}")
            expect(extra < 0.2, f"adding two {dtype} takes {extra:.2f} further bytes per element")
            expect(program.ask("sum", dtype) == f"{2.0 * ELEMENTS}", "the sum of the elements is wrong")
    return "bytes per element: " + ", ".join(measured)


def is_limited_by_the_machine(start):
    memory = machine_memory()
    side = math.isqrt(memory // 4) + 1
    refused = [
        ("try_nd", "f32", memory // 4 + 1), ("try_nd", "f64", memory // 8 + 1), ("try_nd", "i32", memory // 8 + 1),
        ("try_nd", "f32", 10**6, 10**7), ("try_nd", "f32", 1 << 62), ("try_nd", "f64", 1 << 32, 1 << 32),
        ("try_nd", "f32", 1 << 21, 1 << 21, 1 << 22), ("try_nd", "f32", 0, 1 << 62),
        ("try_matrix", "f32", 1, memory // 4 + 1), ("try_matrix", "f32", 1 << 32, 1 << 32),
        ("try_matrix", "f32", 2**63 - 1, 2),
        ("try_broadcast", "f32", side), ("try_product", "f32", side), ("try_empty_product", "f32", memory // 8),
        ("try_matrix_product", "f32", side),
    ]
    with start() as program:
        for step in refused:
            answer = program.ask(*step)
            expect(f"larger than the {memory} bytes of memory of this machine" in answer, f"{step}: {answer!r}")
            expect(program.seconds < QUICK, f"{step}: the error took {program.seconds:.0f} s")
        if memory >= 1 << 32:
            for step in (("try_nd", "f32", OLD_LIMIT + 1), ("try_matrix", "f32", 1, OLD_LIMIT + 1)):
                answer = program.ask(*step)
                expect(answer == "no error", f"{step} fits in this machine: {answer!r}")


def raises_without_free_memory(start):
    with start() as program:
        program.ask("make", "f32", ELEMENTS)
        job = limit_growth(program.process, 1 << 25)
        for step in (("try_add", "f32"), ("try_nd", "f32", ELEMENTS), ("try_nd", "f64", ELEMENTS),
                     ("try_matrix", "f32", 1, ELEMENTS)):
            answer = program.ask(*step)
            expect("not enough free memory for a tensor of" in answer, f"{step}: {answer!r}")
        expect(program.ask("try_nd", "f32", 1024) == "no error", "a small tensor fails after the error")
        if job:
            ctypes.WinDLL("kernel32").CloseHandle(ctypes.c_void_p(job))


CHECKS = (takes_the_bytes_of_its_type, is_limited_by_the_machine, raises_without_free_memory)


def starter(engine, optimize, folder):
    env = dict(os.environ)
    env.pop("LUMEN_NO_OPT", None)
    env.pop("LUMEN_VM", None)
    if not optimize:
        env["LUMEN_NO_OPT"] = "1"
    if engine in ("interp", "vm"):
        env["LUMEN_RUN_NATIVE"] = "0"
        if engine == "vm":
            env["LUMEN_VM_STRICT"] = "1"
        command = [compiler(), "run", f"--{engine}", SOURCE]
    else:
        exe = os.path.join(folder, f"tensors-{engine}-{optimize}.exe")
        done = subprocess.run([compiler(), "build", "--backend", engine, SOURCE, "-o", exe], env=env,
                              capture_output=True, text=True, encoding="utf-8", errors="replace")
        expect(done.returncode == 0, f"the build failed: {done.stderr[-500:]}")
        command = [exe]
    return lambda: Program(command, env)


def main():
    if not IS_WINDOWS and not os.path.exists("/proc/self/status"):
        print("SKIP: this test reads the memory of a process on Windows and Linux only")
        return 0
    engines = sys.argv[1:] or ENGINES
    passed = failed = 0
    with tempfile.TemporaryDirectory(prefix="lumen-tensors-", ignore_cleanup_errors=True) as folder:
        for engine in engines:
            for optimize in (True, False):
                name = engine if optimize else f"{engine} without the optimizer"
                try:
                    start = starter(engine, optimize, folder)
                except AssertionError as fault:
                    failed += len(CHECKS)
                    print(f"FAIL {name}: {fault}")
                    continue
                for check in CHECKS:
                    try:
                        note = check(start)
                        passed += 1
                        print(f"ok   {name}: {check.__name__}" + (f" ({note})" if note else ""), flush=True)
                    except AssertionError as fault:
                        failed += 1
                        print(f"FAIL {name}: {check.__name__}: {fault}", flush=True)
    print(f"RESULT: {passed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
