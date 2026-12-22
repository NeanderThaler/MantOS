@ Exception entry and thread switching. All kernel threads run in supervisor mode.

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

@ Faults never return, so their stack is simply reset. lr is the address of the
@ faulting instruction plus an offset that depends on the exception.
.macro fault_entry name, kind, offset
\name:
    ldr sp, =fault_stack_top
    mov r0, #\kind
    sub r1, lr, #\offset
    b kernel_fault
.endm
    fault_entry undefined_instruction, 1, 4
    fault_entry supervisor_call, 2, 4
    fault_entry prefetch_abort, 3, 4
    fault_entry data_abort, 4, 8
    fault_entry fast_interrupt, 5, 4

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
    str sp, [r0]
    mov sp, r1
    pop {r4-r12, pc}

.global start_thread
start_thread:
    mov sp, r0
    pop {r4-r12, pc}

.global thread_trampoline
thread_trampoline:
    cpsie i
    bl thread_main
    b scheduler_exit

.section .bss.fault_stack, "aw", %nobits
.align 3
    .skip 1024
fault_stack_top:

.global exception_vectors