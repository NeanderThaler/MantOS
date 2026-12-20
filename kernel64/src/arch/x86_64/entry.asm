[bits 64]
global _start
global switch_context
global start_thread
global thread_trampoline
global enter_user_mode
extern kernel_main
extern irq0_handler
extern irq1_handler
extern thread_main
extern scheduler_exit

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

switch_context:
    push rbp
    push rbx
    push r12
    push r13
    push r14
    push r15
    mov [rdi], rsp
    mov rsp, rsi
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    pop rbp
    ret

start_thread:
    mov rsp, rdi
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    pop rbp
    ret

thread_trampoline:
    sub rsp, 8
    sti
    call thread_main
    call scheduler_exit
.hang:
    jmp .hang

enter_user_mode:
    cli
    mov ax, 0x1b
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    push 0x1b
    push rsi
    pushfq
    pop rax
    or rax, 0x200
    push rax
    push 0x23
    push rdi
    iretq
