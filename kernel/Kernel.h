#ifndef KERNEL_H
#define KERNEL_H

#include "../drivers/Serialport.h"
#include "../drivers/Screen.h"
#include "../drivers/Disk.h"
#include "../cpu/DescriptorTable.h"
#include "../drivers/Keyboard.h"
#include "../cpu/InterruptHandler.h"
#include "../kernel/Timer.h"

const char Logo1[] = {' ',0xC9,0xCD,0xCD ,0xCD ,0xCD ,0xCD ,0xCD ,0xCD ,0xCD ,0xBB,0};
const char Logo2[] = {' ',0xBA,' ','M','a','n','t','O','S' , ' ',0xBA,0};
const char Logo3[] = {' ',0xC8,0xCD,0xCD ,0xCD ,0xCD ,0xCD,0xCD ,0xCD  ,0xCD ,0xBC,0};

class Kernel{
private:
    Keyboard keyboard;
    Screen screen;
    InterruptHandler interruptHandler;
    DescriptorTable desctable;
    SerialPort serialport;
    Timer timer;
    Disk disk;

    static Kernel *instance;
public:
    static Kernel* getInstance();
    Kernel();
    void init();

};

#endif