; Extended BIOS reads use this image's packet and the BIOS drive at 0x9002.
; Input to disk_read_lba: EDX:EAX = LBA. Packet count/buffer select the transfer.
disk_check:
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov ah, 0x41
    mov bx, 0x55aa
    mov dl, [0x9002]
    int 0x13
    jc disk_unsupported
    cmp bx, 0xaa55
    jne disk_unsupported
    test cl, 1
    jz disk_unsupported
    ret
disk_unsupported:
    xor ax, ax
    mov ds, ax
    mov si, msg_ext
    jmp print_halt

disk_read_lba:
    mov [packet+8], eax
    mov [packet+12], edx
disk_read:
    movzx eax, word [packet+2]
    test eax, eax
    jz disk_bad_transfer
    cmp eax, 127
    ja disk_bad_transfer
    mov ecx, eax
    shl ecx, 9
    movzx eax, word [packet+4]
    movzx edx, word [packet+6]
    shl edx, 4
    add eax, edx
    and eax, 0xffff
    add eax, ecx
    cmp eax, 0x10000
    ja disk_bad_transfer
disk_transfer_ok:
    mov byte [retries], 3
disk_retry:
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov si, packet
    mov ah, 0x42
    mov dl, [0x9002]
    int 0x13
    jnc disk_ok
    xor ax, ax
    mov ds, ax
    mov dl, [0x9002]
    int 0x13
    dec byte [retries]
    jnz disk_retry
    xor ax, ax
    mov ds, ax
    mov si, msg_disk
    jmp print_halt
disk_bad_transfer:
    xor ax, ax
    mov ds, ax
    mov si, msg_transfer
    jmp print_halt
disk_ok:
    xor ax, ax
    mov ds, ax
    mov es, ax
    ret

print_halt:
    xor ax, ax
    mov ds, ax
    mov ax, 0xb800
    mov es, ax
    xor di, di
    mov ah, 7
print_character:
    lodsb
    test al, al
    jz disk_halt
    stosw
    jmp print_character
disk_halt:
    jmp $

msg_ext: db "extended disk calls missing", 0
msg_disk: db "disk read failed", 0
msg_transfer: db "bad disk transfer", 0
