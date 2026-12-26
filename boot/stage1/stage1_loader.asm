[org 0xc000]
[bits 16]
entry:
    cli
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov fs, ax
    mov gs, ax
    mov ss, ax
    mov sp, 0xcf00
    cld
    mov eax, [0xb000]
    mov [part], eax
    mov eax, [0xb004]
    mov [part_count], eax
    sti
    call disk_check
    mov eax, [part]
    call read_sector
    cmp word [0x8000+11], 512
    jne fatal_fat
    movzx eax, byte [0x8000+13]
    test eax, eax
    jz fatal_fat
    mov [spc], eax
    movzx eax, word [0x8000+14]
    test eax, eax
    jz fatal_fat
    mov [reserved], eax
    movzx eax, byte [0x8000+16]
    test eax, eax
    jz fatal_fat
    mov [fats], eax
    mov eax, [0x8000+36]
    test eax, eax
    jz fatal_fat
    mov [fat_size], eax
    mov eax, [0x8000+32]
    test eax, eax
    jz fatal_fat
    mov [total], eax
    cmp eax, [part_count]
    ja fatal_fat
    mov eax, [fat_size]
    xor edx, edx
    mul dword [fats]
    test edx, edx
    jnz fatal_fat
    add eax, [reserved]
    jc fatal_fat
    mov [overhead], eax
    cmp eax, [total]
    jae fatal_fat
    add eax, [part]
    jc fatal_fat
    mov [data_start], eax
    mov eax, [part]
    movzx edx, word [reserved]
    add eax, edx
    jc fatal_fat
    mov [fat_start], eax
    mov eax, [total]
    sub eax, [overhead]
    xor edx, edx
    div dword [spc]
    test eax, eax
    jz fatal_fat
    cmp eax, 0x0ffffff0
    jae fatal_fat
    mov [clusters], eax
    add eax, 2
    jc fatal_fat
    shl eax, 2
    jc fatal_fat
    mov ecx, [fat_size]
    shl ecx, 9
    jc fatal_fat
    cmp eax, ecx
    ja fatal_fat
    mov eax, [0x8000+44]
    mov [current], eax
    mov byte [mode], 0
    mov dword [steps], 0
cluster:
    mov eax, [steps]
    cmp eax, [clusters]
    jae fatal_fat
    mov word [index], 0
sector:
    mov eax, [current]
    cmp eax, 2
    jb fatal_fat
    cmp eax, 0x0ffffff0
    jae fatal_fat
    mov ecx, [clusters]
    inc ecx
    cmp eax, ecx
    ja fatal_fat
    sub eax, 2
    xor edx, edx
    mul dword [spc]
    test edx, edx
    jnz fatal_fat
    movzx ecx, word [index]
    add eax, ecx
    jc fatal_fat
    add eax, [data_start]
    jc fatal_fat
    call read_sector
    cmp byte [mode], 0
    jne copy_data
    mov bx, 0x8000
    mov cx, 16
entry_loop:
    mov al, [bx]
    test al, al
    jz fatal_fat
    cmp al, 0xe5
    je next_entry
    cmp byte [bx+11], 0x0f
    je next_entry
    mov si, bx
    mov di, boot_name
    push cx
    mov cx, 11
    cld
    repe cmpsb
    pop cx
    je found
next_entry:
    add bx, 32
    loop entry_loop
    jmp next_sector
found:
    movzx eax, word [bx+26]
    movzx edx, word [bx+20]
    shl edx, 16
    or eax, edx
    mov [current], eax
    mov eax, [bx+28]
    test eax, eax
    jz fatal_fat
    cmp eax, 4096
    ja fatal_fat
    mov [remaining], eax
    mov dword [dest], 0xa000
    mov byte [mode], 1
    mov dword [steps], 0
    jmp cluster
copy_data:
    mov eax, [remaining]
    cmp eax, 512
    jbe have_amount
    mov eax, 512
have_amount:
    mov [amount], ax
    mov edi, [dest]
    mov ebx, edi
    shr edi, 4
    mov es, di
    and ebx, 15
    mov di, bx
    mov si, 0x8000
    xor eax, eax
    mov ds, ax
    movzx ecx, word [amount]
    rep movsb
    movzx ecx, word [amount]
    add [dest], cx
    sub [remaining], cx
    jnz next_sector
    jmp next_cluster
next_sector:
    inc word [index]
    movzx ecx, word [index]
    cmp ecx, [spc]
    jb sector
next_cluster:
    mov eax, [current]
    shl eax, 2
    mov ebx, eax
    shr ebx, 9
    add ebx, [fat_start]
    jc fatal_fat
    mov eax, ebx
    call read_sector
    mov eax, [current]
    shl eax, 2
    and eax, 511
    mov bx, ax
    mov eax, [0x8000+bx]
    and eax, 0x0fffffff
    mov edx, eax
    cmp eax, [current]
    je fatal_fat
    cmp eax, 0x0ffffff8
    jae chain_end
    cmp eax, 2
    jb fatal_fat
    cmp eax, 0x0ffffff0
    jae fatal_fat
    cmp byte [mode], 1
    jne accept_next
    cmp dword [remaining], 0
    jne accept_next
    jmp fatal_fat
accept_next:
    mov ecx, [clusters]
    inc ecx
    cmp eax, ecx
    ja fatal_fat
    mov [current], eax
    inc dword [steps]
    jmp cluster
chain_end:
    cmp byte [mode], 1
    jne fatal_fat
    cmp dword [remaining], 0
    jne fatal_fat
    xor ax, ax
    mov es, ax
    jmp 0:0xa000

fatal_fat:
    mov si, msg_fat
    jmp print_halt
read_sector:
    mov [packet+8], eax
    mov dword [packet+12], 0
    mov byte [packet+2], 1
    mov word [packet+4], 0x8000
    mov word [packet+6], 0
    xor edx, edx
    call disk_read_lba
    ret

part: dd 0
part_count: dd 0
boot_name: db "BOOT2   SYS"
spc: dd 0
reserved: dd 0
fats: dd 0
fat_size: dd 0
fat_start: dd 0
overhead: dd 0
data_start: dd 0
total: dd 0
clusters: dd 0
current: dd 0
remaining: dd 0
dest: dd 0
steps: dd 0
index: dw 0
amount: dw 0
mode: db 0
msg_fat: db "stage 1 FAT32 error", 0
%include "boot/stage1/disk.asm"
packet:
    db 0x10, 0
    dw 1, 0x8000, 0
    dq 0
retries: db 0
times 4096 - ($ - $$) db 0
