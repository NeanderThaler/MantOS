[bits 64]
global _start
extern msh_main

section .text.start
_start:
    cld
    mov rsp, 0x800000
    call msh_main
.hang:
    jmp .hang
