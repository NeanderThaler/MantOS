
[org 0xA000]
KERNEL_OFFSET equ 0xA200 ; Same when linking boot_stage2

    mov bx, MSG_STAGE2
    call print
    call print_nl

    call switch_to_pm ; disable interrupts, load GDT,  etc. Finally jumps to 'BEGIN_PM'
    jmp $ ; Never executed

%include "boot/print.asm"
%include "boot/print_hex.asm"
%include "boot/disk.asm"
%include "boot/gdt.asm"
%include "boot/32bit_print.asm"
%include "boot/switch_pm.asm"

[bits 32]
BEGIN_PM:
    mov ebx, MSG_PROT_MODE
    call print_string_pm
    call KERNEL_OFFSET ; Give control to the kernel
    jmp $ ; Stay here when the kernel returns control to us (if ever)


BOOT_DRIVE db 0 ; It is a good idea to store it in memory because 'dl' may get overwritten
MSG_STAGE2 db "Switched to Stage2", 0
MSG_PROT_MODE db "Switched to 32-bit Protected Mode", 0

; padding
times 510 - ($-$$) db 0
dw 0xaa55
