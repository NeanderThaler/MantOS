global _start;
[bits 32]

extern __bss_start
extern __bss_end
extern kernel_main

_start:
    mov ebp, 0x00300000 ; set stack; grows downwards
    mov esp, ebp     ; set stack pointer
    mov edi, __bss_start
    mov ecx, __bss_end
    sub ecx, edi
    xor eax, eax
    rep stosb
    call kernel_main ; Calls the C function. The linker will know where it is placed in memory
    jmp $
