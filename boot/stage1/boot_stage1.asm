[org 0x7c00]


init:

    mov bp, 0x9000 ; set stack; grows downwards
    mov sp, bp     ; set stack pointer

    mov ax, 0x00    ; set up memory, to store data in es:bx
    mov es, ax
    mov bx, 0xA000
    mov ax, 0x0000  ; read sector 0

    mov [0x9002], dl

    call disk_init

    call ParseSector
    call disk_load


    ; partition table start at 0x01be
    cmp BYTE[0xA1be], 0x80   ; check if partition is bootable
    jne  error_nobootable



    mov ax, [0xA1be+8]     ; get start of partition
    mov WORD[FAT32_PARTSTART], ax   ; save start sector
    call ParseSector
    call disk_load


    ; get Sectors per Cluster
    xor dx,dx
    mov dl, [0xA00D]
    mov BYTE[FAT32_SECTORSPERCLUSTER], dl

    xor dx,dx
    mov dx, [0xA00E]
    mov WORD[FAT32_RESERVEDSECTORS], dx

    xor dx,dx
    mov dl, [0xA010]
    mov BYTE[FAT32_FATNUMS], dl

    xor dx,dx
    mov dx, [0xA00B]
    mov WORD[FAT32_BYTEPERSECTOR], dx

    xor dx,dx
    mov dx, [0xA024]
    mov WORD[FAT32_FATSECTORS], dx

    xor ax, ax
    add ax, [FAT32_FATSECTORS]
    mov cx, [FAT32_FATNUMS]
    mul cx
    add ax, [FAT32_PARTSTART]
    add ax, [FAT32_RESERVEDSECTORS]




    mov [CURRSECTOR],ax
    mov dx, ax

readSector:
    call ParseSector
    call disk_load


checkValidFile:

    cmp BYTE[bx], 0xe5
    je nextfile

    cmp BYTE[bx+0x0B], 0x0F
    je nextfile

    cmp BYTE[bx], 0x00
    je fin

    ; find BOOT2.SYS
    ; HEX: 42 4f 4f 54 32 20 20 20 . 53 59 53


    cmp WORD[bx], 0x4F42
    jne nextfile
    cmp WORD[bx+2], 0x544F
    jne nextfile
    cmp WORD[bx+4], 0x2032
    jne nextfile
    cmp WORD[bx+6], 0x2020
    jne nextfile
    cmp WORD[bx+8], 0x5953
    jne nextfile
    cmp BYTE[bx+10], 0x53
    jne nextfile

    jmp file_found


nextfile:
    add bx, 0x20
    cmp bx, 0x200
    jl checkValidFile
    add ax, 1
    jmp readSector





file_found:
    xor ax,ax
    mov ax, WORD[BX+26]
    sub ax,2
    mul WORD[FAT32_SECTORSPERCLUSTER]
    add ax, [CURRSECTOR]
    mov [CURRSECTOR], ax
    mov WORD[CURRPOINTER], 0xA000

    mov ecx, 24  ; read 24 sectors | TODO: should be max 8 sectors for one cluster

loop_start:
    mov bx, [CURRPOINTER]

    call ParseSector
    call disk_load

    mov dx, [bx]
    call print_hex

    add bx, 0x200
    mov [CURRPOINTER], bx
    mov ax, [CURRSECTOR]
    add ax, 1
    mov [CURRSECTOR], ax


    loop loop_start

    jmp 0xA000 ;
fin:
    mov dx, 0xEEE1
    call print_hex
    jmp $ ;


; -------- for debugging, change printhex
print_hex:
    ret

;  %include "boot/stage1/print_hex.asm"
;  %include "boot/stage1/print.asm"
; --------

  %include "boot/stage1/disk.asm"

CURRPOINTER dw 0xA000
CURRSECTOR dw 0x0000;
BOOT_DRIVE db 0;  store which drive was used to boot


error_nobootable:
    mov dx, 0xEEE3
    call print_hex
    jmp $

; padding
;times 510 - ($-$$) db 0
;dw 0xaa55
