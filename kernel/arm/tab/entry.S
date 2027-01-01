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
.ifndef EMMC_SNAPSHOT
.equ EMMC_SNAPSHOT, 0
.endif
.if EMMC_SNAPSHOT && (KERNEL || HANG)
.error "eMMC snapshot must be a standalone, returning probe"
.endif
.ifndef EMMC_STATUS_RCA
.equ EMMC_STATUS_RCA, 0
.endif
.ifndef EMMC_LBA0
.equ EMMC_LBA0, 0
.endif
.ifndef EMMC_EXIT
.equ EMMC_EXIT, 0
.endif
.ifndef EMMC_KEYS
.equ EMMC_KEYS, 0
.endif
.ifndef EMMC_BOOTSTRAP
.equ EMMC_BOOTSTRAP, 0
.endif
.ifndef EMMC_DEFAULT
.equ EMMC_DEFAULT, 0
.endif
.ifndef EMMC_RUNTIME_TRIAL
.equ EMMC_RUNTIME_TRIAL, 0
.endif
.if EMMC_LBA0 && (!KERNEL || !EMMC_STATUS_RCA)
.error "eMMC LBA0 probe needs a kernel and explicit RCA"
.endif
.if EMMC_STATUS_RCA && ((KERNEL && !EMMC_LBA0) || HANG || EMMC_SNAPSHOT || EMMC_STATUS_RCA > 0xffff || EMMC_STATUS_RCA < 0)
.error "incompatible CMD13 probe options"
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

.if EMMC_SNAPSHOT
.macro snapshot label, offset
    ldr     r0, [r5, #\offset]
    print_register \label, r0
.endm
.endif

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
.if EMMC_BOOTSTRAP
    @ Android owns the RAM console again after a normal boot, but need not
    @ overwrite the separate trial word. Only a recognizable Linux log can
    @ override a retained marker; a missing or damaged log cannot.
    ldr     r1, =RAM_CONSOLE
    ldr     r2, [r1]
    ldr     r3, =0x43474244
    cmp     r2, r3
    bne     8f
    ldr     r2, [r1, #8]
    cmp     r2, #12
    blo     8f
    ldr     r2, [r1, #4]
    ldr     r3, [r1, #8]
    cmp     r2, r3
    bhi     8f
    ldr     r2, [r1, #12]
    ldr     r3, =0x2020205b         @ "[   " from the Linux timestamp
    cmp     r2, r3
    bne     8f
    ldr     r2, [r1, #16]
    ldr     r3, =0x302e3020         @ " 0.0"
    cmp     r2, r3
    moveq   r9, #0
8:
    ldr     r1, =FALLBACK_MARK
    cmp     r9, r1
    beq     1f                         @ keep refusing if reset re-enters more than once
.endif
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
.if EMMC_BOOTSTRAP
    @ Internal bootstrap is one-shot even when its payload failed before
    @ initializing the console, or if a loader was staged as a payload.
    ldr     r0, =TRIAL_MARK
    cmp     r9, r0
.if EMMC_DEFAULT
    beq     mantos_emmc_default_park
.else
    beq     emmc_exit_retry
.endif
    ldr     r0, =FALLBACK_MARK
    cmp     r9, r0
.if EMMC_DEFAULT
    beq     mantos_emmc_default_park
.else
    beq     emmc_exit_retry
.endif
    ldr     r0, =RELOADED
    cmp     r5, r0
.if EMMC_DEFAULT
    beq     mantos_emmc_default_park
.else
    beq     emmc_exit_retry
.endif
.endif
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
.if EMMC_DEFAULT
    b       mantos_emmc_default_park
.elseif EMMC_EXIT
    b       emmc_exit_retry
.endif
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

.if EMMC_SNAPSHOT
    @ SM-T805 opt-in only. LineageOS Universal5420 channel 0 has this bus
    @ gate and address. Never open a gate, issue a command, or read the FIFO.
    @ The real watchdog is already running if a device read stalls the CPU.
    say     text_emmc_begin
    ldr     r5, =0x10020000            @ CMU top register window
    ldr     r6, [r5, #0x944]           @ CLKGATE_IP_FSYS
    print_register text_emmc_gate, r6
    tst     r6, #(1 << 12)            @ dw_mmc.0 bus clock
    beq     emmc_gated
    snapshot text_emmc_src, 0x244     @ CLKSRC_FSYS
    snapshot text_emmc_mask, 0x340    @ CLKSRC_MASK_FSYS
    snapshot text_emmc_div, 0x54c     @ CLKDIV_FSYS1
    snapshot text_emmc_sclk, 0x840    @ CLKGATE_TOP_SCLK_FSYS
    ldr     r5, =0x12200000
    ldr     r0, [r5, #0x6c]           @ VERID
    mov     r6, r0
    print_register text_emmc_version, r6
    uxth    r0, r6
    cmp     r0, #0
    ldrne   r1, =0xffff
    cmpne   r0, r1
    beq     emmc_invalid
    ldr     r0, [r5, #0x70]           @ HCON
    print_register text_emmc_hcon, r0
    ldr     r0, [r5, #0x10]           @ CLKENA
    print_register text_emmc_clkena, r0
    ldr     r0, [r5, #0x08]           @ CLKDIV
    print_register text_emmc_clkdiv, r0
    ldr     r0, [r5, #0x18]           @ CTYPE
    print_register text_emmc_ctype, r0
    ldr     r0, [r5, #0x48]           @ STATUS
    print_register text_emmc_status, r0
    snapshot text_emmc_ctrl, 0x00     @ CTRL: reset and DMA enables
    snapshot text_emmc_pwren, 0x04    @ PWREN: host output, not rail voltage
    snapshot text_emmc_cmd, 0x2c      @ CMD: read only; do not issue a command
    snapshot text_emmc_uhs, 0x74      @ UHS_REG
    snapshot text_emmc_bmod, 0x80     @ BMOD: internal DMA control
    snapshot text_emmc_clksel, 0x9c   @ CLKSEL: Exynos timing/divider
    ldr     r5, =0x13410000           @ GPIO part T, GPC0 is the first bank
    snapshot text_emmc_gpc0, 0x00     @ CON: command/clock/data mux
    snapshot text_emmc_gpc0dat, 0x04  @ DAT: includes eMMC_EN latch
    snapshot text_emmc_gpc3, 0x60     @ CON: upper four data lines
    @ Read this last: the security window might not be readable in this mode.
    say     text_emmc_smu
    ldr     r5, =0x12201000
    snapshot text_emmc_mpsec, 0x10
    snapshot text_emmc_mpsbegin, 0x200
    snapshot text_emmc_mpsend, 0x204
    snapshot text_emmc_mpsctrl, 0x20c
    say     text_emmc_ok
    b       emmc_done
emmc_gated:
    say     text_emmc_gated
    b       emmc_done
emmc_invalid:
    say     text_emmc_invalid
emmc_done:
.endif

.if EMMC_STATUS_RCA
.if EMMC_LBA0
    ldr     r0, =RELOADED
    cmp     r5, r0
    beq     status_refused
    ldr     sp, =__stack_top
    str     r7, [sp, #-8]!           @ preserve bootloader ATAGS through CMD13
.if EMMC_DEFAULT || EMMC_RUNTIME_TRIAL
    @ Watchdog reset during takeover must not reattempt storage.
    ldr     r0, =TRIAL
    ldr     r1, =TRIAL_MARK
    str     r1, [r0]
    mov     r1, #0
    str     r1, [r0, #4]
    dsb     sy
.if EMMC_RUNTIME_TRIAL
    say     text_runtime_trial_takeover
.endif
.endif
.endif
    @ One native MMC SEND_STATUS, no DATA_EXPECTED, no FIFO, no clock or
    @ protection changes. Match the observed host configuration; do not
    @ reset the controller or change bus width, DDR timing, or card state.
    say     text_status_begin
    ldr     r0, =EMMC_STATUS_RCA
    print_register text_status_rca, r0
    ldr     r5, =0x10020944
    ldr     r0, [r5]
    tst     r0, #(1 << 12)
    beq     status_refused
    ldr     r5, =0x12200000
    ldr     r0, [r5, #0x6c]
    ldr     r1, =0x5342250a
    cmp     r0, r1
    bne     status_refused
    ldr     r0, [r5, #0x70]           @ HCON
    ldr     r1, =0x00e42541
    cmp     r0, r1
    bne     status_refused
    ldr     r0, [r5, #0x04]           @ PWREN
    cmp     r0, #1
    bne     status_refused
    ldr     r0, [r5, #0x08]           @ CLKDIV
    cmp     r0, #1
    bne     status_refused
    ldr     r0, [r5, #0x10]           @ CLKENA, inherited clock
    cmp     r0, #1
    bne     status_refused
    ldr     r0, [r5, #0x18]           @ CTYPE: 8-bit slot 0
    cmp     r0, #0x10000
    bne     status_refused
    ldr     r0, [r5, #0x74]           @ UHS_REG: inherited DDR
    cmp     r0, #0x10000
    bne     status_refused
    ldr     r0, [r5, #0x9c]           @ CLKSEL
    ldr     r1, =0x03020001
    cmp     r0, r1
    bne     status_refused
    ldr     r0, [r5, #0x2c]
    tst     r0, #(1 << 31)            @ command pending
    bne     status_refused
    ldr     r8, =0xbffe0600           @ DMA request, FIFO count, data busy bits
    ldr     r0, [r5, #0x48]
    tst     r0, r8
    bne     status_refused
    ldr     r9, [r5, #0x00]
    tst     r9, #7                    @ no controller, FIFO or DMA reset pending
    bne     status_refused
    ldr     r10, [r5, #0x80]
    tst     r10, #1                   @ no IDMAC reset pending
    bne     status_refused

    @ The LineageOS driver disconnects IDMAC in CTRL before clearing DE/FB
    @ in BMOD, then resets only IDMAC. Also disconnect external DMA and
    @ mask both interrupt sources; no descriptors or data registers touched.
    mov     r0, #0
    str     r0, [r5, #0x24]           @ INTMASK
    str     r0, [r5, #0x90]           @ IDINTEN
    ldr     r11, =0x02000030          @ CTRL.USE_IDMAC | DMA_ENABLE | INT_ENABLE
    bic     r9, r9, r11
    str     r9, [r5, #0x00]
    dsb
    bic     r10, r10, #0x82          @ BMOD.DE and FB
    str     r10, [r5, #0x80]
    dsb
    orr     r0, r10, #1              @ IDMAC software reset (not an MMC reset)
    str     r0, [r5, #0x80]
    dsb
    ldr     r7, =100000
3:  ldr     r0, [r5, #0x80]
    tst     r0, #1
    beq     4f
    subs    r7, r7, #1
    bne     3b
    b       status_refused
4:  tst     r0, #0x82
    bne     status_refused
    ldr     r0, [r5, #0x00]
    tst     r0, r11
    bne     status_refused
    tst     r0, #7
    bne     status_refused
    ldr     r0, [r5, #0x24]
    ldr     r1, [r5, #0x90]
    orrs    r0, r0, r1
    bne     status_refused
    ldr     r0, [r5, #0x48]
    tst     r0, r8
    bne     status_refused
    ldr     r0, [r5, #0x2c]
    tst     r0, #(1 << 31)
    bne     status_refused
    say     text_status_pio
    ldr     r6, =0x1146               @ command errors and CMD_DONE only
    str     r6, [r5, #0x44]           @ W1C, preserve data flags
    dsb
    ldr     r0, [r5, #0x44]
    tst     r0, r6                    @ never accept a stale CMD_DONE
    bne     status_refused
    ldr     r0, =EMMC_STATUS_RCA << 16
    str     r0, [r5, #0x28]
    ldr     r0, =0xa000214d           @ START | HOLD | WAIT | CRC | RESP | CMD13
    dsb
    str     r0, [r5, #0x2c]
    dsb
    ldr     r7, =100000               @ finite poll budget, watchdog also armed
1:  ldr     r0, [r5, #0x44]
    tst     r0, r6
    bne     2f
    subs    r7, r7, #1
    bne     1b
    say     text_status_timeout
    b       status_failed
2:  mov     r7, r0
    print_register text_status_irq, r7
    and     r0, r7, r6
    cmp     r0, #4                    @ exactly CMD_DONE, no command error
    bne     status_failed
    ldr     r7, [r5, #0x30]
    print_register text_status_r1, r7
    ldr     r0, =0xffffffdf           @ require READY + TRAN; APP_CMD ignored
    and     r0, r7, r0
    cmp     r0, #0x900
    bne     status_failed
    say     text_status_ok
.if EMMC_LBA0
    ldr     r7, [sp], #8
.endif
    b       status_finished
status_refused:
    say     text_status_refused
status_failed:
.if EMMC_DEFAULT
    b       mantos_emmc_default_park
.elseif EMMC_EXIT
    b       mantos_emmc_diagnostic_exit
.else
.if EMMC_LBA0
    b       normal_probe_reset
.endif
.endif
status_finished:
.endif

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
.endif
.if (!KERNEL && !HANG) || EMMC_LBA0
normal_probe_reset:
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

.if EMMC_DEFAULT
.global mantos_emmc_default_park
.type mantos_emmc_default_park, %function
mantos_emmc_default_park:
    cpsid   aif
    ldr     r0, =WDT
    mov     r1, #0
    str     r1, [r0]                    @ Do not reset back into BOOT.
    dsb     sy
    say     text_default_park
1:  wfi
    b       1b
.size mantos_emmc_default_park, . - mantos_emmc_default_park
.endif

.if EMMC_EXIT
    @ This entry is called from Rust before MMU or interrupts are enabled.
    @ Preserve the watchdog as a fallback, but give SWRESET a fresh window.
.global mantos_emmc_diagnostic_exit
.type mantos_emmc_diagnostic_exit, %function
mantos_emmc_diagnostic_exit:
    cpsid   aif
    say     text_exit_initial
.if EMMC_KEYS
    b       emmc_keys_wait             @ may run before a stack is installed
.else
    b       emmc_exit_reset
.endif
emmc_exit_retry:
    say     text_exit_retry
.if EMMC_RUNTIME_TRIAL
    b       mantos_emmc_diagnostic_exit  @ bounded key release on watchdog re-entry too
.endif
.if EMMC_KEYS
    bl      emmc_keys_snapshot
.endif
emmc_exit_reset:
    ldr     r5, =WDT
    ldr     r6, [r5, #0x08]
    print_register text_exit_wtcnt, r6
    ldr     r6, [r5, #0x00]
    print_register text_exit_wtcon, r6
    and     r6, r6, #0x21
    cmp     r6, #0x21
    ldreq   r6, [r5, #0x04]
    streq   r6, [r5, #0x08]          @ refresh once only if already running
    ldr     r5, =PMU
    ldr     r0, =0x12345678
    str     r0, [r5, #PMU_INFORM2]
    ldr     r0, =0x12345670
    str     r0, [r5, #PMU_INFORM3]
    dsb     sy
    ldr     r6, [r5, #PMU_INFORM2]
    print_register text_exit_inform2, r6
    ldr     r6, [r5, #PMU_INFORM3]
    print_register text_exit_inform3, r6
    say     text_exit_request
    dsb     sy
    mov     r0, #1
    str     r0, [r5, #PMU_SWRESET]
    dsb     sy
    ldr     r0, =10000000
1:  subs    r0, r0, #1
    bne     1b
    say     text_exit_returned
    dsb     sy
    b       .
.size mantos_emmc_diagnostic_exit, . - mantos_emmc_diagnostic_exit

.if EMMC_KEYS
    @ GPX0.2/3/5 and GPX2.2 are active low. Read data latches only;
    @ do not change the bootloader's pinmux or pulls.
.macro sample_keys
    ldr     r6, [r5, #0x04]
    ldr     r7, [r5, #0x44]
    and     r6, r6, #0x2c
    and     r7, r7, #0x04
.endm
emmc_keys_snapshot:
    mov     r10, lr
    ldr     r5, =0x13400c00
    sample_keys
    say     text_keys_sample
    print_register text_keys_gpx0, r6
    print_register text_keys_gpx2, r7
    bx      r10

emmc_keys_wait:
    bl      emmc_keys_snapshot
    ldr     r8, =WDT
    ldr     r0, [r8]
    and     r0, r0, #0x21
    cmp     r0, #0x21
    bne     4f
    ldr     r9, [r8, #0x04]
    cmp     r9, #256
    blo     4f
    str     r9, [r8, #0x08]          @ one fresh window; no feeding in the loop
    dsb     sy
    mov     r12, r9, lsr #2          @ cap at one quarter of watchdog time
    sub     r12, r9, r12
    mov     r10, #0                  @ no continuous release observed yet
    ldr     r4, =40000000            @ also bounded if WTCNT is stuck
1:  ldr     r0, [r8, #0x08]
    cmp     r0, r12
    bls     3f
    sample_keys
    cmp     r6, #0x2c
    cmpeq   r7, #0x04
    movne   r10, #0
    bne     2f
    cmp     r10, #0
    moveq   r10, r0
    subs    r1, r10, r0
    cmppl   r1, r9, lsr #7           @ stable release for ~1/128 of the window
    bhs     5f
2:  subs    r4, r4, #1
    bne     1b
3:  say     text_keys_timeout
    b       6f
4:  say     text_keys_unavailable
    b       6f
5:  say     text_keys_released
6:  bl      emmc_keys_snapshot
    b       emmc_exit_reset
.endif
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
.if EMMC_KEYS || EMMC_DEFAULT || EMMC_RUNTIME_TRIAL
    ldr     r12, =probe_secure + 4   @ added key code can put ADR out of range
.else
    adr     r12, probe_secure + 4
.endif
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
.if EMMC_DEFAULT
    b       mantos_emmc_default_park
.endif
.if EMMC_RUNTIME_TRIAL
    b       mantos_emmc_diagnostic_exit
.endif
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
.if EMMC_RUNTIME_TRIAL && !EMMC_BOOTSTRAP
    mrc     p15, 0, r2, c1, c0, 0
    tst     r2, #1
    ldrne   r1, =0x1a000000           @ platform::TAB_LOG after runtime enables MMU
.endif
    ldr     r2, [r1, #8]
    cmp     r2, #LOG_LIMIT
    bxhs    lr
    add     r3, r1, r2
    strb    r0, [r3, #12]
    add     r2, r2, #1
    @ Android discards the log if reset leaves start greater than size.
    str     r2, [r1, #8]
    dmb     sy
    str     r2, [r1, #4]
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
.if EMMC_DEFAULT
text_default_park:  .asciz " INTERNAL DEFAULT PARKED; use hardware recovery keys\n"
.endif
.if EMMC_RUNTIME_TRIAL
text_runtime_trial_takeover: .asciz " INTERNAL RUNTIME TRIAL: before MMC takeover\n"
.endif
.if EMMC_EXIT
text_exit_initial:  .asciz " EMMC EXIT initial"
text_exit_retry:    .asciz " EMMC EXIT recovery re-entry"
text_exit_wtcnt:    .asciz " wtcnt="
text_exit_wtcon:    .asciz " wtcon="
text_exit_inform2:  .asciz " inform2="
text_exit_inform3:  .asciz " inform3="
text_exit_request:  .asciz " EMMC EXIT requesting PMU SWRESET"
text_exit_returned: .asciz " EMMC EXIT SWRESET returned; not feeding watchdog"
.if EMMC_KEYS
text_keys_sample:   .asciz " EMMC EXIT keys (active low)"
text_keys_gpx0:     .asciz " gpx0="
text_keys_gpx2:     .asciz " gpx2="
text_keys_timeout:  .asciz " EMMC EXIT key release wait expired"
text_keys_unavailable: .asciz " EMMC EXIT key wait skipped: watchdog unavailable"
text_keys_released: .asciz " EMMC EXIT keys released"
.endif
.endif
text_exception:     .asciz " exception "
text_link:          .asciz " lr="
text_dfsr:          .asciz " dfsr="
text_dfar:          .asciz " dfar="
.if EMMC_SNAPSHOT
text_emmc_begin:    .asciz " EMMC SNAPSHOT begin (no media I/O)"
text_emmc_gate:     .asciz " gate="
text_emmc_src:      .asciz " fsys_src="
text_emmc_mask:     .asciz " fsys_mask="
text_emmc_div:      .asciz " fsys_div="
text_emmc_sclk:     .asciz " fsys_sclk="
text_emmc_version:  .asciz " verid="
text_emmc_hcon:     .asciz " hcon="
text_emmc_clkena:   .asciz " clkena="
text_emmc_clkdiv:   .asciz " clkdiv="
text_emmc_ctype:    .asciz " ctype="
text_emmc_status:   .asciz " status="
text_emmc_ctrl:     .asciz " ctrl="
text_emmc_pwren:    .asciz " pwren="
text_emmc_cmd:      .asciz " cmd="
text_emmc_uhs:      .asciz " uhs="
text_emmc_bmod:     .asciz " bmod="
text_emmc_clksel:   .asciz " clksel="
text_emmc_gpc0:     .asciz " gpc0con="
text_emmc_gpc0dat:  .asciz " gpc0dat="
text_emmc_gpc3:     .asciz " gpc3con="
text_emmc_smu:      .asciz " EMMC SNAPSHOT protection registers"
text_emmc_mpsec:    .asciz " mpsecurity="
text_emmc_mpsbegin: .asciz " mpsbegin="
text_emmc_mpsend:   .asciz " mpsend="
text_emmc_mpsctrl:  .asciz " mpsctrl="
text_emmc_ok:       .asciz " EMMC SNAPSHOT complete (not a media read)"
text_emmc_gated:    .asciz " EMMC SNAPSHOT skipped: bus clock gated"
text_emmc_invalid:  .asciz " EMMC SNAPSHOT stopped: invalid host version"
.endif

.if EMMC_STATUS_RCA
text_status_begin:   .asciz " EMMC CMD13 begin (no data transfer)"
text_status_rca:     .asciz " rca="
text_status_pio:     .asciz " EMMC PIO takeover verified (DMA off, no data transfer)"
text_status_irq:     .asciz " rintsts="
text_status_r1:      .asciz " r1="
text_status_timeout: .asciz " EMMC CMD13 timeout"
text_status_refused: .asciz " EMMC CMD13 refused: host not safe for PIO"
text_status_ok:      .asciz " EMMC CMD13 ready (not a sector read)"
.endif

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
