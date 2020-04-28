[org 0x7c00]


init:

    mov bp, 0x8000 ; this is an address far away from 0x7c00 so that we don't get overwritten
    mov sp, bp ; if the stack is empty then sp points to bp



    mov [BOOT_DRIVE], dl ;
    mov bx, BOOT_MSG
    call print


    mov ax, 0x00    ; set up memory, to store data in es:bx
    mov es, ax
    mov bx, 0x9000
    mov ax, 0x0000  ; read sector 0

    call disk_init

    call ParseSector
    call disk_load



    ; partition table start at 0x01be
    cmp BYTE[0x91be], 0x80   ; check if partition is bootable
    jne  error_nobootable



    mov ax, [0x91be+8]     ; get start of partition
    mov WORD[FAT32_PARTSTART], ax   ; save start sector
    call ParseSector
    call disk_load

    ; get Sectors per Cluster
    xor dx,dx
    mov dl, [0x900D]
    mov BYTE[FAT32_SECTORSPERCLUSTER], dl
    call print_hex

    xor dx,dx
    mov dx, [0x900E]
    mov WORD[FAT32_RESERVEDSECTORS], dx
    call print_hex

    xor dx,dx
    mov dl, [0x9010]
    mov BYTE[FAT32_FATNUMS], dl
    call print_hex

    xor dx,dx
    mov dx, [0x900B]
    mov WORD[FAT32_BYTEPERSECTOR], dx
    call print_hex

    xor dx,dx
    mov dx, [0x9024]
    mov WORD[FAT32_FATSECTORS], dx
    call print_hex


    xor ax, ax
    add ax, [FAT32_FATSECTORS]
    mov cx, [FAT32_FATNUMS]
    mul cx
    add ax, [FAT32_PARTSTART]
    add ax, [FAT32_RESERVEDSECTORS]


    mov dx, ax
    call print_hex

    call ParseSector
    call disk_load

    mov dx, [0x9000]
    call print_hex


    jmp $ ;

  %include "boot/print.asm"
  %include "boot/print_hex.asm"
  %include "boot/disk.asm"

BOOT_DRIVE db 0;  store which drive was used to boot
BOOT_MSG db "..", 0
ERROR_NOBOOT db "Err1", 0

error_nobootable:
    mov bx, ERROR_NOBOOT
    call print
    jmp $

; padding
;times 510 - ($-$$) db 0
;dw 0xaa55
