ENTRY(_start)
OUTPUT_FORMAT("elf32-littlearm")
OUTPUT_ARCH(arm)

SECTIONS
{
    PROVIDE(LOAD_ADDRESS = 0x8000);
    . = LOAD_ADDRESS;
    .text : { KEEP(*(.text.entry)) *(.text .text.*) }
    .rodata : { *(.rodata .rodata.*) }
    .data : { *(.data .data.*) }
    .bss (NOLOAD) : ALIGN(8) {
        __bss_start = .;
        *(.bss .bss.*) *(COMMON)
        . = ALIGN(8);
        __bss_end = .;
    }
    .stack (NOLOAD) : ALIGN(8) {
        __stack_bottom = .;
        . += DEFINED(STACK_BYTES) ? STACK_BYTES : 16384;
        __stack_top = .;
    }
    /DISCARD/ : { *(.ARM.exidx*) *(.ARM.extab*) *(.comment*) *(.note*) }
}
ASSERT(_start == LOAD_ADDRESS, "Firmware must enter at the first instruction")
ASSERT(__stack_top <= IMAGE_LIMIT, "The image exceeds the window set in build.rs")
