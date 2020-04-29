; load data from disk
; dh    number of sectors
; dl    which drive
; cl    which sector
; ES:BX where to store data

    SectorsPerTrack       dw 		0x0000
    SectorsPerHead        dw 		0x0000

    FAT32_SECTORSPERCLUSTER dw 0x00
    FAT32_PARTSTART dw 0x0000
    FAT32_RESERVEDSECTORS dw 0x0000
    FAT32_FATNUMS dw 0x00
    FAT32_FATSECTORS dw 0x0000
    FAT32_BYTEPERSECTOR dw 0x0000
    FAT32_DATASTART dw 0x0000

disk_init:
    mov ah, 0x08
    int 0x13
    add dh, 0x01
    mov [SectorsPerHead], dh
    and cl, 0x3f
    mov [SectorsPerTrack], cl

    ret

disk_load:

    pusha
    push dx
    push cx


    mov ah, 0x02   ; command to read
    mov al, 0x01   ; read 1 sectors
    mov ch, BYTE[HDD_TRACK];
    mov cl, BYTE[HDD_SECTOR];
    mov dl, 0x80; dl <- drive number. Our caller sets it as a parameter and gets it from BIOS
    ; (0 = floppy, 1 = floppy2, 0x80 = hdd, 0x81 = hdd2)
    mov dh, BYTE[HDD_HEAD] ; dh <- head number (0x0 .. 0xF)


    ; [es:bx] <- pointer to buffer where the data will be stored
    int 0x13


    jc disk_error ; if error (stored in the carry bit)

    pop cx
    pop dx
    cmp al, 0x01    ; BIOS also sets 'al' to the # of sectors read. Compare it.
    jne sectors_error
    popa
    ret

  ;*************************************************************************
  ; ax                              * Sectors per Track 0x3f   per head  0x0E               shoudl be
  ; absolute sector = (logical sector / sectors per track) + 1                 (0x21)  |
  ; absolute head   = (logical sector / sectors per track) MOD number of heads (0x04)  |
  ; absolute track  = logical sector / (sectors per track * number of heads)   (0x02)  |
  ;*************************************************************************
  ParseSector:
       xor     dx, dx                 ; clear dx
       div     WORD [SectorsPerTrack]              ; calculate
       inc     dl                                  ; adjust for sector 0
       mov     BYTE [HDD_SECTOR], dl
       xor     dx, dx
                      ; prepare dx:ax for operation
       div     WORD [SectorsPerHead]               ; calculate
       mov     BYTE [HDD_HEAD], dl

       mov     BYTE [HDD_TRACK], al

       ret
   ;*********

   HDD_SECTOR db 0x0000
   HDD_HEAD db 0x0000
   HDD_TRACK db 0x0000

disk_error:
;    mov bx, DISK_ERROR
;    call print
;    call print_nl
;    mov dh, ah ; ah = error code, dl = disk drive that dropped the error
;    call print_hex ; check out the code at http://stanislavs.org/helppc/int_13-1.html
    jmp $

sectors_error:
;    mov bx, SECTORS_ERROR
;    call print
  jmp $



;DISK_ERROR: db "E2", 0
;SECTORS_ERROR: db "E3", 0
