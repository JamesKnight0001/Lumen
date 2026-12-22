//! Start code and linker scripts for each target.

/// 32-bit Multiboot `_start` shim (i686-unknown-none). Turns SSE on when the CPU
/// has it, because compiled code uses it unless built with `--no-simd`.
pub fn start_asm() -> &'static str {
    r#".file "lumen-freestanding-start"
.intel_syntax noprefix
.section .multiboot,"a"
.align 4
.long 0x1BADB002
.long 0
.long -(0x1BADB002)

.section .bss
.align 16
stack_bottom:
.skip 65536
stack_top:

.section .text
.globl _start
_start:
    mov esp, offset stack_top
    mov eax, 1
    cpuid
    test edx, 0x2000000
    jz 2f
    mov eax, cr0
    and eax, 0xfffffffb
    or eax, 2
    mov cr0, eax
    mov eax, cr4
    or eax, 0x600
    mov cr4, eax
2:  call fs_entry
    mov edx, eax
    out 0xf4, eax
1:  hlt
    jmp 1b
"#
}

pub fn linker_script() -> &'static str {
    r#"ENTRY(_start)
SECTIONS {
  . = 1M;
  .text : { *(.multiboot) *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  .data : { *(.data .data.*) }
  .bss : {
    __bss_start = .;
    *(.bss .bss.*) *(COMMON)
    __bss_end = .;
  }
}
"#
}

/// 64-bit Multiboot1 long-mode bootstrap `_start` shim (`x86_64-unknown-none`).
/// Preserves Multiboot1 magic (`eax` -> `edi`) and boot info pointer (`ebx` -> `esi`),
/// zeroes `.bss`, configures 4-level 2MiB identity paging (0..1GiB), enters long mode,
/// and invokes `kmain(magic, mbi_ptr)`.
pub fn start_asm_x86_64() -> &'static str {
    r#".file "lumen-os64-start"
.section .multiboot,"a"
.align 4
.long 0x1BADB002
.long 0
.long -(0x1BADB002)

.section .bss
.align 4096
p4_table:
    .skip 4096
p3_table:
    .skip 4096
p2_table:
    .skip 4096
.align 16
stack_bottom:
    .skip 65536
stack_top:

.section .rodata
.align 8
gdt64:
    .quad 0
    .quad (1 << 43) | (1 << 44) | (1 << 47) | (1 << 53)
gdt64_ptr:
    .word gdt64_ptr - gdt64 - 1
    .quad gdt64

.section .text
.code32
.globl _start
_start:
    cli
    /* Preserve Multiboot magic (eax) & info struct pointer (ebx) in callee-saved regs */
    movl %eax, %ebp
    movl %ebx, %edx
    movl $stack_top, %esp

    /* Zero .bss (__bss_start .. __bss_end) BEFORE populating page tables */
    movl $__bss_start, %edi
    movl $__bss_end, %ecx
    subl %edi, %ecx
    shrl $2, %ecx
    xorl %eax, %eax
    rep stosl
    movl %edx, %esi
    movl %ebp, %edx

    /* Zero 3 page-table pages (3 * 1024 dwords) */
    movl $p4_table, %edi
    xorl %eax, %eax
    movl $3072, %ecx
    rep stosl

    /* PML4[0] -> PDPT, PDPT[0] -> PD */
    movl $p3_table, %eax
    orl $0x03, %eax
    movl %eax, p4_table

    movl $p2_table, %eax
    orl $0x03, %eax
    movl %eax, p3_table

    /* Identity-map first 1 GiB using 512 x 2 MiB huge pages */
    xorl %ecx, %ecx
1:
    movl $0x200000, %eax
    mull %ecx
    orl $0x83, %eax
    movl %eax, p2_table(,%ecx,8)
    movl %edx, p2_table+4(,%ecx,8)
    incl %ecx
    cmpl $512, %ecx
    jne 1b

    /* Restore saved Multiboot registers in EBP (magic) / ESI (mbi) */
    movl %ebp, %edi

    /* Load CR3 with PML4 */
    movl $p4_table, %eax
    movl %eax, %cr3

    /* Enable PAE (CR4 bit 5) and SSE: OSFXSR (bit 9) and OSXMMEXCPT
       (bit 10). Compiled x86_64 code uses SSE registers, so without
       them the first SSE instruction raises #UD. */
    movl %cr4, %eax
    orl $((1 << 5) | (1 << 9) | (1 << 10)), %eax
    movl %eax, %cr4

    /* Enable Long Mode in IA32_EFER (MSR 0xC0000080, bit 8) */
    movl $0xC0000080, %ecx
    rdmsr
    orl $(1 << 8), %eax
    wrmsr

    /* Enable paging + PE */
    movl %cr0, %eax
    andl $~(1 << 2), %eax      /* CR0.EM off: no x87/SSE emulation trap */
    orl $0x80000003, %eax      /* PG, PE and MP */
    movl %eax, %cr0

    lgdt gdt64_ptr
    ljmp $0x08, $long_mode_start

.code64
long_mode_start:
    xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw %ax, %fs
    movw %ax, %gs
    movq $stack_top, %rsp
    andq $-16, %rsp
    /* Zero-extend saved magic (%ebp -> %rdi) and mbi ptr (%esi -> %rsi) */
    movl %ebp, %edi
    movl %esi, %esi
    call kmain
    /* Exit QEMU via isa-debug-exit (exit code = (eax << 1) | 1) */
    outl %eax, $0xf4
2:  hlt
    jmp 2b
"#
}

/// 64-bit Multiboot2 long-mode bootstrap `_start` shim (`x86_64-unknown-none`).
pub fn start_asm_x86_64_multiboot2() -> &'static str {
    r#".file "lumen-os64-mb2-start"
.section .multiboot2,"a"
.align 8
mb2_start:
    .long 0xE85250D6
    .long 0
    .long mb2_end - mb2_start
    .long -(0xE85250D6 + 0 + (mb2_end - mb2_start))
    .short 0
    .short 0
    .long 8
mb2_end:

.section .bss
.align 4096
p4_table:
    .skip 4096
p3_table:
    .skip 4096
p2_table:
    .skip 4096
.align 16
stack_bottom:
    .skip 65536
stack_top:

.section .rodata
.align 8
gdt64:
    .quad 0
    .quad (1 << 43) | (1 << 44) | (1 << 47) | (1 << 53)
gdt64_ptr:
    .word gdt64_ptr - gdt64 - 1
    .quad gdt64

.section .text
.code32
.globl _start
_start:
    cli
    movl %eax, %ebp
    movl %ebx, %edx
    movl $stack_top, %esp
    movl $__bss_start, %edi
    movl $__bss_end, %ecx
    subl %edi, %ecx
    shrl $2, %ecx
    xorl %eax, %eax
    rep stosl
    movl %edx, %esi
    movl $p3_table, %eax
    orl $0x03, %eax
    movl %eax, p4_table
    movl $p2_table, %eax
    orl $0x03, %eax
    movl %eax, p3_table
    xorl %ecx, %ecx
1:
    movl $0x200000, %eax
    mull %ecx
    orl $0x83, %eax
    movl %eax, p2_table(,%ecx,8)
    movl %edx, p2_table+4(,%ecx,8)
    incl %ecx
    cmpl $512, %ecx
    jne 1b
    movl $p4_table, %eax
    movl %eax, %cr3
    /* PAE plus SSE (OSFXSR, OSXMMEXCPT); see the Multiboot1 stub. */
    movl %cr4, %eax
    orl $((1 << 5) | (1 << 9) | (1 << 10)), %eax
    movl %eax, %cr4
    movl $0xC0000080, %ecx
    rdmsr
    orl $(1 << 8), %eax
    wrmsr
    movl %cr0, %eax
    andl $~(1 << 2), %eax      /* CR0.EM off: no x87/SSE emulation trap */
    orl $0x80000003, %eax      /* PG, PE and MP */
    movl %eax, %cr0
    lgdt gdt64_ptr
    ljmp $0x08, $long_mode_start

.code64
long_mode_start:
    xorw %ax, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    movw %ax, %fs
    movw %ax, %gs
    movq $stack_top, %rsp
    andq $-16, %rsp
    movl %ebp, %edi
    movl %esi, %esi
    call kmain
    outl %eax, $0xf4
2:  hlt
    jmp 2b
"#
}

pub fn linker_script_x86_64() -> &'static str {
    r#"ENTRY(_start)
SECTIONS {
  . = 1M;
  .text : { *(.multiboot) *(.multiboot2) *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  .data : { *(.data .data.*) }
  .bss : {
    __bss_start = .;
    *(.bss .bss.*) *(COMMON)
    __bss_end = .;
  }
}
"#
}

pub fn linker_script_x86_64_higher_half() -> &'static str {
    r#"ENTRY(_start)
KERNEL_VMA = 0xFFFFFFFF80000000;
SECTIONS {
  . = 0x100000;
  .boot : { KEEP(*(.multiboot)) KEEP(*(.multiboot2)) }
  . += KERNEL_VMA;
  .text ALIGN(4096) : AT(ADDR(.text) - KERNEL_VMA) { *(.text .text.*) }
  .rodata ALIGN(4096) : AT(ADDR(.rodata) - KERNEL_VMA) { *(.rodata .rodata.*) }
  .data ALIGN(4096) : AT(ADDR(.data) - KERNEL_VMA) { *(.data .data.*) }
  .bss ALIGN(4096) : AT(ADDR(.bss) - KERNEL_VMA) {
    __bss_start = .;
    *(.bss .bss.*) *(COMMON)
    __bss_end = .;
  }
}
"#
}

/// 64-bit AArch64 OS kernel `_start` shim (`aarch64-unknown-none`).
/// Parks secondary SMP cores, drops EL2 -> EL1, zeroes `.bss`, and calls `kmain`.
pub fn start_asm_aarch64() -> &'static str {
    r#".file "lumen-arm64-start"
.section .bss
.align 16
stack_bottom:
    .skip 65536
stack_top:

.section .text.boot
.globl _start
_start:
    mrs x0, mpidr_el1
    and x0, x0, #0xFF
    cbnz x0, 2f

    mrs x0, CurrentEL
    lsr x0, x0, #2
    cmp x0, #2
    b.ne 1f
    mov x0, #(1 << 31)
    msr hcr_el2, x0
    mov x0, #0x3c5
    msr spsr_el2, x0
    adr x0, 1f
    msr elr_el2, x0
    eret
1:
    ldr x0, =stack_top
    mov sp, x0

    ldr x1, =__bss_start
    ldr x2, =__bss_end
3:
    cmp x1, x2
    b.hs 4f
    str xzr, [x1], #8
    b 3b
4:
    bl kmain
2:  wfi
    b 2b
"#
}

pub fn linker_script_aarch64() -> &'static str {
    r#"ENTRY(_start)
SECTIONS {
  . = 0x40080000;
  .text : { KEEP(*(.text.boot)) *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  .data : { *(.data .data.*) }
  .bss : {
    __bss_start = .;
    *(.bss .bss.*) *(COMMON)
    __bss_end = .;
  }
}
"#
}

/// 64-bit RISC-V bare-metal `_start` shim (`riscv64-unknown-none-elf`).
pub fn start_asm_riscv64() -> &'static str {
    r#".file "lumen-riscv64-start"
.section .bss
.align 16
stack_bottom:
    .skip 65536
stack_top:

.section .text.init
.globl _start
_start:
    csrr t0, mhartid
    bnez t0, 2f
    la sp, stack_top
    la t1, __bss_start
    la t2, __bss_end
1:
    bgeu t1, t2, 3f
    sd zero, 0(t1)
    addi t1, t1, 8
    j 1b
3:
    call kmain
2:
    wfi
    j 2b
"#
}

pub fn linker_script_riscv64() -> &'static str {
    r#"ENTRY(_start)
SECTIONS {
  . = 0x80000000;
  .text : { KEEP(*(.text.init)) *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  .data : { *(.data .data.*) }
  .bss : {
    __bss_start = .;
    *(.bss .bss.*) *(COMMON)
    __bss_end = .;
  }
}
"#
}

/// ARM Cortex-M4/M7 hard-float bare-metal `_start` shim (`thumbv7em-none-eabihf`).
pub fn start_asm_thumbv7em() -> &'static str {
    r#".syntax unified
.thumb
.section .isr_vector,"a",%progbits
.global _isr_vector
_isr_vector:
    .word __stack_top
    .word Reset_Handler

.section .text.Reset_Handler,"ax",%progbits
.global Reset_Handler
.thumb_func
Reset_Handler:
    ldr r0, =__bss_start
    ldr r1, =__bss_end
    movs r2, #0
1:
    cmp r0, r1
    itt lt
    strlt r2, [r0], #4
    blt 1b
    bl fs_entry
2:
    wfi
    b 2b
"#
}

pub fn linker_script_thumbv7em() -> &'static str {
    r#"ENTRY(Reset_Handler)
SECTIONS {
  . = 0x08000000;
  .isr_vector : { KEEP(*(.isr_vector)) }
  .text : { *(.text .text.*) }
  .rodata : { *(.rodata .rodata.*) }
  .data : { *(.data .data.*) }
  .bss : {
    __bss_start = .;
    *(.bss .bss.*) *(COMMON)
    __bss_end = .;
  }
  . = . + 16384;
  __stack_top = .;
}
"#
}
