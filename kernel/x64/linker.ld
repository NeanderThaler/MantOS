ENTRY(_start)

SECTIONS
{
    . = 0x100000;
    .text : { *(.text.start) *(.text .text.*) }
    . = ALIGN(16);
    .rodata : { *(.rodata .rodata.*) }
    . = ALIGN(16);
    .data : { *(.data .data.*) *(.data.rel.ro .data.rel.ro.*) *(.got .got.*) }
    . = ALIGN(16);
    .bss : { __bss_start = .; *(.bss .bss.*) *(COMMON) __bss_end = .; }
    /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) }
}

/* The boot stack grows down from 0x200000 and holds a 64 KiB file buffer. */
ASSERT(__bss_end <= 0x1e0000, "Kernel BSS leaves less than 128 KiB for the boot stack")
