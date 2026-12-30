@ The first code of MantOS on the Galaxy Tab S (SM-T805). It takes over from the
@ bootloader, which jumps here with MMU and caches on, and makes sure that the
@ tablet returns to LineageOS. With KERNEL=1 it then starts the Rust kernel;
@ otherwise it is the phase 0 test, which restarts, or with HANG=1 leaves that to
@ the watchdog. It touches no storage.
@
@ Messages go into Android's RAM console, which survives a restart; LineageOS
@ shows it as /proc/last_kmsg. Assemble with --defsym RUN_ID=n.

.syntax unified
.arch armv7-a
.arch_extension sec
.arm

.equ RAM_CONSOLE,   0x40000000          @ header: signature, start, size
.equ RAM_DATA,      RAM_CONSOLE + 12
.equ RAM_PARITY,    RAM_DATA + 1864100  @ 16 bytes for each 128 bytes of data
.equ HEADER_PARITY, RAM_CONSOLE + 0x200000 - 16
.equ LOG_LIMIT,     8192                @ text that the probe may write
.equ PMU,           0x10040000
.equ PMU_SWRESET,   0x0400
.equ PMU_RST_STAT,  0x0404
.equ PMU_WDT_OFF,   0x0408              @ AUTOMATIC_WDT_RESET_DISABLE
.equ PMU_WDT_MASK,  0x040c              @ MASK_WDT_RESET_REQUEST
.equ PMU_INFORM2,   0x0808
.equ PMU_INFORM3,   0x080c
.equ WDT,           0x101d0000
.equ WDT_COUNT,     20000               @ about 10 s at 66 MHz / 256 / 128
.equ RELOADED,      0x524c4f44          @ in r0: MantOS started this kernel
.equ TRIAL,         0x40100000          @ board.rs: a kernel started by reload runs
.equ TRIAL_MARK,    0x54524941
.equ FALLBACK_MARK, 0x4641494c          @ in TRIAL: the installed kernel took over
.equ SAVED,         0x20400000          @ the log of the run before: signature, length
.equ SAVED_LIMIT,   0x10000             @ bytes of its end which are kept
.equ LOG_WRAPS,     0x40000             @ ram_console.rs: LIMIT

.ifndef HANG
.equ HANG, 0
.endif
.ifndef KERNEL
.equ KERNEL, 0
.endif

.macro print label
    ldr     r4, =\label
    bl      put_string
.endm

@ A new line: "MANTOS <run> <text>".
.macro say label
    print   text_prefix
    ldr     r0, =RUN_ID
    bl      put_hex
    print   \label
.endm

.macro print_register label, register
    mov     r11, \register
    print   \label
    mov     r0, r11
    bl      put_hex
.endm

.if KERNEL
.section .text.entry, "ax"              @ the linker script puts this first
.else
.section .text
.endif
.global _start
_start:
    .rept 8
    nop
    .endr
    b       boot
    .word   0x016f2818                  @ Linux zImage header, as the bootloader expects
    .word   0                           @ start
    .word   0                           @ end, which image.py fills in

boot:
    cpsid   aif
    mov     r5, r0                      @ what the bootloader passed
    mov     r6, r1
    mov     r7, r2
    mrc     p15, 0, r8, c1, c0, 0       @ SCTLR at entry

    @ The bootloader hands over with MMU and caches on. Stop filling the data
    @ cache, write it back, then turn the MMU off. This code is mapped at its
    @ physical address.
    bic     r0, r8, #(1 << 2)
    mcr     p15, 0, r0, c1, c0, 0
    isb
    bl      clean_data_caches
    mrc     p15, 0, r0, c1, c0, 0
    bic     r0, r0, #(1 << 0)           @ MMU
    bic     r0, r0, #(1 << 1)           @ alignment checks, as on the Pi
    bic     r0, r0, #(1 << 12)          @ instruction cache
    bic     r0, r0, #(1 << 13)          @ vectors at VBAR
    mcr     p15, 0, r0, c1, c0, 0
    isb
    mov     r0, #0
    mcr     p15, 0, r0, c8, c7, 0       @ all translations
    mcr     p15, 0, r0, c7, c5, 0       @ instruction cache
    mcr     p15, 0, r0, c7, c5, 6       @ branch predictor
    dsb
    isb
    adr     r0, vectors
    mcr     p15, 0, r0, c12, c0, 0

    @ Did a kernel which MantOS had started by reload run last? Only that kernel
    @ itself leaves the mark: an installed one which fails must not take over
    @ again and again. The installed one which takes over learns it here, and
    @ does not start the kernel on the card again (system.rs).
    ldr     r0, =TRIAL
    ldr     r9, [r0]
    ldr     r1, =RELOADED
    cmp     r5, r1
    beq     1f
    ldr     r1, =TRIAL_MARK
    cmp     r9, r1
    ldreq   r1, =FALLBACK_MARK
    movne   r1, #0
    str     r1, [r0]
1:  dsb

    @ Whatever happens from here on, the next start is a normal one.
    ldr     r0, =PMU
    ldr     r1, =0x12345678             @ no charging-only mode
    str     r1, [r0, #PMU_INFORM2]
    ldr     r1, =0x12345670             @ normal boot, not recovery
    str     r1, [r0, #PMU_INFORM3]
    dsb

    @ The bootloader also saves a request for the recovery partition, and only a
    @ software restart with the normal boot mode clears it. After a reset by the
    @ watchdog or the power button it starts this image again. Our own messages
    @ then are still there, as Linux has not run in between: go back at once.
    @ Not so when the running MantOS started this kernel (reload.rs).
    ldr     r0, =RELOADED
    cmp     r5, r0
    beq     take_over
    ldr     r0, =RAM_CONSOLE
    ldr     r1, [r0]
    ldr     r2, =0x43474244             @ "DBGC"
    cmp     r1, r2
    bne     take_over
    ldr     r1, [r0, #8]
    cmp     r1, #8
    blo     take_over
    ldr     r1, [r0, #12]
    ldr     r2, =0x4e414d0a             @ "\nMAN"
    cmp     r1, r2
    ldreq   r1, [r0, #16]
    ldreq   r2, =0x20534f54             @ "TOS "
    cmpeq   r1, r2
    bne     take_over
    ldr     r1, =TRIAL_MARK
    cmp     r9, r1                      @ a reloaded kernel failed: this one, installed,
    beq     take_over                   @ starts instead
    say     text_back
    ldr     r0, =PMU
    ldr     r0, [r0, #PMU_RST_STAT]
    bl      put_hex
    mov     r0, #'\n'
    bl      put_char
    dsb
    ldr     r0, =PMU
    mov     r1, #1
    str     r1, [r0, #PMU_SWRESET]
    b       .

    @ Take over the RAM console, which still holds the log of the last Linux run.
    @ It is protected by error correcting codes that would undo small changes, so
    @ spoil the check bytes: the reader then reports blocks as beyond repair and
    @ shows the data as written.
take_over:
    @ Keep the end of a log of MantOS, for ram_console.rs: saved. A log which
    @ has wrapped no longer begins with it and is not kept.
    ldr     r0, =SAVED
    mov     r1, #0
    str     r1, [r0]                    @ nothing kept
    ldr     r1, =RAM_CONSOLE
    ldr     r2, [r1]
    ldr     r3, =0x43474244             @ "DBGC"
    cmp     r2, r3
    bne     3f
    ldr     r2, [r1, #12]
    ldr     r3, =0x4e414d0a             @ "\nMAN"
    cmp     r2, r3
    bne     3f
    ldr     r2, [r1, #8]                @ size
    cmp     r2, #LOG_WRAPS
    bhi     3f
    add     r1, r1, #12
    cmp     r2, #SAVED_LIMIT
    subhi   r1, r1, #SAVED_LIMIT
    addhi   r1, r1, r2
    movhi   r2, #SAVED_LIMIT
    str     r2, [r0, #4]
    add     r3, r0, #8
    b       2f
1:  ldrb    r4, [r1], #1
    strb    r4, [r3], #1
2:  subs    r2, r2, #1
    bge     1b
    dsb
    ldr     r1, =0x56455250             @ "PREV", last
    str     r1, [r0]
3:
    ldr     r0, =HEADER_PARITY
    ldr     r1, =0x5a5a5a5a
    mov     r2, #4
1:  str     r1, [r0], #4
    subs    r2, r2, #1
    bne     1b
    ldr     r0, =RAM_PARITY
    mov     r2, #(LOG_LIMIT / 128 * 4)
1:  str     r1, [r0], #4
    subs    r2, r2, #1
    bne     1b
    ldr     r0, =RAM_CONSOLE
    ldr     r1, =0x43474244             @ "DBGC"
    mov     r2, #0
    stmia   r0, {r1, r2}
    str     r2, [r0, #8]

    say     text_started
    mrs     r0, cpsr
    print_register text_cpsr, r0
    print_register text_sctlr, r8
    mrc     p15, 0, r0, c0, c0, 0
    print_register text_midr, r0
    mrc     p15, 0, r0, c0, c0, 5
    print_register text_mpidr, r0
    mrc     p15, 0, r0, c1, c0, 1
    print_register text_actlr, r0
    print_register text_r0, r5
    print_register text_r1, r6
    print_register text_r2, r7
    adr     r0, _start
    print_register text_pc, r0

    @ Only secure code may read SCR; elsewhere the instruction is undefined and
    @ the handler skips it, which leaves ffffffff.
    mvn     r10, #0
probe_secure:
    mrc     p15, 0, r10, c1, c1, 0
    print_register text_scr, r10

    ldr     r0, =PMU
    ldr     r1, [r0, #PMU_WDT_OFF]
    bic     r1, r1, #1
    str     r1, [r0, #PMU_WDT_OFF]
    ldr     r1, [r0, #PMU_WDT_MASK]
    bic     r1, r1, #1
    str     r1, [r0, #PMU_WDT_MASK]
    say     text_pmu
    ldr     r0, =WDT
    mov     r1, #0
    str     r1, [r0]                    @ stop
    ldr     r1, =WDT_COUNT
    str     r1, [r0, #4]                @ reload value
    str     r1, [r0, #8]                @ counter
    ldr     r1, =((255 << 8) | (1 << 5) | (3 << 3) | 1)
    str     r1, [r0]                    @ prescaler, run, divide by 128, reset
    dsb
    say     text_watchdog

.if KERNEL
    say     text_kernel
    ldr     sp, =__stack_top
    ldr     r0, =__bss_start
    ldr     r1, =__bss_end
    mov     r2, #0
1:  cmp     r0, r1
    strlo   r2, [r0], #4
    blo     1b
    mov     r0, r7                      @ what the bootloader passed in r2
    bl      mantos_arm_entry
    b       .
.elseif HANG
    say     text_hang
hang:
    b       hang
.else
    say     text_reset
    dsb
    ldr     r0, =PMU
    mov     r1, #1
    str     r1, [r0, #PMU_SWRESET]
    dsb
    ldr     r0, =10000000
1:  subs    r0, r0, #1
    bne     1b
    say     text_still_here             @ the watchdog remains
    b       .
.endif

.ltorg

@ Exceptions: record them and restart.
.balign 32
vectors:
    b       .                           @ reset, not reached
    b       on_undefined
    b       on_supervisor
    b       on_prefetch
    b       on_data
    b       .
    b       on_irq
    b       on_fiq

on_undefined:
    adr     r12, probe_secure + 4
    cmp     lr, r12
    movseq  pc, lr
    mov     r9, #1
    b       failed
on_supervisor:
    mov     r9, #2
    b       failed
on_prefetch:
    mov     r9, #3
    b       failed
on_data:
    mov     r9, #4
    b       failed
on_irq:
    mov     r9, #6
    b       failed
on_fiq:
    mov     r9, #7
failed:
    mov     r8, lr
    say     text_exception
    mov     r0, r9
    bl      put_hex
    print_register text_link, r8
    mrc     p15, 0, r0, c5, c0, 0
    print_register text_dfsr, r0
    mrc     p15, 0, r0, c6, c0, 0
    print_register text_dfar, r0
    mov     r0, #'\n'
    bl      put_char
    @ A reloaded kernel waits for the watchdog, which leads to the installed
    @ MantOS; a software restart would lead to LineageOS.
    ldr     r0, =TRIAL
    ldr     r0, [r0]
    ldr     r1, =TRIAL_MARK
    cmp     r0, r1
    beq     .
    ldr     r0, =PMU
    mov     r1, #1
    str     r1, [r0, #PMU_SWRESET]
    b       .
.ltorg

@ Appends the character in r0 to the log. Changes r1 to r3. Start and size stay
@ equal, which the reader takes as data from the beginning.
put_char:
    ldr     r1, =RAM_CONSOLE
    ldr     r2, [r1, #8]
    cmp     r2, #LOG_LIMIT
    bxhs    lr
    add     r3, r1, r2
    strb    r0, [r3, #12]
    add     r2, r2, #1
    str     r2, [r1, #4]
    str     r2, [r1, #8]
    bx      lr

@ Appends the string at r4. Changes r0 to r4 and r12.
put_string:
    mov     r12, lr
1:  ldrb    r0, [r4], #1
    cmp     r0, #0
    bxeq    r12
    bl      put_char
    b       1b

@ Appends the value in r0 as eight hex digits. Changes r0 to r4 and r12.
put_hex:
    mov     r12, lr
    mov     r4, r0
    .rept 8
    mov     r0, r4, lsr #28
    cmp     r0, #10
    addlo   r0, r0, #'0'
    addhs   r0, r0, #'a' - 10
    bl      put_char
    mov     r4, r4, lsl #4
    .endr
    bx      r12
.ltorg

@ Writes back and invalidates every level of data cache by set and way, as the
@ Architecture Reference Manual describes. Uses no memory. Changes r0 to r4,
@ r9 to r12.
clean_data_caches:
    dmb
    mrc     p15, 1, r0, c0, c0, 1       @ CLIDR
    ubfx    r12, r0, #24, #3            @ levels to coherency
    mov     r10, #0                     @ level, times two
    cmp     r12, #0
    beq     5f
1:  add     r2, r10, r10, lsr #1
    lsr     r1, r0, r2
    and     r1, r1, #7
    cmp     r1, #2                      @ no data cache at this level
    blo     4f
    mcr     p15, 2, r10, c0, c0, 0      @ select it
    isb
    mrc     p15, 1, r1, c0, c0, 0       @ CCSIDR
    and     r2, r1, #7
    add     r2, r2, #4                  @ set shift
    ubfx    r3, r1, #3, #10             @ highest way
    clz     r4, r3                      @ way shift
    ubfx    r9, r1, #13, #15            @ highest set
2:  mov     r11, r3
3:  orr     r1, r10, r11, lsl r4
    orr     r1, r1, r9, lsl r2
    mcr     p15, 0, r1, c7, c14, 2      @ clean and invalidate
    subs    r11, r11, #1
    bge     3b
    subs    r9, r9, #1
    bge     2b
4:  add     r10, r10, #2
    cmp     r12, r10, lsr #1
    bhi     1b
5:  mov     r10, #0
    mcr     p15, 2, r10, c0, c0, 0
    dsb
    isb
    bx      lr

text_prefix:        .asciz "\nMANTOS "
text_started:       .asciz " started"
text_cpsr:          .asciz " cpsr="
text_sctlr:         .asciz " sctlr="
text_midr:          .asciz " midr="
text_mpidr:         .asciz " mpidr="
text_actlr:         .asciz " actlr="
text_kernel:        .asciz " starting the kernel\n"
text_r0:            .asciz " r0="
text_r1:            .asciz " r1="
text_r2:            .asciz " r2="
text_pc:            .asciz " pc="
text_scr:           .asciz " scr="
text_pmu:           .asciz " watchdog unmasked"
text_watchdog:      .asciz " watchdog armed"
text_hang:          .asciz " hanging on purpose, the watchdog must restart\n"
text_reset:         .asciz " restarting\n"
text_still_here:    .asciz " software restart did nothing, waiting for the watchdog\n"
text_back:          .asciz " started again without Linux in between, returning to Linux, rst_stat="
text_exception:     .asciz " exception "
text_link:          .asciz " lr="
text_dfsr:          .asciz " dfsr="
text_dfar:          .asciz " dfar="

.balign 4
.if KERNEL
.section .text.mantos_tab_run_id, "ax"
.global mantos_tab_run_id
.type mantos_tab_run_id, %function
mantos_tab_run_id:
    ldr     r0, =RUN_ID
    bx      lr
.ltorg
.size mantos_tab_run_id, . - mantos_tab_run_id
.endif
