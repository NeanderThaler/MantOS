[bits 64]
global _start
extern kernel_main
extern irq0_handler
extern irq1_handler

section .text.start
_start:
    cld
    mov rsp, 0x200000
    call kernel_main
.hang:
    cli
    hlt
    jmp .hang

%macro IRQ_STUB 1
global irq%1_stub
irq%1_stub:
    cli
    push rax
    push rbx
    push rcx
    push rdx
    push rsi
    push rdi
    push rbp
    push r8
    push r9
    push r10
    push r11
    push r12
    push r13
    push r14
    push r15
    cld
    call irq%1_handler
    pop r15
    pop r14
    pop r13
    pop r12
    pop r11
    pop r10
    pop r9
    pop r8
    pop rbp
    pop rdi
    pop rsi
    pop rdx
    pop rcx
    pop rbx
    pop rax
    iretq
%endmacro

IRQ_STUB 0
IRQ_STUB 1
