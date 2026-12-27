global _start;
section .text.start exec
[bits 32]

extern __bss_start
extern __bss_end
extern kernel_main
extern boot_layout_usable

_start:
    cli
    cld
    ; The loader's stack at 0x90000 stays below the E820 map at 0x94000.
    mov edi, __bss_start
    mov ecx, __bss_end
    sub ecx, edi
    xor eax, eax
    rep stosb
    call boot_layout_usable
    test al, al
    jz .kernel_main
    mov ax, 0x10
    mov ss, ax
    mov ebp, 0x03000000
    mov esp, ebp
.kernel_main:
    call kernel_main ; Calls the C function. The linker will know where it is placed in memory
    jmp $
