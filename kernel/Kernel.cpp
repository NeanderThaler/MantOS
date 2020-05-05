#include <stdint.h>
#include <stddef.h>
#include "../cpu/ports.h"
#include "../drivers/Serialport.h"
#include "../drivers/Screen.h"
#include "../drivers/Disk.h"
#include "../cpu/DescriptorTable.h"
#include "../drivers/Keyboard.h"
#include "../cpu/InterruptHandler.h"
#include "../kernel/Timer.h"
#include "Kernel.h"
#include "../libc/mem.h"
#include "KernelShell.h"
#include "../libc/mini_printf.h"
#include "MemoryManager.h"



extern "C" void kernel_main() {
    SerialPort().write_word(0xDDD0);
    MemoryManager memman = MemoryManager();
    memman.init();
    Kernel* kernel = new Kernel();
}

Kernel* Kernel::instance = 0;
Kernel* Kernel::getInstance(){
    return Kernel::instance;
}

Kernel::Kernel(){
    Kernel::instance = this;
    this->init();
}

void Kernel::init(){

    // initialize Basic Stuff
    this->screen.init();
    this->serialport.init();
    this->desctable.init(&screen);
    this->desctable.init_gdt();
    this->desctable.init_idt();
    this->interruptHandler.init(&screen);
    // start listening to interrupts
    this->interruptHandler.setIgnoreInterrupts(false);

    this->timer.init(&interruptHandler);


    // GDT, interrupts, timer now sets

    this->keyboard.init(&interruptHandler);


    // print Logo
    this->screen.printNewLine("");
    this->screen.printNewLine(Logo1);
    this->screen.printNewLine(Logo2);
    this->screen.printNewLine(Logo3);
    this->screen.printNewLine("");

    this->screen.printNewLine("initialising Serial Port");
    this->serialport.init();


    uint8_t *readbyteP;
    readbyteP = (uint8_t*) 0x9002;
    uint8_t STARTDEVICE = *readbyteP;


    if (STARTDEVICE>=0x80 && STARTDEVICE<=0x83){
        screen.printNewLine("boot device hooked");

        uint8_t buffer[512];
        disk.init(0);
        disk.read(0x200,buffer,sizeof buffer);
        //for (int i=0;i<512;i++)
            //serialport.write_byte(buffer[i]);
    }else{
        screen.printNewLine("cannot find boot device");
    }


    asm volatile ("int $0x3");
    asm volatile ("int $0x4");


    KernelShell ks = KernelShell();
    ks.init();
    this->keyboard.setKeyHandler(&ks);
    ks.executeCommand("meminfo");

    while (true);
}


void *operator new(size_t size)
{
    return calloc(size);
}

void *operator new[](size_t size)
{
    return calloc(size);
}

void operator delete(void *p)
{
    free(p);
}

void operator delete[](void *p)
{
    free(p);
}

