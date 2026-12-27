ENTRY(_start)

SECTIONS
{
    . = 0xB200;
    .text : { *(.text.start) *(.text .text.*) }
    . = ALIGN(16);
    .rodata : { *(.rodata .rodata.*) }
    . = ALIGN(16);
    .data : { *(.data .data.*) *(.data.rel.ro .data.rel.ro.*) *(.got .got.*) }
    . = ALIGN(16);
    .bss : { __bss_start = .; *(.bss .bss.*) *(COMMON) __bss_end = .; }
    . = 0x10000;
    .bios.real : { *(.bios.real) }
    /* bios_disk.asm copies this many bytes to 0x6000. */
    ASSERT(SIZEOF(.bios.real) <= 0x200, "the real-mode part does not fit")
    /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) }
}

/* The BIOS stub is in the file at 0x10000; clearing BSS there would destroy it. */
ASSERT(__bss_end <= 0x10000, "Pre-kernel BSS overlaps the BIOS stub")
ASSERT(__bss_end <= 0x70000, "Pre-kernel BSS overlaps the initial page tables")
