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

/* The kernel occupies 0x100000..0x800000; its boot stack is at 0x900000. */
ASSERT(__bss_end <= 0x800000, "Kernel image and BSS exceed the reserved 7 MiB window")
