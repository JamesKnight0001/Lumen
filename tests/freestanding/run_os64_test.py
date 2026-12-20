#!/usr/bin/env python3
"""Freestanding v2 test: boots x86_64-unknown-none kernel in QEMU, plus compiles aarch64-unknown-none & x86_64-unknown-uefi."""
import os
import subprocess
import sys
import tempfile

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import hosttools  # noqa: E402

LUMEN = str(hosttools.lumen_bin())
QEMU_PATH = hosttools.qemu("x86_64")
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


def build(src, target, out, what):
    b = subprocess.run(
        [LUMEN, "build", src, "--kind", "freestanding", "--target", target, "-o", out],
        capture_output=True, text=True,
    )
    if b.returncode != 0 or not os.path.exists(out):
        print(f"FAIL build {what}:", b.stdout, b.stderr)
        sys.exit(1)


def boot(elf, timeout):
    """Run a kernel in QEMU; isa-debug-exit returns (kmain_ret << 1) | 1."""
    q = subprocess.run(
        [str(QEMU_PATH), "-kernel", elf, "-m", "128M", "-display", "none", "-serial", "stdio",
         "-no-reboot", "-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"],
        capture_output=True, text=True, timeout=timeout,
    )
    return q, (q.returncode - 1) >> 1


def main():
    # Each run writes into its own temporary folder.
    with tempfile.TemporaryDirectory(prefix="lumen_os64_") as tmp:
        elf = os.path.join(tmp, "os64.elf")
        build(SRC, "x86_64-unknown-none", elf, "x86_64-unknown-none")
        print("[PASS] built x86_64-unknown-none kernel")

        # Interrupts: IDT with an @interrupt breakpoint handler (int3) and a
        # PIT timer handler on IRQ0 remapped through the PIC to vector 32.
        irq_elf = os.path.join(tmp, "irq.elf")
        build(IRQ_SRC, "x86_64-unknown-none", irq_elf, "interrupt kernel")
        print("[PASS] built interrupt kernel")

        # Preemptive multitasking: timer-driven context switches between
        # kmain and two tasks, each with its own stack.
        tasks_elf = os.path.join(tmp, "tasks.elf")
        build(TASKS_SRC, "x86_64-unknown-none", tasks_elf, "multitasking kernel")
        print("[PASS] built multitasking kernel")

        arm_lm = os.path.join(tmp, "os_arm64.lm")
        arm_elf = os.path.join(tmp, "os_arm64.elf")
        with open(arm_lm, "w") as f:
            f.write(ARM64_SRC)
        build(arm_lm, "aarch64-unknown-none", arm_elf, "aarch64-unknown-none")
        print("[PASS] built aarch64-unknown-none ELF kernel")

        uefi_lm = os.path.join(tmp, "uefi_app.lm")
        uefi_efi = os.path.join(tmp, "uefi_app.efi")
        with open(uefi_lm, "w") as f:
            f.write(UEFI_SRC)
        build(uefi_lm, "x86_64-unknown-uefi", uefi_efi, "x86_64-unknown-uefi")
        print("[PASS] built x86_64-unknown-uefi .efi image")

        if QEMU_PATH is None:
            print(hosttools.missing_qemu_line("the 64-bit kernel boot, interrupt and task checks"))
            return

        q, decoded = boot(elf, 15)
        if "LUMEN-OS64" not in q.stdout or decoded != 42:
            print(f"FAIL QEMU x86_64 boot: rc={q.returncode} (decoded={decoded}) stdout={q.stdout!r} stderr={q.stderr!r}")
            sys.exit(1)
        print(f"[PASS] QEMU booted 64-bit kernel: serial='LUMEN-OS64', kmain exit={decoded}")

        q, decoded = boot(irq_elf, 20)
        if "BREAK-OK" not in q.stdout or "TIMER-OK" not in q.stdout or decoded != 42:
            print(f"FAIL QEMU interrupt kernel: rc={q.returncode} (decoded={decoded}) stdout={q.stdout!r}")
            sys.exit(1)
        print("[PASS] QEMU interrupt kernel: int3 breakpoint handler x3, 20 PIT timer IRQs")

        q, decoded = boot(tasks_elf, 20)
        if "SWITCH-OK" not in q.stdout or decoded != 42:
            print(f"FAIL QEMU multitasking kernel: rc={q.returncode} (decoded={decoded}) stdout={q.stdout!r}")
            sys.exit(1)
        print("[PASS] QEMU multitasking kernel: 60 timer-driven switches across 3 stacks")


if __name__ == "__main__":
    main()
