[org 0xA000]
[bits 16]

jmp init

MEMORY_START equ 0xB000
ISLASTSECTOR dw 0x0000
CURRPOINTER dw 0x0000
CURRSECTOR dw 0x0000;
CURRCLUSTER dw 0x0000;
TEMPVAR1 dw 0x0000
TEMPVAR2 dw 0x0000
BOOT_DRIVE db 0;  store which drive was used to boot
MSG_STARTED db "Stage 2 loaded",0

init:

    ; init stack
    mov bp, 0x9000 ; set stack; grows downwards
    mov sp, bp     ; set stack pointer

    ; welcome to stage 2
    mov  bx, MSG_STARTED
    call print
    call print_nl


    ; get memory map
    push es
    push di
    push bp
    push sp
    jmp do_e820
after_memorymap:
    mov dx, 0xFEEA
    call print_hex
    call print_nl
    pop sp
    pop bp
    pop di
    pop es



    jmp stage2_load

stage2_load:
    xor ax, ax
    mov ds, ax
    mov es, ax
    xor eax, eax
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
    call root_read_sector
    cmp word [0x8000+510], 0xaa55
    jne loader_error
    cmp word [0x8000+11], 512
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
    mov eax, [loader_total]
    sub eax, [loader_overhead]
    movzx ecx, byte [loader_spc]
    xor edx, edx
    div ecx
    test eax, eax
    jz loader_error
    mov [loader_clusters], eax

    mov si, loader_kernel_name
    mov [loader_name], si
    call root_find
    mov edx, 0xF5000
    cmp [loader_size], edx
    ja loader_error
    mov edx, 0xB000
    call root_load_file
    jmp 0xB000

    ; set up memory, to store data in es:bx
    mov ax, 0x00
    mov es, ax
    mov bx, MEMORY_START



    ; [0x9002] contains booted device
    mov dl, [0x9002]
    call disk_init


    mov ax, 0x0000  ; read sector 0
    call ParseSector
    call disk_load


    ; partition table start at 0x01be
    cmp BYTE[MEMORY_START+0x01be], 0x80   ; check if partition is bootable
    jne  error_nobootable


    mov ax, [MEMORY_START+0x01be+8]     ; get start of partition
    mov WORD[FAT32_PARTSTART], ax   ; save start sector
    call ParseSector
    call disk_load


    ; get Sectors per Cluster
    xor dx,dx
    mov dl, [MEMORY_START+0x000D]
    mov BYTE[FAT32_SECTORSPERCLUSTER], dl

    xor dx,dx
    mov dx, [MEMORY_START+0x000E]
    mov WORD[FAT32_RESERVEDSECTORS], dx

    xor dx,dx
    mov dl, [MEMORY_START+0x0010]
    mov BYTE[FAT32_FATNUMS], dl

    xor dx,dx
    mov dx, [MEMORY_START+0x000B]
    mov WORD[FAT32_BYTEPERSECTOR], dx

    xor dx,dx
    mov dx, [MEMORY_START+0x0024]
    mov WORD[FAT32_FATSECTORS], dx

    xor ax, ax
    add ax, [FAT32_FATSECTORS]
    mov cx, [FAT32_FATNUMS]
    mul cx
    add ax, [FAT32_PARTSTART]
    add ax, [FAT32_RESERVEDSECTORS]




    mov [CURRSECTOR],ax
    mov dx, ax

readSector:
    call ParseSector
    call disk_load


checkValidFile:

    cmp BYTE[bx], 0xe5
    je nextfile

    cmp BYTE[bx+0x0B], 0x0F
    je nextfile

    cmp BYTE[bx], 0x00
    je finished_error


    ; find KERNEL.SYS
    ; HEX: 4b 45 52 4e 45 4c 20 20 . 53 59 53

    cmp WORD[bx], 0x454b
    jne nextfile
    cmp WORD[bx+2], 0x4e52
    jne nextfile
    cmp WORD[bx+4], 0x4c45
    jne nextfile
    cmp WORD[bx+6], 0x2020
    jne nextfile
    cmp WORD[bx+8], 0x5953
    jne nextfile
    cmp BYTE[bx+10], 0x53
    jne nextfile

    jmp file_found


nextfile:
    add bx, 0x20
    cmp bx, 0x200
    jl checkValidFile
    add ax, 1
    jmp readSector



file_found:
    xor ax,ax
    mov ax, WORD[BX+26]
    mov [CURRCLUSTER], ax

    mov WORD[CURRPOINTER], MEMORY_START

load_cluster:
    mov dx, [CURRCLUSTER]
    mov ax, [CURRCLUSTER]
    call print_hex
    call print_nl

    sub ax,2
    mul WORD[FAT32_SECTORSPERCLUSTER]
    add ax, [CURRSECTOR]
    mov [CURRSECTOR], ax


    mov ecx, [FAT32_SECTORSPERCLUSTER] ; loop over all sectors for one cluster

loop_start:
    mov bx, [CURRPOINTER]

    call ParseSector
    call disk_load

    mov dx, [bx]
    call print_hex

    add bx, 0x200
    mov [CURRPOINTER], bx
    mov ax, [CURRSECTOR]
    add ax, 1
    mov [CURRSECTOR], ax

    loop loop_start  ; loop from mov ecx, [FAT32_SECTORSPERCLUSTER]

    mov dx, [ISLASTSECTOR]
    cmp dx, 0x0001
    je finished_reading


check_more_cluster:      ; check if more clusters for that file
    call print_nl
    xor dx, dx
    xor ax, ax
    mov cx, 0x0080
    add ax, WORD[CURRCLUSTER]
    div cx  ; result is in a

    add ax, WORD[FAT32_PARTSTART]
    add ax, WORD[FAT32_RESERVEDSECTORS]
    mov [TEMPVAR1], dx ; remainder (byte offset)

    mov dx, ax
    mov bx, 0xAB00
    call ParseSector
    call disk_load
    mov ax, WORD[TEMPVAR1]
    mov cx, 0x04
    mul cx
    add bx, ax
    ;add ax, [TEMPVAR2]

    mov dx, WORD[bx+4]
    call print_hex
    mov dx, WORD[bx+6]
    call print_hex


    cmp dx, 0x0fff
    je found_last_cluster

continuecluster:
    mov ax, [bx]
    mov [CURRCLUSTER], ax


    xor ax, ax
    add ax, [FAT32_FATSECTORS]
    mov cx, [FAT32_FATNUMS]
    mul cx
    add ax, [FAT32_PARTSTART]
    add ax, [FAT32_RESERVEDSECTORS]
    mov WORD[CURRSECTOR], ax

    xor dx,dx
    jmp load_cluster


finished_reading:
    call print_nl
    mov dx, 0xFEEF
    call print_hex
    call print_nl
    jmp MEMORY_START;


finished_error:
    mov dx, 0xEEE1
    call print_hex
    jmp $ ;

found_last_cluster:
    mov WORD[ISLASTSECTOR], 0x0001
    jmp continuecluster

  %include "boot/stage1/print_hex.asm"
  %include "boot/stage1/print.asm"
  %include "boot/stage2/detect_memory.asm"
  %include "boot/stage2/root_loader.asm"
loader_kernel_name: db "KERNEL  SYS"
  %include "boot/stage1/disk.asm"



error_nobootable:
    mov dx, 0xEEE3
    call print_hex
    jmp $

; padding
;times 510 - ($-$$) db 0
;dw 0xaa55
