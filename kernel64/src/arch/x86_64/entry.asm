[bits 64]
global _start
global switch_context
global start_thread
global thread_trampoline
global user_mode_trampoline
global syscall_stub
extern kernel_main
extern irq0_handler
extern irq1_handler
extern irq12_handler
extern irq_network_handler
extern thread_main
extern scheduler_exit
extern syscall_handler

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
IRQ_STUB 12

; The network gate is installed at the PCI interrupt line reported by e1000.
global irq_network_stub
irq_network_stub:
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
    call irq_network_handler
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

user_mode_trampoline:
    cli
    mov ax, 0x1b
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov rax, [rsp]
    mov rdx, [rax]
    mov rcx, [rax + 8]
    push 0x1b
    push rcx
    pushfq
    pop rcx
    or rcx, 0x200
    push rcx
    push 0x23
    push rdx
    iretq

syscall_stub:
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
    mov rcx, rdx
    mov rdx, rsi
    mov rsi, rdi
    mov rdi, rax
    cld
    call syscall_handler
    mov [rsp + 112], rax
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
