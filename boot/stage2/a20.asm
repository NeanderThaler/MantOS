; Return with A20 enabled, or show a message if no method works.
%ifndef TEST_A20_WAY
%define TEST_A20_WAY 0
%endif
a20_enable:
    xor ax, ax
    mov ds, ax
%ifdef TEST_A20_OFF         ; only for tools/qemu/pc_boot_qemu_test.py
    in al, 0x92
    and al, 0xfc
    out 0x92, al
%endif
    call a20_check
    jnc a20_success
%if TEST_A20_WAY = 1
    jmp a20_keyboard
%elif TEST_A20_WAY = 2
    jmp a20_port92
%elif TEST_A20_WAY = 3
    jmp a20_enable_error
%endif
a20_bios:
    mov ax, 0x2401
    int 0x15
    jc a20_keyboard
    call a20_check
    jnc a20_success
    xor ax, ax
    mov ds, ax
a20_keyboard:
    xor ax, ax
    mov ds, ax
    mov dx, 0x64
    call a20_wait_input
    jc a20_port92
    mov al, 0xad
    out dx, al
    mov dx, 0x64
    call a20_wait_input
    jc a20_port92
    mov al, 0xd0
    out dx, al
    mov dx, 0x64
    call a20_wait_output
    jc a20_port92
    mov dx, 0x60
    in al, dx
    or al, 2
    mov bl, al
    mov dx, 0x64
    call a20_wait_input
    jc a20_port92
    mov al, 0xd1
    out dx, al
    mov dx, 0x64
    call a20_wait_input
    jc a20_port92
    mov dx, 0x60
    mov al, bl
    out dx, al
    mov dx, 0x64
    call a20_wait_input
    jc a20_port92
    mov al, 0xae
    out dx, al
    call a20_check
    jnc a20_success
    jmp a20_port92
a20_success:
    ret
a20_port92:
    mov dx, 0x92
    in al, dx
    or al, 2
    and al, 0xfe            ; bit 0 would restart the PC
    out dx, al
    mov cx, 0xffff
.wait:
    call a20_check
    jnc a20_success
    loop .wait
a20_enable_error:
    xor ax, ax
    mov ds, ax
    mov bx, msg_a20
    jmp loader_print
a20_wait_input:
    mov cx, 0xffff
a20_wait_loop:
    in al, dx
    test al, 2
    jz a20_wait_ok
    loop a20_wait_loop
    stc
    ret
a20_wait_ok:
    clc
    ret
a20_wait_output:
    mov cx, 0xffff
a20_output_loop:
    in al, dx
    test al, 1
    jnz a20_output_ok
    loop a20_output_loop
    stc
    ret
a20_output_ok:
    clc
    ret

%include "boot/stage2/a20_check.asm"
msg_a20: db "A20 could not be enabled", 0
