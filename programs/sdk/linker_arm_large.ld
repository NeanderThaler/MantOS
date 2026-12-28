ENTRY(_start)

SECTIONS
{
    . = 0x30000000;
    .text : { *(.text.start) *(.text .text.*) }
    . = ALIGN(4096);
    .rodata : { *(.rodata .rodata.*) }
    . = ALIGN(4096);
    .data : { *(.data .data.*) *(.data.rel.ro .data.rel.ro.*) *(.got .got.*) }
    .ARM.extab : { KEEP(*(.ARM.extab*)) }
    .ARM.exidx : {
        __exidx_start = .;
        KEEP(*(.ARM.exidx*))
        __exidx_end = .;
    }
    .bss : { *(.bss .bss.*) *(COMMON) }
    /DISCARD/ : { *(.comment) *(.note*) }
}
