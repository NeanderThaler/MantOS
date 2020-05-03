#include "Timer.h"
#include "../cpu/InterruptHandler.h"
#include "../cpu/ports.h"
#include "../drivers/Screen.h"
#include "../libc/function.h"


void timer_callback(registers_t* regs) {
  Timer::getInstance()->callback(regs);
}

Timer* Timer::instance = 0;
Timer* Timer::getInstance(){
  return Timer::instance;
}

void Timer::init(InterruptHandler* irh){
      Timer::instance = this;

      irh->register_interrupt_handler(IRQ0, (isr_t)&timer_callback);

      /* Get the PIT value: hardware clock at 1193180 Hz */
      uint32_t divisor = 1193180 / this->freq;
      uint8_t low  = (uint8_t)(divisor & 0xFF);
      uint8_t high = (uint8_t)( (divisor >> 8) & 0xFF);
      /* Send the command */
      outb(0x43, 0x36); /* Command port */
      outb(0x40, low);
      outb(0x40, high);

}


void Timer::callback(registers_t *regs) {
      tick++;
      UNUSED(regs);
      //Screen::getInstance()->printNewLine("timer");
  }

void Timer::sleep (uint32_t ms){
      uint32_t starttick = tick;

      while (tick<starttick+(ms*10)){
        if (tick<starttick)
          break;
      }
  }
