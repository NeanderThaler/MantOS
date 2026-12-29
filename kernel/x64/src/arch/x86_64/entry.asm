[bits 64]
; The page tables at fixed addresses, as in page_tables.rs, where a test
; compares them.
%define KERNEL_PML4 0x70000
%define KERNEL_PDPT 0x71000
%define KERNEL_PD 0x72000
%define BOOT_PAGE_TABLES 0x73000

global _start
global switch_context
global start_thread
global thread_trampoline
global user_mode_trampoline
global syscall_stub
global exception_stubs
global reload_trampoline
global reload_trampoline_end
global spurious_master_stub
global spurious_slave_stub
extern __image_end_mark
extern __bss_start
extern __bss_end
extern kernel_main
extern irq0_handler
extern irq1_handler
extern irq12_handler
extern irq_network_handler
extern thread_main
extern scheduler_exit
extern syscall_handler
extern exception_handler

section .text.start
_start:
    ; strict: nasm would shorten the jump, and the reload looks for its bytes.
    jmp strict near .start
    align 8
    dq __image_end_mark - _start
.start:
    cld
    mov rsp, 0x300000
    ; The image header names the end checked here, so a short file cannot
    ; make this instruction inspect the previous kernel's tail.
    mov rax, [rel _start + 8]
    cmp rax, 16
    jb image_incomplete
    mov rdx, 0x2e0000 - 0x100000 - 8
    cmp rax, rdx
    ja image_incomplete
    lea rdx, [rel _start]
    add rax, rdx
    mov rdx, 0x444e45534f544e4d
    cmp [rax], rdx
    jne image_incomplete
    ; The loader fills only the raw image, and RAM keeps its contents across a
    ; warm reset, so BSS must be cleared before any Rust code runs.
    mov rdi, __bss_start
    mov rcx, __bss_end
    sub rcx, rdi
    xor eax, eax
    rep stosb
    call kernel_main
.hang:
    cli
    hlt
    jmp .hang

; Writes a message to the serial port and to the text screen.
image_incomplete:
    mov rsi, incomplete_message
    mov rdi, 0xb8000
.next:
    lodsb
    test al, al
    jz _start.hang
    mov ah, 0x4f
    stosw
    mov bl, al
    mov dx, 0x3fd
.busy:
    in al, dx
    test al, 0x20
    jz .busy
    mov dx, 0x3f8
    mov al, bl
    out dx, al
    jmp .next
incomplete_message:
    db "MantOS: incomplete kernel set. Install current/kernel.sys and set.yml again.", 0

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

; A masked 8259 line can still raise its lowest-priority vector. The PIC does
; not mark it in service, so only a spurious slave IRQ needs a master EOI.
spurious_master_stub:
    iretq

spurious_slave_stub:
    push rax
    mov al, 0x20
    out 0x20, al
    pop rax
    iretq

; One stub per CPU exception. Vectors without a hardware error code push zero
; so that every frame matches ExceptionFrame in exception.rs.
%assign vector 0
%rep 32
exception_%+vector:
%if !(vector = 8 || (vector >= 10 && vector <= 14) || vector = 17 || vector = 21 || vector = 29 || vector = 30)
    push qword 0
%endif
    push qword vector
    jmp exception_common
%assign vector vector + 1
%endrep

exception_common:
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
    mov rdi, rsp
    call exception_handler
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
    add rsp, 16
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
    ; Loading fs above cleared its base, which holds the thread pointer.
    mov rax, [rsp]
    mov rdx, [rax + 24]
    mov eax, edx
    shr rdx, 32
    mov ecx, 0xc0000100         ; IA32_FS_BASE
    wrmsr
    mov rax, [rsp]
    mov rdx, [rax]
    mov rcx, [rax + 8]
    mov rdi, [rax + 16]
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

; Replaces the running kernel by the image in the rcx pages whose addresses are
; listed at rsi, and starts it, in the state the pre-kernel leaves: the boot page tables and a flat GDT. Copied to
; low memory before it runs, so it may only use addresses relative to itself.
section .rodata
align 16
reload_trampoline:
    cli
    cld
    lea rsp, [rel reload_trampoline]
    mov rax, KERNEL_PML4        ; the kernel's page tables, with the direct map
    mov cr3, rax
    mov r9, rcx
    mov rdi, 0x100000
    ; Do not leave the previous image or its BSS behind a short new image.
    mov ecx, (0x2e0000 - 0x100000) / 8
    xor eax, eax
    rep stosq
    mov rdi, 0x100000
    mov r8, rsi
.page:
    mov rsi, [r8]
    mov ecx, 512
    rep movsq
    add r8, 8
    dec r9
    jnz .page
    ; The tables of prepare_long_mode in Loader64.cpp: the first 64 MiB, with
    ; the program and its stack open to user mode.
    xor ebx, ebx
.table:
    mov rax, rbx
    shl rax, 12
    or rax, 3
    cmp rbx, 0x400
    jb .entry
    cmp rbx, 0x500
    jb .user
    cmp rbx, 0x700
    jb .entry
    cmp rbx, 0x800
    jae .entry
.user:
    or rax, 4
.entry:
    mov [BOOT_PAGE_TABLES + rbx * 8], rax
    inc rbx
    cmp rbx, 32 * 512
    jb .table
    ; The CPU walks these tables meanwhile, so an entry in use is never cleared:
    ; only the unused ones, and the used ones get their value at once.
    xor eax, eax
    mov ecx, 511
    mov rdi, KERNEL_PML4 + 8
    rep stosq
    mov ecx, 511
    mov rdi, KERNEL_PDPT + 8
    rep stosq
    mov ecx, 512 - 32
    mov rdi, KERNEL_PD + 32 * 8
    rep stosq
    mov qword [KERNEL_PML4], KERNEL_PDPT | 7
    mov qword [KERNEL_PDPT], KERNEL_PD | 7
    xor ebx, ebx
    mov rax, BOOT_PAGE_TABLES | 7
.directory:
    mov [KERNEL_PD + rbx * 8], rax
    add rax, 0x1000
    inc ebx
    cmp ebx, 32
    jb .directory
    mov rax, cr3
    mov cr3, rax
    ; The running kernel's GDT was in the memory that now holds the new one.
    lea rax, [rel .gdt]
    mov [rel .descriptor + 2], rax
    lgdt [rel .descriptor]
    push 0x08
    lea rax, [rel .code]
    push rax
    o64 retf
.code:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ss, ax
    mov rax, 0x100000
    jmp rax
align 8
.gdt:
    dq 0
    dq 0x00209A0000000000
    dq 0x0000920000000000
.descriptor:
    dw .descriptor - .gdt - 1
    dq 0
reload_trampoline_end:

align 8
exception_stubs:
%assign vector 0
%rep 32
    dq exception_%+vector
%assign vector vector + 1
%endrep
