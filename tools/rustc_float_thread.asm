bits 64

global float_yield_xmm0
float_yield_xmm0:
    movsd xmm0, xmm0
    mov rax, 16
    int 0x80
    ret

global float_set_fp_control
float_set_fp_control:
    sub rsp, 16
    mov [rsp], edi
    mov [rsp + 4], si
    ldmxcsr [rsp]
    fldcw [rsp + 4]
    add rsp, 16
    ret

global float_get_fp_control
float_get_fp_control:
    stmxcsr [rdi]
    fnstcw [rsi]
    ret
