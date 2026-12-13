# Freestanding kernels and Windows driver images

`--kind freestanding` compiles a restricted language subset through LLVM, without the hosted C runtime, libc or garbage collector. Choose the target explicitly when checking, emitting IR or building.

| Target | Entry point | Output | Toolchain |
|---|---|---|---|
| `i686-unknown-none` (default) | `fn entry() -> i64` | 32-bit x86 Multiboot ELF | Clang, `objcopy`, and ELF LLD |
| `x86_64-unknown-none` | `fn kmain() -> i64` (or `entry`) | 64-bit x86-64 long-mode Multiboot ELF | Clang and ELF LLD |
| `aarch64-unknown-none` | `fn kmain() -> i64` (or `entry`) | 64-bit AArch64 bare-metal ELF | Clang and ELF LLD |
| `x86_64-pc-windows-msvc` | `DriverEntry` with the Windows entry signature | x86-64 Windows PE32+ native-subsystem image (`.sys`) | Clang, COFF LLD, and optional `ntoskrnl.lib` |
| `x86_64-unknown-uefi` | `efi_main(handle: ptr, st: ptr) -> i64` | x86-64 UEFI PE32+ EFI application (`.efi`) | Clang and COFF LLD (`lld-link /SUBSYSTEM:EFI_APPLICATION`) |

## A bootable i686 example

Save this as `kernel.lm`. It initializes the COM1 UART, writes `OK` to the serial port and VGA text memory, and returns `21` to the startup code.

```lumen
const COM1: i64 = 0x3F8
const VGA_BASE: i64 = 0xB8000

unsafe fn serial_putc(ch: i64) -> i64:
    while (io.in8(COM1 + 5) & 0x20) == 0:
        cpu.pause()
    io.out8(COM1, ch)
    return 0

fn entry() -> i64:
    unsafe:
        io.out8(COM1 + 1, 0)
        io.out8(COM1 + 3, 0x80)
        io.out8(COM1, 3)
        io.out8(COM1 + 1, 0)
        io.out8(COM1 + 3, 3)
        serial_putc(79)
        serial_putc(75)
        let vga: *u16 = VGA_BASE
        vga[0] = 0x0F4F
        vga[1] = 0x0F4B
    return 21
```

```powershell
lumen check kernel.lm --kind freestanding --target i686-unknown-none
lumen build kernel.lm --kind freestanding --target i686-unknown-none -o kernel.elf
qemu-system-i386 -kernel kernel.elf -display none -monitor none -serial stdio -device isa-debug-exit,iobase=0xf4,iosize=0x04
```

The CLI links the generated LLVM module with a Multiboot header and `_start` stub. The stub sets a 64 KiB stack, calls `entry` and writes its result to the QEMU debug-exit port. With that device enabled, the process exits with `(value << 1) | 1`. For this example the serial output is `OK` and PowerShell’s `$LASTEXITCODE` is `43`.

## A Windows image with DriverEntry

Save this as `driver.lm`. The two pointers represent the OS-supplied driver object and registry path. Returning an `i32` matches the width of Windows `NTSTATUS`. This minimal entry point returns success and leaves the supplied objects untouched.

```lumen
export fn DriverEntry(driver_object: ptr, registry_path: ptr) -> i32:
    return 0
```

```powershell
lumen check driver.lm --kind freestanding --target x86_64-pc-windows-msvc
lumen build driver.lm --kind freestanding --target x86_64-pc-windows-msvc -o driver.sys
objdump -p driver.sys
```

The PE header identifies an x86-64 native-subsystem image with an entry address. The CLI links the generated object with `/DRIVER`, `/SUBSYSTEM:NATIVE`, `/ENTRY:DriverEntry`, `/NODEFAULTLIB`, `/MACHINE:X64` and `/Brepro`. Keep the resulting `.ll` to inspect the entry wrapper. The build produces the image only. Driver installation packages, signing, load/unload tests and Driver Verifier are separate Windows driver-development steps.

For Windows kernel drivers using WDK APIs (`DbgPrint`, `ExAllocatePool2`, `ExFreePoolWithTag`, `IoCreateDevice`, etc.), declare `extern "C" from "ntoskrnl.exe":` and pass `--link-lib ntoskrnl.lib` (plus `--driver-entry CustomEntry` if overriding `/ENTRY`) to `lumen build --kind freestanding --target x86_64-pc-windows-msvc`. A hosted DLL uses a different ABI. [Hosted libraries](dlls.md)

## What the subset accepts

Use full-width 64-bit (and fixed-width `i8..i64`, `u8..u64`, `f32`, `f64`) integer, pointer, and function-pointer (`&fn`) types, stack `repr(C)` / `repr(C, packed)` / `repr(C, align(N))` structs and `union`s with `impl` methods, module `static [mut]` globals, `b"..."` / `u"..."` null-terminated byte and UTF-16 strings, `zeroed()`, `if`/`while`/`for ... in a..b`, `@naked` / `@interrupt` / `@inline` / `@section("...")` function attributes, `asm(...)`, and `extern` FFI blocks.

- `io.in8`, `io.in16`, `io.in32`, `io.out8`, `io.out16`, `io.out32` read and write x86 I/O ports.
- `cpu.hlt`, `cpu.cli`, `cpu.sti`, `cpu.pause`, `cpu.rdtsc`, `cpu.rdmsr`, `cpu.wrmsr`, `cpu.read_cr0..4`, `cpu.write_cr0/3/4`, `cpu.invlpg`, `cpu.lgdt`, `cpu.lidt`, `cpu.cpuid` lower to bare-metal control instructions.
- `atomic.*` lowers to LLVM hardware atomic instructions (`atomicrmw` / `cmpxchg` / `fence`).
- Typed memory reads and writes, volatile fields, `as` casts, and byte pointer math work on caller-supplied storage; managed heap objects, lists, maps, closures, and `try`/`catch` remain rejected in freestanding mode.

To inspect the lowered IR without linking, run `lumen emit kernel.lm --kind freestanding --target i686-unknown-none`.
