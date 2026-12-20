[bits 64]
global _start
extern worker_main

section .text.start
_start:
    cld
    mov rsp, 0x800000
    call worker_main
.hang:
    jmp .hang
