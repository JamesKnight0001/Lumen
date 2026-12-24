#!/usr/bin/env python3
"""Boots examples/kernel in QEMU and types commands into its shell."""
import os
import queue
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import fat16  # noqa: E402
import hosttools  # noqa: E402

LUMEN = str(hosttools.lumen_bin())
KERNEL = os.path.join(HERE, "..", "..", "examples", "kernel")
TEXT = "The disk works.\n"
PROGRAMS = ("hello", "show", "family", "save", "storage", "trespass", "patch", "seize", "spin")
FREESTANDING = ("--kind", "freestanding", "--target", "x86_64-unknown-none")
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
    ("files", r"(?:(?:readme|broken|" + "|".join(PROGRAMS) + r")\.(?:elf|txt) +\d+ bytes\n?){11}"),
    ("run show README.txt", TEXT.strip()),
    ("run show nothing.txt", r"cannot read the file"),
    ("run family two words", TEXT + r"fault in patch: not allowed at .*\nfamily done"),
    ("run readme", r"no such program"),
    ("run broken", r"cannot load the program"),
    ("run hello", r"hello from user mode, 42 and 1000, slept 50 ms"),
    ("run trespass", r"the kernel does not print its memory\nreading it directly\n"
                     r"fault in trespass: not allowed at 0x0000000000100000, code at 0x0000008000[0-9a-f]{6}"),
    ("run patch", r"fault in patch: not allowed at 0x0000008000[0-9a-f]{6}, code at 0x0000008000[0-9a-f]{6}"),
    ("run seize", r"fault in seize: vector 13, code at 0x0000008000[0-9a-f]{6}"),
    ("run spin", r"stopped after 1 s"),
    ("run nothing", r"no such program"),
    ("bogus", r"unknown command"),
    ("mex\x7fm", r"(\d+) of (\d+) frames free, heap has 0 bytes in use"),
]
# By now the heap and the task stacks have the pages they keep, so doing the
# same work again must leave the same number of free frames.
AGAIN = [entry for entry in SESSION[2:] if entry[0] not in ("tasks", "bogus")]
# Commands that fault, with the function and the line of shell.lm that does it.
# The digger faults where its last call needs stack, which may be any line.
FAULTS = [
    ("read", "bad_reader", "WORK[0] = p[0] as u64"),
    ("divide", "divider", "WORK[0] = 1u64 / WORK[1]"),
    ("stack", "dig", None),
]


class Kernel:
    """A running QEMU, its serial port, and a deadline for each answer."""

    def __init__(self, qemu, elf, disk=None, keep=False):
        drive = ["-drive", f"file={disk},format=raw,if=ide,snapshot={'off' if keep else 'on'}"] if disk else []
        self.process = subprocess.Popen(
            [str(qemu), "-kernel", elf, "-m", "128M", "-display", "none", "-serial", "stdio", "-monitor", "none",
             "-no-reboot", "-device", "isa-debug-exit,iobase=0xf4,iosize=0x04", *drive],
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
        # QEMU on Windows drops carriage returns that it reads from stdin, and
        # bytes that come while the serial port has 14 unread. So wait for the
        # echo of a long line's start.
        while len(line) > 8:
            self._send(line[:8])
            self.until(line[:8])
            line = line[8:]
        self._send(line + "\n")

    def _send(self, text):
        self.process.stdin.write(text.encode("latin-1"))
        self.process.stdin.flush()


def disks_without_files(qemu, elf, tmp):
    """No disk, and disks whose contents make no sense."""
    boot = bytearray(1 << 20)
    boot[510:512] = b"\x55\xaa"
    own = os.path.join(tmp, "odd.img")
    # Zeros, a partition outside the disk, a file system larger than the disk.
    partition = bytearray(boot)
    partition[450] = 6
    partition[454:458] = b"\xff\xff\xff\x7f"
    system = bytearray(boot)
    system[11:26] = b"\x00\x02\x01\x01\x00\x02\x00\x02\x00\x50\xf8\x50\x00\x00\x00"
    system[512 * 161:512 * 161 + 32] = b"A       ELF" + bytes(15) + b"\xff\x4f\xff\xff\x00\x00"
    for contents, files, run in ((None, "no FAT16 disk", "no such program"),
                                 (boot, "no FAT16 disk", "no such program"),
                                 (partition, "no FAT16 disk", "no such program"),
                                 (system, r"a.elf +65535 bytes", "cannot load the program")):
        if contents:
            with open(own, "wb") as f:
                f.write(contents)
        kernel = Kernel(qemu, elf, own if contents else None)
        try:
            kernel.until("\r\n> ")
            for command, pattern in (("files", files), ("run a", run), ("mem", r".*, heap has 0 bytes in use")):
                kernel.type(command)
                answer = kernel.until("\r\n> ").partition("\r\n")[2]
                if not re.fullmatch(pattern, answer):
                    sys.exit(f"FAIL: {command!r} with an odd disk answered {answer!r}")
        finally:
            kernel.process.kill()
            kernel.process.wait()
    print("[PASS] no disk, and three disks that make no sense")


def written_files(qemu, elf, folder, tmp, label):
    """Write files, check the disk without the kernel, and start it again."""
    files = {"readme.txt": TEXT.encode()}
    for name in ("show", "save", "storage"):
        with open(os.path.join(folder, name + ".elf"), "rb") as f:
            files[name + ".elf"] = f.read()
    image = os.path.join(tmp, "written.img")
    with open(image, "wb") as f:
        f.write(fat16.make(files))
    first = [("run storage", "storage done"), ("run save note.txt buy milk", "saved"),
             ("run save README.txt new text", "saved"), ("run save a/b.txt x", "cannot write the file")]
    again = [("run show note.txt", "buy milk"), ("run show readme.txt", "new text"), ("run storage", "storage done")]
    for commands in (first, again):
        kernel = Kernel(qemu, elf, image, keep=True)
        try:
            kernel.until("\r\n> ")
            for command, expected in commands:
                kernel.type(command)
                answer = kernel.until("\r\n> ").partition("\r\n")[2]
                if answer != expected:
                    sys.exit(f"FAIL {label}: {command!r} answered {answer!r}")
            kernel.type("halt")
            kernel.until("halted\r\n")
            kernel.process.wait(timeout=20)
        finally:
            kernel.process.kill()
            kernel.process.wait()
        with open(image, "rb") as f:
            found = fat16.read(f.read())
        numbers = bytes((i * 7 + i // 512) & 255 for i in range(200000))
        wanted = {**files, "readme.txt": b"new text\n", "note.txt": b"buy milk\n",
                  "large.bin": numbers, "again.bin": numbers[:5019]}
        if found != wanted:
            sys.exit(f"FAIL {label}: the disk has {[(k, len(v)) for k, v in found.items()]}")
    print(f"[PASS] files written, checked and read after a restart, {label}")


def full_disk(qemu, elf, folder, tmp):
    """A write that does not fit changes nothing."""
    with open(os.path.join(folder, "storage.elf"), "rb") as f:
        files = {"storage.elf": f.read()}
    files["large.bin"] = b"old"
    files["filler.bin"] = bytes((fat16.CLUSTERS - 60) * fat16.SECTOR)
    image = os.path.join(tmp, "full.img")
    with open(image, "wb") as f:
        f.write(fat16.make(files))
    kernel = Kernel(qemu, elf, image, keep=True)
    try:
        kernel.until("\r\n> ")
        kernel.type("run storage")
        answer = kernel.until("\r\n> ")
        kernel.type("halt")
        kernel.until("halted\r\n")
        kernel.process.wait(timeout=20)
    finally:
        kernel.process.kill()
        kernel.process.wait()
    with open(image, "rb") as f:
        found = fat16.read(f.read())
    if "wrong: large\r\n" not in answer or found["large.bin"] != b"old" or found["filler.bin"] != files["filler.bin"]:
        sys.exit(f"FAIL: a full disk gave {answer!r}")
    print("[PASS] a write that does not fit changes nothing")


def session(qemu, elf, disk, label):
    kernel = Kernel(qemu, elf, disk)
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
        kernel.process.wait()
    print(f"[PASS] {len(SESSION + AGAIN) + 1} shell commands, {label}")


def fault_lines(qemu, tmp):
    """With `-g`, the address in a fault report leads to the line of the source."""
    addr2line = shutil.which("addr2line") or shutil.which("llvm-addr2line")
    elf = os.path.join(tmp, "debug.elf")
    build("main.lm", elf, dict(os.environ), "-g")
    print("[PASS] built examples/kernel with -g")
    if qemu is None or addr2line is None:
        print(f"[SKIP] lines of kernel faults: {'QEMU' if qemu is None else 'addr2line'} is not installed")
        return
    kernel = Kernel(qemu, elf)
    try:
        kernel.until("\r\n> ")
        for command, function, wanted in FAULTS:
            kernel.type(command)
            answer = kernel.until("\r\n> ")
            address = re.search(r"code at (0x[0-9a-f]+)", answer)
            if not address:
                sys.exit(f"FAIL: {command!r} answered {answer!r}")
            place = subprocess.run([addr2line, "-f", "-e", elf, address.group(1)], capture_output=True, text=True).stdout
            found = re.fullmatch(r"(\S+)\s+(.*shell\.lm):(\d+)\s*(?:\(.*)?", place.strip())
            # A function that C can call has its code in `name.body`.
            if not found or found.group(1).removesuffix(".body") != function:
                sys.exit(f"FAIL: the fault of {command!r} is at {place!r}, not in {function}")
            with open(os.path.join(KERNEL, "shell.lm"), encoding="utf-8") as f:
                line = f.read().splitlines()[int(found.group(3)) - 1].strip()
            if wanted is not None and line != wanted:
                sys.exit(f"FAIL: the fault of {command!r} is at {line!r}, not at {wanted!r}")
    finally:
        kernel.process.kill()
        kernel.process.wait()
    print(f"[PASS] {len(FAULTS)} kernel faults lead to their source lines")


def build(source, out, env, *options):
    b = subprocess.run([LUMEN, "build", os.path.join(KERNEL, source), *FREESTANDING, *options, "-o", out],
                       capture_output=True, text=True, env=env)
    if b.returncode != 0:
        sys.exit(f"FAIL build of {source}: {b.stdout}{b.stderr}")


def main():
    qemu = hosttools.qemu("x86_64")
    with tempfile.TemporaryDirectory(prefix="lumen_kernel_") as tmp:
        elf = os.path.join(tmp, "kernel.elf")
        for optimize in (True, False):
            env = {k: v for k, v in os.environ.items() if k != "LUMEN_NO_OPT"}
            if not optimize:
                env["LUMEN_NO_OPT"] = "1"
            build("main.lm", elf, env)
            # QEMU shows a folder as a FAT16 disk. It holds only the results, so
            # the files that the build leaves next to them are elsewhere.
            disk = os.path.join(tmp, "disk")
            os.makedirs(disk, exist_ok=True)
            for name in PROGRAMS:
                out = os.path.join(tmp, name + ".elf")
                build(f"programs/{name}.lm", out, env, "--no-start-stub", "--entry", "start",
                      "--mcmodel", "large", "--linker-script", os.path.join(KERNEL, "programs", "program.ld"))
                shutil.copy(out, disk)
            with open(os.path.join(disk, "readme.txt"), "w", newline="") as f:
                f.write(TEXT)
            with open(os.path.join(disk, "broken.elf"), "wb") as f:
                f.write(b"\x7fELF\x02\x01" + b"\xff" * 3000)
            label = f"optimizer {'on' if optimize else 'off'}"
            print(f"[PASS] built examples/kernel and {len(PROGRAMS)} programs, {label}")
            if qemu is not None:
                session(qemu, elf, "fat:16:" + disk.replace(os.sep, "/"), label)
                written_files(qemu, elf, disk, tmp, label)
        if qemu is not None:
            full_disk(qemu, elf, disk, tmp)
            disks_without_files(qemu, elf, tmp)
        fault_lines(qemu, tmp)
    if qemu is None:
        print(hosttools.missing_qemu_line("the kernel example"))


if __name__ == "__main__":
    main()
