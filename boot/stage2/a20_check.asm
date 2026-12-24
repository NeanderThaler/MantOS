; Carry clear if A20 is on. With A20 off, FFFF:0610 is the same byte as 0000:0600.
; ES reaches the byte above 1 MiB; everything else goes through DS = 0.
a20_check:
    push es
    push bx
    cli
    xor ax, ax
    mov ds, ax
    not ax
    mov es, ax
    mov bl, [0x0600]
    mov bh, [es:0x0610]
    mov al, bl
    not al
    mov [0x0600], al
    out 0x80, al            ; gives a slow chipset time
    cmp [es:0x0610], bh     ; MOV below keeps the result
    mov [0x0600], bl
    jne .off
    pop bx
    pop es
    sti
    clc
    ret
.off:
    pop bx
    pop es
    sti
    stc
    ret
