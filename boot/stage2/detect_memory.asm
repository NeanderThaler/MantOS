do_e820:
    xor ax, ax
    mov ds, ax
    mov ax, 0x9400
    mov es, ax
    mov word [es:0], 0
    mov word [e820_slot], 0
    mov dword [e820_next], 0
    mov dword [e820_calls], 0
.e820_loop:
    mov eax, [e820_calls]
    cmp eax, 256
    jae .finished
    inc dword [e820_calls]
    movzx eax, word [e820_slot]
    cmp eax, 128
    jae .finished
    imul eax, 24
    add eax, 4
    mov di, ax
    mov ax, 0x9400
    mov es, ax
    ; Enabled, for a BIOS which answers 24 bytes but leaves the last field.
    mov dword [es:di+20], 1
    mov eax, 0xe820
    mov ecx, 24
    mov edx, 0x534d4150
    mov ebx, [e820_next]
    int 0x15
    pushf
    push eax
    xor ax, ax
    mov ds, ax
    mov ax, 0x9400
    mov es, ax
    mov [e820_next], ebx
    mov [e820_length], cx
    pop eax
    mov [e820_result], eax
    popf
    jc .finished            ; the end of the list; this answer holds no entry
    mov eax, [e820_result]
    mov edx, 0x534d4150
    cmp eax, edx
    jne .finished
    movzx eax, word [e820_length]
    test eax, eax
    jz .next
    cmp eax, 20
    jb .next
    cmp eax, 24
    ja .next
    movzx eax, word [e820_slot]
    imul eax, 24
    add eax, 4
    mov di, ax
    mov eax, [es:di+8]
    or eax, [es:di+12]
    jz .next
    ; A disabled entry is not counted, so no reader of the map sees it.
    cmp word [e820_length], 24
    jne .enabled
    test byte [es:di+20], 1
    jz .next
.enabled:
    mov dword [es:di+20], 1
    movzx eax, word [es:0]
    inc ax
    mov [es:0], ax
    inc word [e820_slot]
.next:
    mov eax, [e820_next]
    test eax, eax
    jz .finished
    jmp .e820_loop
.finished:
    clc
    jmp after_memorymap

e820_next: dd 0
e820_result: dd 0
e820_length: dw 0
e820_slot: dw 0
e820_calls: dd 0
