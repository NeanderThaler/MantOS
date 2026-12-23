global _start;
[bits 32]

extern __bss_start
extern __bss_end
extern kernel_main

_start:
    cli
    cld
    mov ax, 0x10
    mov ss, ax
    mov ebp, 0x03000000
    mov esp, ebp
    mov edi, __bss_start
    mov ecx, __bss_end
    sub ecx, edi
    xor eax, eax
    rep stosb
    call kernel_main ; Calls the C function. The linker will know where it is placed in memory
    jmp $
