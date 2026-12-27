%include "boot/stage2/layout.asm"
[org KERNEL_LOAD_ADDRESS]

KERNEL_OFFSET equ PRE_KERNEL_ENTRY ; Same as .text.start in boot/kernelCpp/linker.ld

    mov bx, MSG_STAGE2
    call print
    call print_nl

    call switch_to_pm ; disable interrupts, load GDT,  etc. Finally jumps to 'BEGIN_PM'
    jmp $ ; Never executed

%include "boot/stage1/print.asm"
%include "boot/stage1/print_hex.asm"
%include "boot/stage2/gdt.asm"
%include "boot/stage2/32bit_print.asm"
%include "boot/stage2/switch_pm.asm"

[bits 32]
BEGIN_PM:
    mov ebx, MSG_PROT_MODE
    call print_string_pm
    call KERNEL_OFFSET ; Give control to the kernel
    jmp $ ; Stay here when the kernel returns control to us (if ever)


MSG_STAGE2 db "Booting Kernel", 0
MSG_PROT_MODE db "Switched to 32-bit Protected Mode", 0

; padding
times 510 - ($-$$) db 0
dw 0xaa55
