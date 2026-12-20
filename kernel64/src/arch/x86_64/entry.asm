[bits 64]
global _start
extern kernel_main

section .text.start
_start:
    cld
    mov rsp, 0x200000
    call kernel_main
.hang:
    cli
    hlt
    jmp .hang
