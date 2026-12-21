global _start;
[bits 32]

_start:
    mov ebp, 0x00E00000 ; set stack; grows downwards
    mov esp, ebp     ; set stack pointer
    [extern kernel_main] ; Define calling point
    call kernel_main ; Calls the C function. The linker will know where it is placed in memory
    jmp $
