#ifndef InterruptHandler_H
#define InterruptHandler_H

#include <stdint.h>
#include "DescriptorTable.h"

typedef struct registers
{
   uint32_t ds;                  // Data segment selector
   uint32_t edi, esi, ebp, useless_value, ebx, edx, ecx, eax; // Pushed by pusha.
   uint32_t int_no, err_code;    // Interrupt number and error code (if applicable)
   uint32_t eip, cs, eflags, esp, ss; // Pushed by the processor automatically.
} registers_t;

typedef void (*isr_t)(registers_t*);

extern "C" void isr_handler(registers_t *r);
extern "C" void irq_handler(registers_t *r);

class InterruptHandler{
  private:
    isr_t handlers[256];
    Screen* screen;
    static InterruptHandler *instance;
    bool ignoreInterrupts = true;
  public:
    static InterruptHandler* getInstance();
    void init(Screen*);
    void register_interrupt_handler(uint8_t n, isr_t handler);
    void irq_handler(registers_t *r);
    void irs_handler(registers_t *r);
    void setIgnoreInterrupts(bool val);
};


#define IRQ0 32
#define IRQ1 33
#define IRQ2 34
#define IRQ3 35
#define IRQ4 36
#define IRQ5 37
#define IRQ6 38
#define IRQ7 39
#define IRQ8 40
#define IRQ9 41
#define IRQ10 42
#define IRQ11 43
#define IRQ12 44
#define IRQ13 45
#define IRQ14 46
#define IRQ15 47


#endif
