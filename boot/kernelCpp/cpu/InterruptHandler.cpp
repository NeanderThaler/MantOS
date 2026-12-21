#include <stdint.h>
#include "InterruptHandler.h"
#include "ports.h"
#include "../drivers/Screen.h"
#include "../libc/mini_printf.h"

void isr_handler(registers_t *r) {
    InterruptHandler* handler = InterruptHandler::getInstance();
    handler->irs_handler(r);
}

void irq_handler(registers_t *r) {
    InterruptHandler* handler = InterruptHandler::getInstance();
    handler->irq_handler(r);
}


InterruptHandler* InterruptHandler::instance = 0;
InterruptHandler* InterruptHandler::getInstance(){
  return instance;
}

void InterruptHandler::register_interrupt_handler(uint8_t n, isr_t handler) {
    this->handlers[n] = handler;
}

void InterruptHandler::init(Screen* screen){
    asm volatile("sti");
    InterruptHandler::instance = this;
    this->screen = screen;
}

void InterruptHandler::irq_handler(registers_t *r) {
    /* After every interrupt we need to send an EOI to the PICs
     * or they will not send another interrupt again */
    if (r->int_no >= 40) outb(0xA0, 0x20); /* slave */
    outb(0x20, 0x20); /* master */

    if (this->ignoreInterrupts)
        return;

    if (handlers[r->int_no] != 0) {
        isr_t handler = this->handlers[r->int_no];
        handler(r);
    }else{
        char textbuf[80];
        mini_snprintf(textbuf, sizeof textbuf, "unhandled irs(IRQ) %u err: %u",r->int_no,r->err_code);
        this->screen->printNewLine(textbuf);
    }
}

void InterruptHandler::setIgnoreInterrupts(bool val){
  this->ignoreInterrupts = val;
}

void InterruptHandler::irs_handler(registers_t *r) {
    if (this->ignoreInterrupts)
      return;
    if (handlers[r->int_no] != 0) {
        isr_t handler = this->handlers[r->int_no];
        handler(r);
    }else{
        char textbuf[80];
        mini_snprintf(textbuf, sizeof textbuf, "unhandled interrupt %u err: %u",r->int_no,r->err_code);
        this->screen->printNewLine(textbuf);
    }
}
