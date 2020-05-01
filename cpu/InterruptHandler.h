#ifndef InterruptHandler_H
#define InterruptHandler_H

#include <stdint.h>
#include "DescriptorTable.h"

typedef struct registers
{
   uint32_t ds;                  // Data segment selector
   uint32_t edi, esi, ebp, esp, ebx, edx, ecx, eax; // Pushed by pusha.
   uint32_t int_no, err_code;    // Interrupt number and error code (if applicable)
   uint32_t eip, cs, eflags, useresp, ss; // Pushed by the processor automatically.
} registers_t;

typedef void (*isr_t)(registers_t*);

extern "C" void isr_handler(registers_t *r);
extern "C" void irq_handler(registers_t *r);

class InterruptHandler{
  private:
    isr_t handlers[256];
    Screen* screen;
    static InterruptHandler *instance;
  public:
    static InterruptHandler* getInstance();
    void init(Screen*);
    void register_interrupt_handler(uint8_t n, idt_ptr_t handler);
    void irq_handler(registers_t *r);
    void irs_handler(registers_t *r);
    void irq_install();
};



#endif
