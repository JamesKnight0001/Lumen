/* A user program: 1 GiB at 0x8000000000 belongs to it. Code, constants and
   variables are on separate pages, so each gets only the rights it needs. */
SECTIONS {
  . = 0x8000001000;
  .text : { *(.text .text.*) }
  . = ALIGN(4096);
  .rodata : { *(.rodata .rodata.*) }
  . = ALIGN(4096);
  .data : { *(.data .data.*) }
  .bss : { *(.bss .bss.*) *(COMMON) }
  /DISCARD/ : { *(.comment) *(.eh_frame) *(.note.*) }
}
