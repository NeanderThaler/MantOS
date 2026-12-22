ENTRY(_start)
OUTPUT_FORMAT("elf32-littlearm")
OUTPUT_ARCH(arm)

PHDRS
{
    code PT_LOAD FLAGS(5);
    data PT_LOAD FLAGS(6);
}

SECTIONS
{
    . = 0;
    .text : { *(.text.entry) *(.text*) } :code
    .rodata : { *(.rodata*) } :code
    .data : { *(.data*) } :data
    .bss : { *(.bss*) *(COMMON) } :data
    /DISCARD/ : { *(.comment*) *(.note*) *(.ARM.exidx*) }
}
