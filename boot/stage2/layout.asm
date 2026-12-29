; Shared PC boot layout. The linker script uses the same addresses.
%define KERNEL_LOAD_ADDRESS 0xB000
%define KERNEL_IMAGE_END 0x60000
%define KERNEL_FILE_LIMIT (KERNEL_IMAGE_END - KERNEL_LOAD_ADDRESS)
%define PRE_KERNEL_ENTRY 0xB200
%define PAGE_TABLES_START 0x70000

%if KERNEL_LOAD_ADDRESS + KERNEL_FILE_LIMIT != KERNEL_IMAGE_END
%error "KERNEL.SYS must end before the BIOS video buffer"
%endif
%if KERNEL_IMAGE_END >= PAGE_TABLES_START
%error "The BIOS video buffer must stay below the initial page tables"
%endif
