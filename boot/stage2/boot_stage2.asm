[org 0xA000]
%include "boot/stage2/layout.asm"
[bits 16]

jmp init

MSG_STARTED db "Stage 2 loaded",0

init:

    cli
    xor ax, ax
    mov ds, ax
    mov es, ax
    mov ss, ax
    mov fs, ax
    mov gs, ax
    mov sp, 0x9000
    sti
    cld
    call disk_check
    call a20_enable

    ; welcome to stage 2
    mov  bx, MSG_STARTED
    call print
    call print_nl


    ; get memory map
    jmp do_e820
after_memorymap:
    mov dx, 0xFEEA
    call print_hex
    call print_nl



    jmp stage2_load

stage2_load:
    xor ax, ax
    mov ds, ax
    mov es, ax
    xor eax, eax
    xor edx, edx
    call root_read_sector
    cmp word [0x8000+510], 0xaa55
    jne loader_error
    mov bx, 446
    mov cx, 4
stage2_partition:
    mov al, [0x8000+bx+4]
    cmp al, 0x0b
    je stage2_partition_found
    cmp al, 0x0c
    je stage2_partition_found
    add bx, 16
    loop stage2_partition
    jmp loader_error
stage2_partition_found:
    mov eax, [0x8000+bx+8]
    mov [loader_part], eax
    mov eax, [0x8000+bx+12]
    mov [loader_part_count], eax
    test eax, eax
    jz loader_error
    mov eax, [loader_part]
    xor edx, edx
    call root_read_sector
    cmp word [0x8000+510], 0xaa55
    jne loader_error
    cmp word [0x8000+11], 512
    jne loader_error
    cmp word [0x8000+19], 0
    jne loader_error
    cmp word [0x8000+22], 0
    jne loader_error
    mov al, [0x8000+13]
    test al, al
    jz loader_error
    mov [loader_spc], al
    mov ax, [0x8000+14]
    mov [loader_reserved], ax
    mov al, [0x8000+16]
    mov [loader_fats], al
    mov eax, [0x8000+36]
    test eax, eax
    jz loader_error
    mov [loader_fat_size], eax
    mov eax, [0x8000+32]
    test eax, eax
    jz loader_error
    mov [loader_total], eax
    mov eax, [0x8000+44]
    mov [loader_root], eax
    mov [loader_current], eax

    mov eax, [loader_fat_size]
    xor edx, edx
    movzx ecx, byte [loader_fats]
    mul ecx
    test edx, edx
    jnz loader_error
    jc loader_error
    movzx ecx, word [loader_reserved]
    add eax, ecx
    jc loader_error
    mov [loader_overhead], eax
    cmp eax, [loader_total]
    jae loader_error
    add eax, [loader_part]
    jc loader_error
    mov [loader_data], eax
    mov eax, [loader_part]
    add eax, [loader_part_count]
    jc loader_error
    mov [loader_part_end], eax
    mov eax, [loader_total]
    cmp eax, [loader_part_count]
    ja loader_error
    sub eax, [loader_overhead]
    movzx ecx, byte [loader_spc]
    xor edx, edx
    div ecx
    test eax, eax
    jz loader_error
    cmp eax, 0x0ffffff0
    jae loader_error
    mov [loader_clusters], eax

    mov si, loader_kernel_name
    mov [loader_name], si
    call root_find
    mov edx, KERNEL_FILE_LIMIT
    cmp [loader_size], edx
    ja loader_error
    mov edx, KERNEL_LOAD_ADDRESS
    call root_load_file
    jmp 0xB000

  %include "boot/stage1/print.asm"
  %include "boot/stage1/print_hex.asm"
  %include "boot/stage2/detect_memory.asm"
  %include "boot/stage2/root_loader.asm"
  %include "boot/stage1/disk.asm"
  %include "boot/stage2/a20.asm"
loader_kernel_name: db "KERNEL  SYS"
; padding
;times 510 - ($-$$) db 0
;dw 0xaa55
