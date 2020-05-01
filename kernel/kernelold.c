#include "../cpu/isr.h"
#include "../drivers/screen.h"
#include "kernelold.h"
#include "../libc/string.h"
#include "../libc/mem.h"
#include "../drivers/serialport.h"
#include "../drivers/hdd.h"
#include "../libc/mini_printf.h"
#include <stdint.h>

void kernel_main() {

    clear_screen();

    isr_install();
    irq_install();

    init_serial();
    init_timer();


    //ide_initialize(0x1F0, 0x3F4, 0x170, 0x374, 0x000);


    kprint("MantOS\n");


    hdd_read();

    kprint("> ");

}

void user_input(char *input) {
  if (strcmp(input, "END") == 0) {
      kprint("Stopping the CPU. Bye!\n");
      asm volatile("hlt");
  } else if (strcmp(input, "READ") == 0) {
      kprint("Reading from disk\n");
      hdd_read();
      hdd_write();
  } else if (strcmp(input, "PAGE") == 0) {
        /* Lesson 22: Code to test kmalloc, the rest is unchanged */
        uint32_t phys_addr;
        uint32_t page = kmalloc(1000, 1, &phys_addr);
        char page_str[16] = "";
        hex_to_ascii(page, page_str);
        char phys_str[16] = "";
        hex_to_ascii(phys_addr, phys_str);
        kprint("Page: ");
        kprint(page_str);
        kprint(", physical address: ");
        kprint(phys_str);
        kprint("\n");
    } else {
        kprint("unknown Command");
    }
    kprint("\n> ");
}
