[org 0x7c00]


init:

    mov bp, 0x8000 ; this is an address far away from 0x7c00 so that we don't get overwritten
    mov sp, bp ; if the stack is empty then sp points to bp



    mov [BOOT_DRIVE], dl ;
    mov bx, BOOT_MSG
    call print

    mov dx, [BOOT_DRIVE]
    call print_hex


    mov ax, 0x00
    mov es, ax
    mov bx, 0x9000
    mov dh, 0x01
    mov cl, 0x80
    call disk_load

    mov dx, [0x9002]
    call print_hex


    jmp $ ;

  %include "boot/print.asm"
  %include "boot/print_hex.asm"
  %include "boot/disk.asm"

BOOT_DRIVE db 0;  store which drive was used to boot
BOOT_MSG db "Booting...", 0


; padding
times 510 - ($-$$) db 0
dw 0xaa55
