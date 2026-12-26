[bits 32]
; The PML4 which prepare_long_mode in Loader64.cpp builds. A test of the kernel
; (page_tables.rs) compares the address with its own.
%define PML4_ADDRESS 0x70000

global enter_long_mode
extern gdt64_descriptor

enter_long_mode:
    cli
    cld
    mov esi, [esp + 4]
    lgdt [gdt64_descriptor]

    mov eax, cr4
    or eax, 0x20
    mov cr4, eax

    mov eax, PML4_ADDRESS
    mov cr3, eax

    mov ecx, 0xC0000080
    rdmsr
    or eax, 0x900            ; LME and NXE: shared data pages are non-executable
    wrmsr

    mov eax, cr0
    or eax, 0x80000000
    mov cr0, eax

    jmp 0x08:long_mode_entry

[bits 64]
long_mode_entry:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ss, ax
    mov rax, rsi
    jmp rax

align 8
gdt64_start:
    dq 0
gdt64_code:
    dq 0x00209A0000000000
gdt64_data:
    dq 0x0000920000000000
gdt64_end:

gdt64_descriptor:
    dw gdt64_end - gdt64_start - 1
    dd gdt64_start
