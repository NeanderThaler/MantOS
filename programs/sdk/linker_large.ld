ENTRY(_start)

SECTIONS
{
    . = 0x10000000;
    .text : { *(.text.start) *(.text .text.*) }
    . = ALIGN(4096);
    .rodata : { *(.rodata .rodata.*) }
    . = ALIGN(4096);
    .data : { *(.data .data.*) *(.data.rel.ro .data.rel.ro.*) *(.got .got.*) }
    . = ALIGN(4096);
    .bss : { *(.bss .bss.*) *(COMMON) }
    /DISCARD/ : { *(.comment) *(.note*) *(.eh_frame*) }
}
