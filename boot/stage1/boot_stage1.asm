[org 0x7c00]
[bits 16]
entry:
    cli
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ss, ax
    mov sp, 0x7000
    cld
    mov [0x9002], dl
    sti
    call disk_check
    xor eax, eax
    xor edx, edx
    call disk_read_lba
    mov bx, 0x81be
    mov cx, 4
find_part:
    mov al, [bx+4]
    cmp al, 0x0b
    je have_part
    cmp al, 0x0c
    je have_part
    add bx, 16
    loop find_part
    mov si, msg_fat
    jmp print_halt
have_part:
    mov eax, [bx+8]
    mov [0xb000], eax
    mov eax, [bx+12]
    mov [0xb004], eax
    mov eax, [0xb000]
    sub eax, 8
    jc disk_bad_lba
    mov [packet+8], eax
    mov dword [packet+12], 0
    mov byte [packet+2], 8
    mov word [packet+4], 0
    mov word [packet+6], 0xc00
    xor edx, edx
    call disk_read_lba
    jmp 0:0xc000

disk_bad_lba:
    mov si, msg_bad_lba
    jmp print_halt

%include "boot/stage1/disk.asm"
packet:
    db 0x10, 0
    dw 1, 0x8000, 0
    dq 0
retries: db 0
msg_fat: db "FAT32 partition missing", 0
msg_bad_lba: db "bad LBA", 0
times 446 - ($ - $$) db 0
times 510 - ($ - $$) db 0
dw 0xaa55
