ENTRY(_start)

SECTIONS
{
    . = 0x10000000;
    __executable_start = .;
    .text : { *(.text.start) *(.text .text.*) }
    __etext = .;
    . = ALIGN(4096);
    .rodata : { *(.rodata .rodata.*) }
    . = ALIGN(4096);
    .data : { *(.data .data.*) *(.data.rel.ro .data.rel.ro.*) *(.got .got.*) }
    . = ALIGN(4096);
    .eh_frame : {
        __eh_frame_start = .;
        __eh_frame = .;
        KEEP(*(.eh_frame))
        __eh_frame_end = .;
    }
    .eh_frame_hdr : {
        __eh_frame_hdr_start = .;
        KEEP(*(.eh_frame_hdr))
        __eh_frame_hdr_end = .;
    }
    . = ALIGN(4096);
    .bss : { *(.bss .bss.*) *(COMMON) }
    /DISCARD/ : { *(.comment) *(.note*) }
}
