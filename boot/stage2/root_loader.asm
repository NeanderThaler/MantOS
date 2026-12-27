; The pre-kernel's page tables start here (Loader64.cpp). Loaded files must end
; below the BIOS video buffer; page tables remain a separate later boundary.
%ifndef PAGE_TABLES_START
%define PAGE_TABLES_START 0x70000
%endif
%ifndef KERNEL_IMAGE_END
%define KERNEL_IMAGE_END 0x60000
%endif

; Load the root file named in SI (11 bytes) to a linear address in EDX.
; DS must be zero. The file size and chain are checked before entry.
root_read_sector:
    push eax
    push ebx
    push ecx
    push edx
    push esi
    push edi
    push ebp
    push es
    push ds
    mov [loader_lba], eax
    mov [loader_lba+4], edx
    mov word [loader_packet+2], 1
    mov word [loader_packet+4], 0x8000
    mov word [loader_packet+6], 0
    mov eax, [loader_lba]
    mov edx, [loader_lba+4]
    call disk_read_lba
    pop ds
    pop es
    pop ebp
    pop edi
    pop esi
    pop edx
    pop ecx
    pop ebx
    pop eax
    ret

root_find:
    mov dword [loader_steps], 0
    mov word [loader_index], 0
root_dir_cluster:
    mov eax, [loader_steps]
    cmp eax, [loader_clusters]
    jae loader_error
    call root_cluster_lba
    mov eax, [loader_lba]
    call root_read_sector
    mov bx, 0x8000
    mov cx, 16
root_dir_entry:
    mov al, [bx]
    test al, al
    jz loader_error
    cmp al, 0xe5
    je root_dir_next
    cmp byte [bx+11], 0x0f
    je root_dir_next
    mov si, bx
    mov di, [loader_name]
    push cx
    mov cx, 11
    cld
    repe cmpsb
    pop cx
    je root_found
root_dir_next:
    add bx, 32
    loop root_dir_entry
    mov ax, [loader_index]
    inc ax
    mov [loader_index], ax
    movzx ecx, byte [loader_spc]
    cmp ax, cx
    jb root_dir_cluster
    call root_next_cluster
    jc loader_error
    inc dword [loader_steps]
    jmp root_dir_cluster
root_found:
    movzx eax, word [bx+26]
    movzx edx, word [bx+20]
    shl edx, 16
    or eax, edx
    cmp eax, 2
    jb loader_error
    mov [loader_current], eax
    mov eax, [bx+28]
    test eax, eax
    jz loader_error
    mov [loader_size], eax
    ret

root_next_cluster:
    mov eax, [loader_current]
    mov ecx, eax
    shr ecx, 7
    cmp ecx, [loader_fat_size]
    jae loader_error
    mov edx, [loader_part]
    movzx ebx, word [loader_reserved]
    add edx, ebx
    jc loader_error
    add edx, ecx
    jc loader_error
    cmp edx, [loader_part_end]
    jae loader_error
    mov [loader_lba], edx
    mov eax, edx
    xor edx, edx
    call root_read_sector
    mov eax, [loader_current]
    shl eax, 2
    and eax, 511
    mov bx, 0x8000
    add bx, ax
    mov eax, [bx]
    and eax, 0x0fffffff
    cmp eax, 0x0ffffff8
    jae root_chain_end
    cmp eax, 0x0ffffff0
    jae loader_error
    cmp eax, 2
    jb loader_error
    mov ecx, [loader_clusters]
    inc ecx
    cmp eax, ecx
    ja loader_error
    mov [loader_current], eax
    mov word [loader_index], 0
    clc
    ret
root_chain_end:
    stc
    ret

root_cluster_lba:
    mov eax, [loader_current]
    mov ecx, [loader_clusters]
    inc ecx
    cmp eax, ecx
    ja loader_error
    cmp eax, 2
    jb loader_error
    cmp eax, 0x0ffffff0
    jae loader_error
    sub eax, 2
    movzx ecx, byte [loader_spc]
    xor edx, edx
    mul ecx
    test edx, edx
    jnz loader_error
    mov ecx, [loader_total]
    sub ecx, [loader_overhead]
    movzx edx, word [loader_index]
    add eax, edx
    jc loader_error
    cmp eax, ecx
    jae loader_error
    add eax, [loader_data]
    jc loader_error
    cmp eax, [loader_part_end]
    jae loader_error
    mov [loader_lba], eax
    xor edx, edx
    ret

root_load_file:
    mov [loader_dest], edx
    mov eax, edx
    add eax, [loader_size]
    jc loader_error
    cmp eax, KERNEL_IMAGE_END
    ja loader_error
    mov dword [loader_steps], 0
    mov dword [loader_done], 0
    mov word [loader_index], 0
root_file_cluster:
    mov eax, [loader_steps]
    cmp eax, [loader_clusters]
    jae loader_error
    mov eax, [loader_done]
    cmp eax, [loader_size]
    jae root_file_done
    call root_cluster_lba
    mov eax, [loader_lba]
    call root_read_sector
    mov eax, [loader_size]
    sub eax, [loader_done]
    cmp eax, 512
    jbe root_amount_ready
    mov eax, 512
root_amount_ready:
    mov [loader_amount], ax
    mov eax, [loader_dest]
    add eax, [loader_done]
    mov ebx, eax
    shr eax, 4
    mov es, ax
    and ebx, 15
    mov di, bx
    mov si, 0x8000
    push ds
    xor ax, ax
    mov ds, ax
    movzx ecx, word [loader_amount]
    cld
    rep movsb
    pop ds
    movzx eax, word [loader_amount]
    add [loader_done], eax
    mov eax, [loader_done]
    cmp eax, [loader_size]
    jae root_file_done
    mov ax, [loader_index]
    inc ax
    mov [loader_index], ax
    movzx ecx, byte [loader_spc]
    cmp ax, cx
    jb root_file_cluster
    call root_next_cluster
    jc loader_error
    inc dword [loader_steps]
    jmp root_file_cluster
root_file_done:
    call root_next_cluster
    jnc loader_error
    ret

loader_error:
    mov bx, loader_error_text
loader_print:
    mov al, [bx]
    test al, al
    jz loader_halt
    mov ah, 0x0e
    int 0x10
    inc bx
    jmp loader_print
loader_halt:
    jmp $

loader_name: dw 0
loader_part: dd 0
loader_part_count: dd 0
loader_part_end: dd 0
loader_spc: db 0
loader_reserved: dw 0
loader_fats: db 0
loader_fat_size: dd 0
loader_total: dd 0
loader_overhead: dd 0
loader_data: dd 0
loader_clusters: dd 0
loader_root: dd 0
loader_current: dd 0
loader_size: dd 0
loader_dest: dd 0
loader_done: dd 0
loader_steps: dd 0
loader_index: dw 0
loader_amount: dw 0
loader_lba: dq 0
loader_error_text: db "stage2 FAT32 error", 0
packet equ loader_packet
retries: db 0
loader_packet:
    db 0x10, 0
    dw 1
    dw 0
    dw 0
    dq 0
