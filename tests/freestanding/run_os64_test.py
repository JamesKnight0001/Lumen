#!/usr/bin/env python3
"""Freestanding v2 test: boots x86_64-unknown-none kernel in QEMU, plus compiles aarch64-unknown-none & x86_64-unknown-uefi."""
import os
import subprocess
import sys
import tempfile

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
LUMEN = os.path.join(ROOT, "compiler", "target", "debug", "lumen.exe")
QEMU = r"C:\msys64\mingw64\bin\qemu-system-x86_64.exe"
SRC = os.path.join(os.path.dirname(__file__), "os64_kernel.lm")
IRQ_SRC = os.path.join(os.path.dirname(__file__), "os64_interrupts.lm")
TASKS_SRC = os.path.join(os.path.dirname(__file__), "os64_tasks.lm")

UEFI_SRC = """
export fn efi_main(image_handle: ptr, system_table: ptr) -> i64:
    return 0
"""

ARM64_SRC = """
static mut TICKS: u64 = 1u64

repr(C) struct Uart:
    volatile dr: u32

export fn kmain() -> i64:
    unsafe:
        let u: *Uart = 0x09000000 as *Uart
        u.dr = 65u32
        cpu.pause()
        mem.fence()
    let x: u64 = atomic.add_u64(&TICKS, 2u64)
    return (0xDEAD_0000_0000_0000u64 >> 48) as i64 + x as i64
"""


def main():
    with tempfile.TemporaryDirectory() as tmp:
        elf = os.path.join(tmp, "os64.elf")
        b = subprocess.run(
            [LUMEN, "build", SRC, "--kind", "freestanding", "--target", "x86_64-unknown-none", "-o", elf],
            capture_output=True, text=True,
        )
        if b.returncode != 0:
            print("FAIL build x86_64-unknown-none:", b.stdout, b.stderr)
            sys.exit(1)
        print("[PASS] built x86_64-unknown-none kernel")

        if not os.path.exists(QEMU):
            print("ERROR: qemu-system-x86_64.exe not found")
            sys.exit(2)
        q = subprocess.run(
            [
                QEMU,
                "-kernel", elf,
                "-m", "128M",
                "-display", "none",
                "-serial", "stdio",
                "-no-reboot",
                "-device", "isa-debug-exit,iobase=0xf4,iosize=0x04",
            ],
            capture_output=True, text=True, timeout=15,
        )
        # QEMU isa-debug-exit returns (kmain_ret << 1) | 1
        decoded = (q.returncode - 1) >> 1
        if "LUMEN-OS64" not in q.stdout or decoded != 42:
            print(f"FAIL QEMU x86_64 boot: rc={q.returncode} (decoded={decoded}) stdout={q.stdout!r} stderr={q.stderr!r}")
            sys.exit(1)
        print(f"[PASS] QEMU booted 64-bit kernel: serial='LUMEN-OS64', kmain exit={decoded}")

        # Interrupts: IDT with an @interrupt breakpoint handler (int3) and a
        # PIT timer handler on IRQ0 remapped through the PIC to vector 32.
        irq_elf = os.path.join(tmp, "irq.elf")
        b = subprocess.run(
            [LUMEN, "build", IRQ_SRC, "--kind", "freestanding", "--target", "x86_64-unknown-none", "-o", irq_elf],
            capture_output=True, text=True,
        )
        if b.returncode != 0:
            print("FAIL build interrupt kernel:", b.stdout, b.stderr)
            sys.exit(1)
        q = subprocess.run(
            [QEMU, "-kernel", irq_elf, "-m", "128M", "-display", "none", "-serial", "stdio",
             "-no-reboot", "-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"],
            capture_output=True, text=True, timeout=20,
        )
        decoded = (q.returncode - 1) >> 1
        if "BREAK-OK" not in q.stdout or "TIMER-OK" not in q.stdout or decoded != 42:
            print(f"FAIL QEMU interrupt kernel: rc={q.returncode} (decoded={decoded}) stdout={q.stdout!r}")
            sys.exit(1)
        print("[PASS] QEMU interrupt kernel: int3 breakpoint handler x3, 20 PIT timer IRQs")

        # Preemptive multitasking: timer-driven context switches between
        # kmain and two tasks, each with its own stack.
        tasks_elf = os.path.join(tmp, "tasks.elf")
        b = subprocess.run(
            [LUMEN, "build", TASKS_SRC, "--kind", "freestanding", "--target", "x86_64-unknown-none", "-o", tasks_elf],
            capture_output=True, text=True,
        )
        if b.returncode != 0:
            print("FAIL build multitasking kernel:", b.stdout, b.stderr)
            sys.exit(1)
        q = subprocess.run(
            [QEMU, "-kernel", tasks_elf, "-m", "128M", "-display", "none", "-serial", "stdio",
             "-no-reboot", "-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"],
            capture_output=True, text=True, timeout=20,
        )
        decoded = (q.returncode - 1) >> 1
        if "SWITCH-OK" not in q.stdout or decoded != 42:
            print(f"FAIL QEMU multitasking kernel: rc={q.returncode} (decoded={decoded}) stdout={q.stdout!r}")
            sys.exit(1)
        print("[PASS] QEMU multitasking kernel: 60 timer-driven switches across 3 stacks")

        # Verify aarch64-unknown-none ELF build
        arm_lm = os.path.join(tmp, "os_arm64.lm")
        arm_elf = os.path.join(tmp, "os_arm64.elf")
        with open(arm_lm, "w") as f:
            f.write(ARM64_SRC)
        a = subprocess.run(
            [LUMEN, "build", arm_lm, "--kind", "freestanding", "--target", "aarch64-unknown-none", "-o", arm_elf],
            capture_output=True, text=True,
        )
        if a.returncode != 0 or not os.path.exists(arm_elf):
            print("FAIL build aarch64-unknown-none:", a.stdout, a.stderr)
            sys.exit(1)
        print("[PASS] built aarch64-unknown-none ELF kernel")

        # Verify x86_64-unknown-uefi .efi build
        uefi_lm = os.path.join(tmp, "uefi_app.lm")
        uefi_efi = os.path.join(tmp, "uefi_app.efi")
        with open(uefi_lm, "w") as f:
            f.write(UEFI_SRC)
        u = subprocess.run(
            [LUMEN, "build", uefi_lm, "--kind", "freestanding", "--target", "x86_64-unknown-uefi", "-o", uefi_efi],
            capture_output=True, text=True,
        )
        if u.returncode != 0 or not os.path.exists(uefi_efi):
            print("FAIL build x86_64-unknown-uefi:", u.stdout, u.stderr)
            sys.exit(1)
        print("[PASS] built x86_64-unknown-uefi .efi image")


if __name__ == "__main__":
    main()
