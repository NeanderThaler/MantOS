ENTRY(_start)

SECTIONS
{
    /* Stage 2 loads KERNEL.SYS at 0xB000 and enters the stub at 0xB200. */
    . = 0xB200;
    .text.start : { KEEP(*(.text.start)) }
    /* The real-mode stub's 16-bit far jump targets this protected-mode thunk. */
    .text.bios : { KEEP(*(.text.bios)) }
    ASSERT(. <= 0x10000, "Pre-kernel low assembler code overlaps the BIOS stub")
    . = 0x10000;
    .bios.real : { KEEP(*(.bios.real)) }
    /* bios_disk.asm copies this many bytes to 0x6000. */
    ASSERT(SIZEOF(.bios.real) <= 0x200, "the real-mode part does not fit")

    /* Keep BSS out of the BIOS stub, VESA buffer, and initial page tables. */
    . = 0x10200;
    .text : { *(.text) }
    .text.c : { *(.text.*) }
    . = ALIGN(16);
    .rodata : { *(.rodata .rodata.*) }
    . = ALIGN(16);
    .data : { *(.data .data.*) *(.data.rel.ro .data.rel.ro.*) *(.got .got.*) }
    . = ALIGN(16);
    .bss : { __bss_start = .; *(.bss .bss.*) *(COMMON) __bss_end = .; }
    /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) }
}

ASSERT(__bss_start >= 0x10200, "Pre-kernel overlaps the BIOS stub")
ASSERT(__bss_end <= 0x70000, "Pre-kernel BSS overlaps the initial page tables")
/* The VESA BIOS uses its bounce buffer at 0x60000 during video calls. */
ASSERT(__bss_end <= 0x60000, "Pre-kernel BSS overlaps the BIOS video buffer")
ASSERT(LOADADDR(.text.start) == 0xB200, "Pre-kernel entry moved")
ASSERT(LOADADDR(.text.bios) + SIZEOF(.text.bios) <= 0x10000,
       "Pre-kernel assembler code overlaps the BIOS stub")
ASSERT(LOADADDR(.bios.real) == 0x10000, "BIOS real-mode stub moved")
ASSERT(LOADADDR(.text) == 0x10200, "Pre-kernel text moved")
