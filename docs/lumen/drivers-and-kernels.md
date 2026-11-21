# Bare-Metal Kernels and Windows Kernel Drivers

Lumen's `--kind freestanding` mode compiles systems code with **no C runtime, no libc, and no garbage collector**. Values in freestanding mode are unboxed native machine words (`i64`, `i32`, `u8`, `*T`), and hardware intrinsics (`io.*`, `cpu.*`, volatile MMIO, and raw pointers) compile directly to machine instructions.

Two freestanding targets are supported out of the box:

1. **`i686-unknown-none`**: 32-bit x86 Multiboot bare-metal ELF kernels (bootable directly in QEMU or GRUB).
2. **`x86_64-pc-windows-msvc`**: 64-bit Windows NT native `.sys` kernel drivers (`PE32+`, `Subsystem: 1 (NT native)`, linked with `lld-link /DRIVER /SUBSYSTEM:NATIVE /NODEFAULTLIB`).

---

## 1. Bare-Metal x86 Kernels (`--target i686-unknown-none`)

In `i686-unknown-none` mode, `lumenc` emits a Multiboot-compliant `_start` trampoline, allocates a 16 KiB kernel stack, and calls your `export fn kernel_main() -> i64`. When `kernel_main` returns an exit code `code`, the trampoline writes `code` to QEMU's `isa-debug-exit` port (`0xf4`) and halts.

### Hardware Port I/O (`io.*`) and CPU Control (`cpu.*`)

| Intrinsic | Lowered Instruction | Description |
|---|---|---|
| `io.in8(port)` | `inb %dx, %al` | Read 1 byte (`u8`) from x86 I/O port |
| `io.in16(port)` | `inw %dx, %ax` | Read 16-bit word (`u16`) from x86 I/O port |
| `io.in32(port)` | `inl %dx, %eax` | Read 32-bit dword (`u32`) from x86 I/O port |
| `io.out8(port, val)` | `outb %al, %dx` | Write 1 byte (`u8`) to x86 I/O port |
| `io.out16(port, val)` | `outw %ax, %dx` | Write 16-bit word (`u16`) to x86 I/O port |
| `io.out32(port, val)` | `outl %eax, %dx` | Write 32-bit dword (`u32`) to x86 I/O port |
| `cpu.pause()` | `pause` | Spin-wait loop hint |
| `cpu.cli()` | `cli` | Disable maskable hardware interrupts |
| `cpu.sti()` | `sti` | Enable maskable hardware interrupts |
| `cpu.hlt()` | `hlt` | Halt CPU until next interrupt |

### Example: UART COM1 Serial & VGA Text-Mode Kernel

```lumen
const COM1: i64 = 0x3F8
const VGA_BASE: i64 = 0xB8000

unsafe fn serial_putc(ch: i64) -> i64:
    # Wait for UART Transmit Holding Register Empty (bit 5 of Line Status Reg)
    while (io.in8(COM1 + 5) & 0x20) == 0:
        cpu.pause()
    io.out8(COM1, ch)
    return 0

export fn kernel_main() -> i64:
    unsafe:
        # Initialize 16550A UART on COM1
        io.out8(COM1 + 1, 0x00)
        io.out8(COM1 + 3, 0x80)
        io.out8(COM1 + 0, 0x03)
        io.out8(COM1 + 1, 0x00)
        io.out8(COM1 + 3, 0x03)

        # Write 'O', 'K' to COM1 and VGA text buffer
        serial_putc(79)
        serial_putc(75)
        let vga: *u16 = VGA_BASE
        vga[0] = 0x0F4F
        vga[1] = 0x0F4B
    return 21
```

Build and boot in QEMU:

```sh
lumen build kernel.lm --kind freestanding --target i686-unknown-none -o kernel.elf
qemu-system-i386 -kernel kernel.elf -display none -serial stdio -device isa-debug-exit,iobase=0xf4,iosize=0x04
```

---

## 2. Windows Native Kernel Drivers (`--target x86_64-pc-windows-msvc`)

When targeting `x86_64-pc-windows-msvc` with `--kind freestanding`, Lumen emits a native 64-bit Windows kernel driver (`.sys`) using the Microsoft x64 calling convention (`rcx`, `rdx`, `r8`, `r9`) and links it with `lld-link.exe`:

- `/DRIVER`
- `/SUBSYSTEM:NATIVE`
- `/NODEFAULTLIB`
- `/ENTRY:DriverEntry`
- `/MACHINE:X64`
- `/Brepro` (deterministic PE header timestamps)

### Example: Windows `.sys` Driver Skeleton

```lumen
const STATUS_SUCCESS: i64 = 0

repr(C)
struct UnicodeString:
    length: u16
    max_length: u16
    pad: u32
    buffer: *u16

repr(C)
struct DriverObject:
    typ: i16
    size: i16
    pad: u32
    device_object: *u8
    flags: u32
    pad2: u32
    driver_start: *u8
    driver_size: u32
    pad3: u32
    driver_section: *u8
    driver_extension: *u8
    driver_name: UnicodeString

export fn DriverEntry(driver_obj: *DriverObject, reg_path: *UnicodeString) -> i64:
    unsafe:
        if driver_obj != 0:
            let _sz = driver_obj.size
        if reg_path != 0:
            let _len = reg_path.length
    return STATUS_SUCCESS
```

Build the `.sys` image:

```sh
lumen build driver.lm --kind freestanding --target x86_64-pc-windows-msvc -o driver.sys
```

The bundled `lumen-llvm` toolchain in `%LOCALAPPDATA%\Lumen\llvm\bin` includes `clang.exe` and `lld-link.exe`, so building `.sys` drivers requires no external WDK linker installation. (Loading a `.sys` driver into Windows still requires test-signing and a test VM.)
