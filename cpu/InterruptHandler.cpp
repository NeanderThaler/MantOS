#include <stdint.h>
#include "InterruptHandler.h"
#include "ports.h"
#include "../drivers/Screen.h"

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

/*void InterruptHandler::register_interrupt_handler(uint8_t n, registers_t handler) {
    interrupt_handlers[n] = handler;
}*/

void InterruptHandler::init(Screen* screen){
    InterruptHandler::instance = this;
    this->screen = screen;
}

void InterruptHandler::irq_handler(registers_t *r) {
    this->screen->printLine("interrupt");
    /* After every interrupt we need to send an EOI to the PICs
     * or they will not send another interrupt again */
    if (r->int_no >= 40) outb(0xA0, 0x20); /* slave */
    outb(0x20, 0x20); /* master */

    /* Handle the interrupt in a more modular way */
    if (handlers[r->int_no] != 0) {
        isr_t handler = this->handlers[r->int_no];
        handler(r);
    }
}

void InterruptHandler::irs_handler(registers_t *r) {
    this->screen->printLine("IRS");

    /* Handle the interrupt in a more modular way */
    if (handlers[r->int_no] != 0) {
        isr_t handler = this->handlers[r->int_no];
        handler(r);
    }
}

void InterruptHandler::irq_install() {
    /* Enable interruptions */
    asm volatile("sti");
    /* IRQ0: timer */
    //init_timer(50);
    /* IRQ1: keyboard */
    //init_keyboard();
}
