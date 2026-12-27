global bios_disk_read
global bios_video_call
global bios_disk_error
global bios_protected_return

section .text.bios exec
[bits 32]
bios_disk_read:
    mov eax, [esp + 16]
    test eax, eax
    jz bios_disk_invalid
    cmp eax, 127
    ja bios_disk_invalid
    mov eax, [esp + 4]
    mov [0x9808], eax
    mov eax, [esp + 8]
    mov [0x980c], eax
    mov eax, [esp + 12]
    mov [0x9810], eax
    mov eax, [esp + 16]
    mov [0x9802], ax
    shl eax, 9
    mov [0x981c], eax
    mov word [0x9800], 0x10
    mov word [0x9804], 0
    mov word [0x9806], 0x6000
    mov word [0x981a], 3
    mov byte [0x9819], 0
bios_call:
    mov byte [0x9818], 0

    pushfd
    cli
    push ebp
    push ebx
    push ecx
    push edx
    push esi
    push edi
    push eax
    mov [0x9930], esp
    mov [0x9920], ds
    mov [0x9922], es
    mov [0x9924], fs
    mov [0x9926], gs
    mov [0x9928], ss
    sgdt [0x9900]
    sidt [0x9908]
    lgdt [bios_gdt_descriptor]
    mov esi, 0x10000
    mov edi, 0x6000
    mov ecx, 0x200
    cld
    rep movsb
    jmp 0x08:bios_pm16_entry

[bits 16]
bios_pm16_entry:
    ; Real mode keeps the limits and sizes of the segments, so use 16-bit ones.
    mov ax, 0x20
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ss, ax
    ; The BIOS needs its interrupt table at address 0, whatever was loaded before.
    lidt [dword 0x6000 + (bios_real_idt - bios_real_entry)]
    mov eax, cr0
    mov [0x9910], eax
    and eax, 0x7ffffffe
    mov cr0, eax
    jmp 0:0x6000
[bits 32]

align 8
bios_gdt_start:
    dq 0
    dq 0x000f9a000000ffff
    dq 0x00cf92000000ffff
    dq 0x00cf9a000000ffff
    dq 0x000092000000ffff
bios_gdt_end:
bios_gdt_descriptor:
    dw bios_gdt_end - bios_gdt_start - 1
    dd bios_gdt_start

; bool bios_video_call(uint16_t* registers, uint8_t* output, uint32_t bytes)
; Calls INT 10h with AX, BX and CX from `registers` and ES:DI at 0x60000, stores
; AX back and copies `bytes` of that buffer to `output`.
bios_video_call:
    mov eax, [esp + 4]
    mov edx, [eax]
    mov [0x9830], edx
    mov dx, [eax + 4]
    mov [0x9834], dx
    mov eax, [esp + 8]
    mov [0x9810], eax
    mov eax, [esp + 12]
    mov [0x981c], eax
    mov byte [0x9819], 1
    jmp bios_call

bios_disk_invalid:
    mov byte [0x9818], 4
    xor eax, eax
    ret

bios_disk_error:
    movzx eax, byte [0x9818]
    ret

bios_protected_return:
    mov ax, 0x10
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ss, ax
    lgdt [0x9900]
    mov esp, [0x9930]
    lidt [0x9908]
    cmp byte [0x9818], 1
    jne .no_copy
    mov esi, 0x60000
    mov edi, [0x9810]
    mov ecx, [0x981c]
    cld
    rep movsb
.no_copy:
    mov ax, [0x9920]
    mov ds, ax
    mov ax, [0x9922]
    mov es, ax
    mov ax, [0x9924]
    mov fs, ax
    mov ax, [0x9926]
    mov gs, ax
    mov ax, [0x9928]
    mov ss, ax
    pop eax
    pop edi
    pop esi
    pop edx
    pop ecx
    pop ebx
    pop ebp
    movzx eax, byte [0x9818]
    cmp eax, 1
    sete al
    movzx eax, al
    popfd
    ret

section .bios.real
[bits 16]
bios_real_entry:
    cli
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ss, ax
    ; Below the code, down to the BIOS data area: room for a USB BIOS.
    mov esp, 0x6000
    cld
    cmp byte [0x9819], 1
    je .video
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov ah, 0x41
    mov bx, 0x55aa
    mov dl, [0x9002]
    mov di, 0xb800
    mov gs, di
    mov word [gs:158], 0x0e31
    sti
    int 0x13
    cli
    mov di, 0xb800
    mov gs, di
    mov word [gs:158], 0x0e32
    jc .unsupported
    cmp bx, 0xaa55
    jne .unsupported
    test cl, 1
    jz .unsupported
.real_retry:
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov si, 0x9800
    mov ah, 0x42
    mov dl, [0x9002]
    mov di, 0xb800
    mov gs, di
    mov word [gs:158], 0x0e33
    sti
    int 0x13
    cli
    pushf
    mov di, 0xb800
    mov gs, di
    mov word [gs:158], 0x0e34
    popf
    pushf
    xor ax, ax
    mov ds, ax
    mov es, ax
    popf
    jnc .ok
    xor ax, ax
    mov ds, ax
    mov dl, [0x9002]
    sti
    int 0x13
    cli
    mov cx, [0x981a]
    dec cx
    mov [0x981a], cx
    jnz .real_retry
    mov byte [0x9818], 3
    jmp .done
.video:
    mov ax, 0x6000
    mov es, ax
    xor di, di
    mov ax, [0x9830]
    mov bx, [0x9832]
    mov cx, [0x9834]
    sti
    int 0x10
    cli
    xor bx, bx
    mov ds, bx
    mov [0x9830], ax
    cmp ax, 0x004f
    je .ok
    mov byte [0x9818], 3
    jmp .done
.unsupported:
    mov byte [0x9818], 2
    jmp .done
.ok:
    mov byte [0x9818], 1
.done:
    xor ax, ax
    mov ds, ax
    mov es, ax
    lgdt [0x9900]
    lidt [0x9908]
    mov eax, [0x9910]
    mov cr0, eax
    jmp 0x08:bios_protected_return
bios_real_idt:
    dw 0x3ff
    dd 0
