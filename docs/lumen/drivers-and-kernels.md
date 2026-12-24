# Freestanding kernels and Windows driver images

`--kind freestanding` compiles a restricted language subset through LLVM, without the hosted C runtime, libc or garbage collector. Choose the target explicitly when checking, emitting IR or building.

Hosted Lumen programs can call user-mode native libraries through C FFI, but those calls must match the library ABI; an incorrect declaration can corrupt memory or crash the process. Disconnect native callbacks before calling `cffi.callback_free`. Freestanding driver images do not gain hosted FFI support from this feature.

| Target | Entry point | Output | Toolchain |
|---|---|---|---|
| `i686-unknown-none` (default) | `fn entry() -> i64` | 32-bit x86 Multiboot ELF | Clang, `objcopy`, and ELF LLD |
| `x86_64-unknown-none` | `fn kmain() -> i64` (or `entry`) | 64-bit x86-64 long-mode Multiboot ELF | Clang and ELF LLD |
| `aarch64-unknown-none` | `fn kmain() -> i64` (or `entry`) | 64-bit AArch64 bare-metal ELF | Clang and ELF LLD |
| `x86_64-pc-windows-msvc` | `DriverEntry` with the Windows entry signature | x86-64 Windows PE32+ native-subsystem image (`.sys`) | Clang, COFF LLD, and optional `ntoskrnl.lib` |
| `x86_64-unknown-uefi` | `efi_main(handle: ptr, st: ptr) -> i64` | x86-64 UEFI PE32+ EFI application (`.efi`) | Clang and COFF LLD (`lld-link /SUBSYSTEM:EFI_APPLICATION`) |

## A bootable i686 example

Save this as `kernel.lm`. It initializes the COM1 UART, writes `OK` to the serial port and VGA text memory, and returns `21` to the startup code.

```lumen,no-run: freestanding kernel code; build it with --kind freestanding as shown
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

The CLI links the generated LLVM module with a Multiboot header and `_start` stub. The stub sets a 64 KiB stack, turns on SSE if the CPU has it, calls `entry` and writes its result to the QEMU debug-exit port. With that device enabled, the process exits with `(value << 1) | 1`. For this example the serial output is `OK` and PowerShell’s `$LASTEXITCODE` is `43`.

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

A `repr(C)` struct is a value. `Point(1, 2)` needs every field, and `Point(y: 2)` leaves the others zero. `let b = a`, `*p = a` and `tasks[i] = Task(...)` copy the whole struct. A field can be read or set through a call that returns a pointer, as in `task(1).state = 2`.

- `io.in8`, `io.in16`, `io.in32`, `io.out8`, `io.out16`, `io.out32` read and write x86 I/O ports.
- `cpu.hlt`, `cpu.cli`, `cpu.sti`, `cpu.pause`, `cpu.rdtsc`, `cpu.rdmsr`, `cpu.wrmsr`, `cpu.read_cr0..4`, `cpu.write_cr0/3/4`, `cpu.invlpg`, `cpu.lgdt`, `cpu.lidt`, `cpu.cpuid` lower to bare-metal control instructions.
- `atomic.*` lowers to LLVM hardware atomic instructions (`atomicrmw` / `cmpxchg` / `fence`).
- Typed memory reads and writes, volatile fields, `as` casts, and byte pointer math work on caller-supplied storage; managed heap objects, lists, maps, closures, and `try`/`catch` remain rejected in freestanding mode.

## A complete example

[`examples/kernel`](../../examples/kernel/README.md) is an x86-64 kernel in thirteen files: physical memory, page tables, a heap, preemptive tasks with guarded stacks, fault reports, a FAT16 disk, programs in user mode and a serial shell.

For an image without the start code, such as a program that your kernel loads, use `--no-start-stub` with `--entry <name>` (an `export fn`) and `--linker-script <file>`. Code outside the first 2 GiB of addresses also needs `--mcmodel large`, or `--mcmodel kernel` for the top 2 GiB. `examples/kernel/programs` has examples.

## Text and memory without a heap

`import core` gives a kernel or driver text formatting and byte operations. It is for `--kind freestanding` only. Nothing in it allocates or needs a runtime: you pass the buffer.

```lumen,no-run: freestanding kernel code; build it with --kind freestanding
import core

static mut LINE: [u8; 80] = zeroed()

fn report(ticks: u64, address: u64) -> i64:
    let t: core.Text = core.text(&LINE[0], 80)
    t.str(b"tick ")
    t.uint(ticks)
    t.pad(16)
    t.str(b"at 0x")
    t.hex(address, 16)
    return t.written()

export fn kmain() -> i64:
    return report(1205u64, 0xB8000u64)
```

| Name | What it does |
| --- | --- |
| `core.text(data, cap)` | Starts a `core.Text` that writes into `cap` bytes at `data` |
| `t.put(byte)`, `t.str(text)`, `t.bytes(data, n)` | Add one byte, text up to its zero byte, or `n` bytes |
| `t.int(n)`, `t.uint(n)`, `t.hex(n, digits)` | Add a number in decimal, or its lowest hexadecimal digits |
| `t.pad(width)` | Adds spaces up to a column |
| `t.fits()`, `t.written()`, `t.len` | Whether all of it fitted, the bytes in the buffer, and the bytes asked for |
| `core.length(text)`, `core.is_text(data, n, text)` | Length up to the zero byte, and comparison of `n` bytes with text |
| `core.equal(a, b, n)`, `core.find(data, n, byte)` | Compare bytes, and find one (`-1` if it is absent) |
| `core.copy(to, src, n)`, `core.fill(to, byte, n)` | Copy bytes, which may overlap, and set them |
| `core.parse_int(data, n, &out)` | Reads a decimal number. Returns `false` and leaves `out` alone if it is not one or is out of range |

Writing past the end of the buffer is not possible: the text is cut off, and `t.fits()` is then `false`. No zero byte is added after the text.

The compiler adds `memset`, `memcpy` and `memmove` to an image that needs them, for example for a large `zeroed()` array, and 64-bit division for i686. They are weak definitions, so your own version replaces them. Dividing by zero raises the CPU's divide error, vector 0, on x86, and traps on other CPUs.

## Interrupt handlers

Mark a handler `@interrupt` and give it a `frame: ptr` parameter; add a second integer parameter for CPU exceptions that push an error code. On x86 the handler uses the interrupt calling convention, saves every register it touches, and returns with `iretq` (`iret` on i686). Put its address in an IDT gate and load the table with `cpu.lidt`:

```lumen,no-run: freestanding kernel code; build it with --kind freestanding as shown
static mut TICKS: u64 = 0u64

@interrupt
fn on_timer(frame: ptr) -> void:
    TICKS = TICKS + 1u64
    io.out8(0x20, 0x20)    # end of interrupt for the PIC
```

[`tests/freestanding/os64_interrupts.lm`](../../tests/freestanding/os64_interrupts.lm) builds a 256-entry IDT, handles three `int3` breakpoints, remaps the PIC, programs the PIT and counts 20 timer interrupts under QEMU. `run_os64_test.py` boots it.

To inspect the lowered IR without linking, run `lumen emit kernel.lm --kind freestanding --target i686-unknown-none`.

### Preemptive multitasking

A `@naked` timer handler can save every general register on the interrupted task's stack, pass the stack pointer to an `export fn schedule(sp: u64) -> u64`, load the stack pointer it returns, restore the registers and `iretq`. Each new task gets a stack whose top looks like an interrupted task: 15 zeroed registers, then `rip`, `cs`, `rflags` (`0x202`, interrupts on), `rsp` and `ss`. Data that tasks and the scheduler share must be `volatile` fields, or the compiler may keep a task's updates in registers. [`tests/freestanding/os64_tasks.lm`](../../tests/freestanding/os64_tasks.lm) switches between `kmain` and two tasks 60 times in QEMU.

The x86_64 boot stubs enable SSE (CR4.OSFXSR and OSXMMEXCPT, CR0.MP, CR0.EM clear) before `kmain`, because compiled code uses SSE registers. A handler that interrupts code using SSE must save those registers too (`fxsave`/`fxrstor`) if it uses them itself.


## Find the line of a fault

A kernel that reports a fault knows only the address of the code. Build it with `-g`, and `addr2line` or `llvm-symbolizer` gives the function and the line. The example kernel has a `divide` command that divides by zero:

```text
lumen build examples/kernel/main.lm --kind freestanding --target x86_64-unknown-none -g -o kernel.elf

> divide
fault in divider: division by zero, code at 0x0010baba

addr2line -f -e kernel.elf 0x0010baba
divider.body
examples/kernel/shell.lm:128
```

`divider.body` is the code of `divider`; `divider` itself is the entry that C code can call. The code stays optimized as without `-g`, and the loaded parts of the image do not grow.

A driver or UEFI program that is built with `-g` gets a `.pdb` file next to it. It works in WinDbg as for a driver in C: `bp driver!DriverEntry`, or a file and line. The image holds only the name of the `.pdb` file, not its folder. A function that C can call, such as `DriverEntry`, has a small entry for C and its own code, which the debugger calls `DriverEntry.body`.

## Hosted FFI and driver devices

A .sys driver and a .ko kernel module are freestanding native outputs; they do not run inside the Lumen interpreter. An interpreted hosted program can call user-mode libraries and OS APIs, including APIs that open a driver device and send requests with ioctl or DeviceIoControl. That call executes as an ordinary user process and remains subject to the operating system's permissions and driver interface. See ffi.md. The native declaration must match the actual API signature or the process can crash. Disconnect native registrations before calling `cffi.callback_free`; in-flight interpreted callbacks remain rooted until they return.
