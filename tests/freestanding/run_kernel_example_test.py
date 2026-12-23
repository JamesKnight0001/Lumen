#!/usr/bin/env python3
"""Boots examples/kernel in QEMU and types commands into its shell."""
import os
import queue
import re
import subprocess
import sys
import tempfile
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import hosttools  # noqa: E402

LUMEN = str(hosttools.lumen_bin())
SOURCE = os.path.join(HERE, "..", "..", "examples", "kernel", "main.lm")
# Each command, and a pattern that its whole answer matches.
SESSION = [
    ("help", r"help mem tasks .* halt"),
    ("mem", r"(\d+) of (\d+) frames free, heap has 0 bytes in use"),
    ("pages", r"pages ok"),
    ("heap", r"heap ok"),
    ("heap", r"heap ok"),
    ("nap", r"slept 200 ms"),
    ("work", r"both workers got 1800000030000000"),
    ("tasks", r"0  shell      ready +\d+ turns\n1  worker a   done +\d+ turns\n2  worker b   done +\d+ turns"),
    ("read", r"fault in reader: no page at 0x0000004[0-9a-f]+000, code at 0x[0-9a-f]{8}"),
    ("divide", r"fault in divider: division by zero, code at 0x[0-9a-f]{8}"),
    ("stack", r"fault in digger: stack overflow, code at 0x[0-9a-f]{8}"),
    ("tasks", r"0  shell      ready +\d+ turns\n1  digger     faulted +\d+ turns\n2  worker b   done +\d+ turns"),
    ("bogus", r"unknown command"),
    ("mex\x7fm", r"(\d+) of (\d+) frames free, heap has 0 bytes in use"),
]
# By now the heap and the task stacks have the pages they keep, so doing the
# same work again must leave the same number of free frames.
AGAIN = [SESSION[i] for i in (2, 3, 5, 6, 8, 9, 10, 13)]


class Kernel:
    """A running QEMU, its serial port, and a deadline for each answer."""

    def __init__(self, qemu, elf):
        self.process = subprocess.Popen(
            [str(qemu), "-kernel", elf, "-m", "128M", "-display", "none", "-serial", "stdio", "-monitor", "none",
             "-no-reboot", "-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.bytes = queue.Queue()
        threading.Thread(target=self._pump, daemon=True).start()

    def _pump(self):
        while True:
            b = self.process.stdout.read(1)
            self.bytes.put(b)
            if not b:
                return

    def until(self, mark, seconds=60):
        """The text up to `mark`, or an error with what came instead."""
        text = ""
        deadline = time.monotonic() + seconds
        while not text.endswith(mark):
            try:
                b = self.bytes.get(timeout=max(0.01, deadline - time.monotonic()))
            except queue.Empty:
                sys.exit(f"FAIL: no {mark!r} after {seconds} s, got {text!r}")
            if not b:
                sys.exit(f"FAIL: the kernel stopped, got {text!r}")
            text += b.decode("latin-1")
        return text[:-len(mark)]

    def type(self, line):
        # QEMU on Windows drops carriage returns that it reads from stdin.
        self.process.stdin.write(line.encode("latin-1") + b"\n")
        self.process.stdin.flush()


def session(qemu, elf, label):
    kernel = Kernel(qemu, elf)
    try:
        kernel.until("\r\n> ")
        frames = []
        for command, pattern in SESSION + AGAIN:
            kernel.type(command)
            answer = kernel.until("\r\n> ").partition("\r\n")[2].replace("\r\n", "\n")
            found = re.fullmatch(pattern, answer)
            if not found:
                sys.exit(f"FAIL {label}: {command!r} answered {answer!r}")
            if found.groups():
                frames.append(int(found.group(1)))
        if frames[1] != frames[2]:
            sys.exit(f"FAIL {label}: the second round lost {frames[1] - frames[2]} frames")
        kernel.type("halt")
        kernel.until("halted\r\n")
        code = (kernel.process.wait(timeout=20) - 1) >> 1
        if code != 42:
            sys.exit(f"FAIL {label}: exit {code}")
    finally:
        kernel.process.kill()
    print(f"[PASS] {len(SESSION + AGAIN) + 1} shell commands, {label}")


def main():
    qemu = hosttools.qemu("x86_64")
    with tempfile.TemporaryDirectory(prefix="lumen_kernel_") as tmp:
        elf = os.path.join(tmp, "kernel.elf")
        for optimize in (True, False):
            env = {k: v for k, v in os.environ.items() if k != "LUMEN_NO_OPT"}
            if not optimize:
                env["LUMEN_NO_OPT"] = "1"
            b = subprocess.run([LUMEN, "build", SOURCE, "--kind", "freestanding", "--target", "x86_64-unknown-none",
                                "-o", elf], capture_output=True, text=True, env=env)
            if b.returncode != 0:
                sys.exit(f"FAIL build: {b.stdout}{b.stderr}")
            label = f"optimizer {'on' if optimize else 'off'}"
            print(f"[PASS] built examples/kernel, {label}")
            if qemu is not None:
                session(qemu, elf, label)
    if qemu is None:
        print(hosttools.missing_qemu_line("the kernel example"))


if __name__ == "__main__":
    main()
