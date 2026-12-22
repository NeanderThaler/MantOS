.syntax unified
.arm

.equ PM_BASE,       0x20100000
.equ PM_RSTC,       0x1c
.equ PM_RSTS,       0x20
.equ PM_WDOG,       0x24
.equ PM_PASSWORD,   0x5a000000
.equ GPIO_BASE,     0x20200000
.equ TIMER_CLO,     0x20003004
.equ ACT,           (1 << (47 - 32))

.section .text.entry, "ax"
.global _start
_start:
    cpsid if

    @ Firmware enters in ARM state with the MMU off. Keep r0-r2 intact.
    ldr r4, =PM_BASE
    ldr r3, [r4, #PM_RSTS]
    ldr r5, =0x00fffaaa              @ default partition, preserve other status
    and r3, r3, r5
    orr r3, r3, #PM_PASSWORD
    str r3, [r4, #PM_RSTS]

    ldr r3, =(PM_PASSWORD | (12 << 16))
    str r3, [r4, #PM_WDOG]
    ldr r3, [r4, #PM_RSTC]
    bic r3, r3, #0xff000000
    bic r3, r3, #0x30
    orr r3, r3, #0x20               @ full reset
    orr r3, r3, #PM_PASSWORD
    str r3, [r4, #PM_RSTC]
    mcr p15, 0, r0, c7, c10, 4      @ ARMv6 drain before changing peripherals

.ifdef MANTOS_RUST
    ldr sp, =__stack_top
    ldr r3, =__bss_start
    ldr r4, =__bss_end
    mov r5, #0
1:
    cmp r3, r4
    strlo r5, [r3], #4
    blo 1b
    mov r0, r2                     @ first AAPCS argument: firmware DT pointer
    bl mantos_arm_entry
2:
    b 2b                           @ even an unexpected return must not feed the watchdog
.else
    adr r3, _start
    ldr r4, stack_offset
    add sp, r3, r4
    b payload

.align 2
stack_offset:
    .word stack_top - _start

payload:
    @ B+ ACT is active-high GPIO47: GPFSEL4 field 7, bank 1 bit 15.
    ldr r4, =GPIO_BASE
    mov r5, #ACT
    str r5, [r4, #0x2c]
    ldr r3, [r4, #0x10]
    bic r3, r3, #(7 << 21)
    orr r3, r3, #(1 << 21)
    str r3, [r4, #0x10]
    ldr r6, =TIMER_CLO
    ldr r7, =1500000                @ slow pulses distinguish ACT from SD traffic
    mov r8, #3
flash:
    bl delay
    str r5, [r4, #0x20]
    bl delay
    str r5, [r4, #0x2c]
    subs r8, r8, #1
    bne flash
    mcr p15, 0, r0, c7, c10, 4
stall:
    b stall                         @ deliberately let the watchdog expire

delay:
    mcr p15, 0, r0, c7, c10, 4
    ldr r9, [r6]
1:
    ldr r3, [r6]
    sub r3, r3, r9                  @ elapsed microseconds across timer wrap
    cmp r3, r7
    blo 1b
    mcr p15, 0, r0, c7, c10, 4
    bx lr

.section .data
.align 3
stack_bottom:
    .skip 4096
stack_top:
.endif
