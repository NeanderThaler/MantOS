@ Exception entry and thread switching. The kernel runs in supervisor mode, on a
@ stack for each thread. While a program runs in user mode, that stack is empty.

.section .text.exception_vectors, "ax"
.align 5
exception_vectors:
    b .                             @ reset does not use this table
    b undefined_instruction
    b supervisor_call
    b prefetch_abort
    b data_abort
    b .                             @ reserved
    b interrupt_entry
    b fast_interrupt

@ A fault in a program ends it, on the stack of its thread. One in the kernel stops
@ everything, on a stack of its own because the other may be broken. lr is the
@ address of the faulting instruction plus an offset that depends on the exception.
.macro fault_entry name, kind, offset
\name:
    ldr sp, =fault_stack_top
    mov r0, #\kind
    sub r1, lr, #\offset
    mrs r2, spsr
    tst r2, #0xf                    @ zero only in user mode
    bne kernel_fault
    cps #0x13
    b process_fault
.endm
    fault_entry undefined_instruction, 1, 4
    fault_entry prefetch_abort, 3, 4
    fault_entry kernel_data_abort, 4, 8
    fault_entry fast_interrupt, 5, 4

@ A program may continue after this one, if it only needed more stack. The stack of
@ its thread is empty while it runs, but one of the kernel may be broken.
data_abort:
    ldr sp, =fault_stack_top
    push {r0}
    mrs r0, spsr
    tst r0, #0xf
    pop {r0}
    bne kernel_data_abort
    sub lr, lr, #8
    srsdb sp!, #0x13
    cps #0x13
    push {r0-r3, r12, lr}
    ldr r0, [sp, #24]               @ the faulting instruction, which is repeated
    bl program_data_abort
    clrex
    pop {r0-r3, r12, lr}
    rfeia sp!

@ r7 is the number, r0 to r2 are the arguments and r0 is the result. The compiler
@ preserves the other registers, except those saved here.
supervisor_call:
    srsdb sp!, #0x13
    push {r1-r3, r12}
    mrs r12, spsr
    tst r12, #0xf
    movne r0, #2                    @ the kernel must not call itself this way
    subne r1, lr, #4
    bne kernel_fault
    mov r3, r2
    mov r2, r1
    mov r1, r0
    mov r0, r7
    bl kernel_syscall
    clrex
    pop {r1-r3, r12}
    rfeia sp!

@ Saves everything on the stack of the interrupted thread, because the handler
@ may switch to another one and return here much later.
interrupt_entry:
    sub lr, lr, #4
    srsdb sp!, #0x13
    cps #0x13
    push {r0-r3, r12, lr}
    and r1, sp, #4                  @ code may be interrupted with half alignment
    sub sp, sp, r1
    push {r1, r2}
    bl kernel_interrupt
    pop {r1, r2}
    add sp, sp, r1
    clrex                           @ another thread may have run in between
    pop {r0-r3, r12, lr}
    rfeia sp!

@ switch_context(r0 = where to save the old stack pointer, r1 = new one)
.section .text.switch_context, "ax"
.global switch_context
switch_context:
    push {r4-r12, lr}
    cps #0x1f                       @ shares sp and lr with user mode
    mov r2, sp
    mov r3, lr
    cps #0x13
    push {r2, r3}
    str sp, [r0]
    mov r0, r1

.global start_thread
start_thread:
    mov sp, r0
    pop {r2, r3}
    cps #0x1f
    mov sp, r2
    mov lr, r3
    cps #0x13
    pop {r4-r12, pc}

.global thread_trampoline
thread_trampoline:
    cpsie i
    bl thread_main
    b scheduler_exit

@ Enters a program at the address in r4, and shows it no values of the kernel.
.global program_trampoline
program_trampoline:
    mov r5, #0x150                  @ user mode; only interrupts enabled
    push {r4, r5}
    ldr r0, [sp, #-28]              @ argument, seven words before this stack pointer
    ldr r1, [sp, #-24]              @ thread pointer, six words before it
    mcr p15, 0, r1, c13, c0, 3      @ TPIDRURO
.irp register, r1, r2, r3, r4, r5, r6, r7, r8, r9, r10, r11, r12
    mov \register, #0
.endr
    rfeia sp!

.section .bss.fault_stack, "aw", %nobits
.align 3
    .skip 4096                      @ enough to format a report
fault_stack_top:

.global exception_vectors