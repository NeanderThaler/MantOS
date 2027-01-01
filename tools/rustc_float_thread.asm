bits 64

global float_yield_xmm0
float_yield_xmm0:
    movsd xmm0, xmm0
    mov rax, 16
    int 0x80
    ret
