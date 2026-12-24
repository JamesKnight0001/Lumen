"""A native program without memory ends with a message, not with a crash.

Builds `limits.lm` and runs each of its cases under memory limits from too
small to large enough. A run must give the right answer, or end with exit code
1 and `lumen: out of memory`. An allocation of the runtime that is not checked
shows as a write through a null pointer.

    python tests/memory/limits.py

The limit is a Windows job object, so other systems report SKIP: there the
address space is all that can be limited, and thread stacks count in it.
"""
import ctypes
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
SOURCE = os.path.join(HERE, "limits.lm")
MEGABYTES = (24, 32, 48, 64, 96, 128, 192, 256, 1024)
ANSWERS = {
    "hex": b"40000000",
    "base64": b"26666667",
    "sha256": b"64",
    "json": b"20000004",
    "replace": b"45000000",
    "regex": b"false",
    "gzip": b"true",
    "decimal": b"20000000",
    "garbage": b"300",
}


def compiler():
    return os.environ.get("LUMEN_BIN") or os.path.join(ROOT, "compiler", "target", "debug", "lumen.exe")


class BasicLimits(ctypes.Structure):
    _fields_ = [
        ("process_time", ctypes.c_int64),
        ("job_time", ctypes.c_int64),
        ("flags", ctypes.c_uint32),
        ("min_working_set", ctypes.c_size_t),
        ("max_working_set", ctypes.c_size_t),
        ("active_processes", ctypes.c_uint32),
        ("affinity", ctypes.c_size_t),
        ("priority", ctypes.c_uint32),
        ("scheduling", ctypes.c_uint32),
    ]


class ExtendedLimits(ctypes.Structure):
    _fields_ = [
        ("basic", BasicLimits),
        ("io", ctypes.c_uint64 * 6),
        ("process_memory", ctypes.c_size_t),
        ("job_memory", ctypes.c_size_t),
        ("peak_process", ctypes.c_size_t),
        ("peak_job", ctypes.c_size_t),
    ]


def run_limited(command, megabytes):
    """Exit code and output of `command` with at most `megabytes` of memory."""
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.CreateJobObjectW.restype = ctypes.c_void_p
    kernel.CreateJobObjectW.argtypes = [ctypes.c_void_p, ctypes.c_wchar_p]
    kernel.SetInformationJobObject.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_uint32]
    kernel.AssignProcessToJobObject.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
    kernel.CloseHandle.argtypes = [ctypes.c_void_p]
    limits = ExtendedLimits()
    limits.basic.flags = 0x100  # JOB_OBJECT_LIMIT_PROCESS_MEMORY
    limits.process_memory = megabytes << 20
    job = kernel.CreateJobObjectW(None, None)
    try:
        if not kernel.SetInformationJobObject(job, 9, ctypes.byref(limits), ctypes.sizeof(limits)):
            raise ctypes.WinError(ctypes.get_last_error())
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        if not kernel.AssignProcessToJobObject(job, int(process._handle)):
            process.kill()
            raise ctypes.WinError(ctypes.get_last_error())
        out, err = process.communicate(b"go\n", timeout=300)
    finally:
        kernel.CloseHandle(job)
    return process.returncode, out.strip(), err.strip()


def check(exe, name):
    """What is wrong with the runs of one case, or None."""
    answers = refusals = 0
    for megabytes in MEGABYTES:
        code, out, err = run_limited([exe, name], megabytes)
        if code == 0 and out == ANSWERS[name]:
            answers += 1
        elif code == 1 and err == b"lumen: out of memory":
            refusals += 1
        else:
            return f"{megabytes} MB: exit code {code & 0xFFFFFFFF:#x}, output {out[-60:]!r}, {err[:200]!r}"
    if not answers or not refusals:
        return f"the limits prove nothing: {answers} answers, {refusals} out of memory"
    return None


def main():
    if os.name != "nt":
        print("SKIP: the memory limit of this test is a Windows job object")
        return 0
    failed = 0
    with tempfile.TemporaryDirectory(prefix="lumen-memory-") as folder:
        exe = os.path.join(folder, "limits.exe")
        subprocess.run([compiler(), "build", "--backend", "llvm", SOURCE, "-o", exe], check=True,
                       stdout=subprocess.DEVNULL)
        for name in ANSWERS:
            fault = check(exe, name)
            failed += fault is not None
            print(f"FAIL {name}: {fault}" if fault else f"ok   {name}")
    print(f"RESULT: {len(ANSWERS) - failed} passed, {failed} failed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
