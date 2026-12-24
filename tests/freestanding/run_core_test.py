#!/usr/bin/env python3
"""Boots kernels that use the `core` module and 64-bit arithmetic, on x86-64 and
i686, with the optimizer on and off, and links `core` for the other targets."""
import os
import subprocess
import sys
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import hosttools  # noqa: E402

LUMEN = str(hosttools.lumen_bin())
KERNELS = [("core_text.lm", "CORE-OK"), ("unsigned_math.lm", "OK"), ("structs.lm", "OK"), ("local_types.lm", "OK")]
MACHINES = [("x86_64-unknown-none", "x86_64", "kmain"), ("i686-unknown-none", "i386", "entry")]
# A 4 KiB array and text formatting, to link where the test cannot boot.
LINKED = """
import core
static mut ROOM: [u8; 40] = zeroed()
export fn {entry}:
    let b: [u8; 4096] = zeroed()
    let t: core.Text = core.text(&ROOM[0], 40)
    t.int(b[9] as i64)
    return 0
"""
LINK_ONLY = [
    ("aarch64-unknown-none", "elf", "kmain() -> i64"),
    ("x86_64-unknown-uefi", "efi", "efi_main(image: ptr, table: ptr) -> i64"),
    ("aarch64-unknown-uefi", "efi", "efi_main(image: ptr, table: ptr) -> i64"),
    ("x86_64-pc-windows-msvc", "sys", "DriverEntry(object: ptr, path: ptr) -> i32"),
]


def build(source, target, out, optimize=True):
    env = dict(os.environ)
    env.pop("LUMEN_NO_OPT", None)
    if not optimize:
        env["LUMEN_NO_OPT"] = "1"
    b = subprocess.run([LUMEN, "build", source, "--kind", "freestanding", "--target", target, "-o", out],
                       capture_output=True, text=True, env=env)
    if b.returncode != 0 or not os.path.exists(out):
        sys.exit(f"FAIL build {os.path.basename(source)} for {target}:\n{b.stdout}{b.stderr}")


def boot(qemu, elf):
    """The serial output and what the kernel returned."""
    q = subprocess.run(
        [str(qemu), "-kernel", elf, "-m", "128M", "-display", "none", "-serial", "stdio", "-no-reboot",
         "-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"], capture_output=True, text=True, timeout=30)
    return q.stdout, (q.returncode - 1) >> 1


def main():
    with tempfile.TemporaryDirectory(prefix="lumen_core_") as tmp:
        for target, ext, entry in LINK_ONLY:
            source = os.path.join(tmp, "linked.lm")
            with open(source, "w") as f:
                f.write(LINKED.format(entry=entry))
            build(source, target, os.path.join(tmp, f"{target}.{ext}"))
            print(f"[PASS] core links for {target}")
        for target, machine, entry in MACHINES:
            qemu = hosttools.qemu(machine)
            for name, expected in KERNELS:
                with open(os.path.join(HERE, name)) as f:
                    text = f.read().replace("fn kmain()", f"fn {entry}()")
                source = os.path.join(tmp, name)
                with open(source, "w") as f:
                    f.write(text)
                for optimize in (True, False):
                    elf = os.path.join(tmp, "kernel.elf")
                    build(source, target, elf, optimize)
                    if qemu is None:
                        continue
                    serial, code = boot(qemu, elf)
                    label = f"{name} on {target}, optimizer {'on' if optimize else 'off'}"
                    if code != 42 or expected not in serial:
                        sys.exit(f"FAIL {label}: exit {code}, serial {serial!r}")
                    print(f"[PASS] {label}")
            if qemu is None:
                print(hosttools.missing_qemu_line(f"the core kernels for {target}"))


if __name__ == "__main__":
    main()
