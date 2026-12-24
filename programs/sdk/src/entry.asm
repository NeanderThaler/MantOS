[bits 64]
global _start
extern app_main

section .text.start
_start:
    cld
    call app_main
    mov rdi, rax
    xor eax, eax
    int 0x80
.hang:
    jmp .hang
