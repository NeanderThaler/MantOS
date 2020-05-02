global _start;
[bits 32]

_start:
    mov esp, 0x00E00000
    [extern kernel_main] ; Define calling point
    call kernel_main ; Calls the C function. The linker will know where it is placed in memory
    jmp $