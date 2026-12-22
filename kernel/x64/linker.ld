ENTRY(_start)

SECTIONS
{
    . = 0x100000;
    .text : { *(.text.start) *(.text .text.*) }
    . = ALIGN(16);
    .rodata : { *(.rodata .rodata.*) }
    . = ALIGN(16);
    .data : { *(.data .data.*) *(.data.rel.ro .data.rel.ro.*) *(.got .got.*) }
    /* The end of the image. _start checks that the loader has read this far. */
    .image_end : { __image_end_mark = .; QUAD(0x444e45534f544e4d) }
    . = ALIGN(16);
    .bss : { __bss_start = .; *(.bss .bss.*) *(COMMON) __bss_end = .; }
    /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) }
}

/* The boot stack grows down from 0x300000 and holds a 64 KiB file buffer. */
ASSERT(__bss_end <= 0x2e0000, "Kernel BSS leaves less than 128 KiB for the boot stack")
