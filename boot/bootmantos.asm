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

    mov dx, [0x9000]
    call print_hex


    ; partition table start at 0x01be
    cmp BYTE[0x91be], 0x80   ; check if partition is bootable
    jne  error_nobootable

    mov ax, 0x0800 ;[0x91be+8]     ; get start of partition
    call ParseSector
    call disk_load

    mov dx, [0x9000]
    call print_hex

    mov dx,0x1234
    call print_hex

    jmp $ ;

  %include "boot/print.asm"
  %include "boot/print_hex.asm"
  %include "boot/disk.asm"

BOOT_DRIVE db 0;  store which drive was used to boot
BOOT_MSG db "Booting...", 0
ERROR_NOBOOT db "part 1 not bootable", 0

error_nobootable:
    mov bx, ERROR_NOBOOT
    call print
    jmp $

; padding
;times 510 - ($-$$) db 0
;dw 0xaa55
