#ifndef Timer_H
#define Timer_H

#include <stdint.h>
#include "../cpu/InterruptHandler.h"


class Timer{

  private:
    uint32_t tick = 0;
    const uint32_t freq = 10000; // tick every 0.1 ms
    static Timer* instance;
  public:
    static Timer* getInstance();
    void init(InterruptHandler*);
    void callback(registers_t* regs);
    void sleep(uint32_t ms);
};

#endif
