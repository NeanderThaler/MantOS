#include <stdint.h>
#include "../cpu/ports.h"
#include "../drivers/Serialport.h"
#include "../drivers/Screen.h"
#include "../drivers/Disk.h"
#include "../cpu/DescriptorTable.h"
#include "../drivers/Keyboard.h"
#include "../cpu/InterruptHandler.h"
#include "../kernel/Timer.h"
#include "Kernel.h"
#include "KernelShell.h"
#include "../libc/mini_printf.h"



extern "C" void kernel_main() {
    SerialPort().write_word(0xDDD0);
    Kernel kernel = Kernel();
    kernel.init();
}

Kernel* Kernel::instance = 0;
Kernel* Kernel::getInstance(){
    return Kernel::instance;
}

void Kernel::init(){
    Kernel::instance = this;


    // initialize Basic Stuff
    this->screen = Screen();
    this->screen.init();

    this->serialport = SerialPort();
    this->serialport.init();

    this->desctable = DescriptorTable();
    this->desctable.init(&screen);
    this->desctable.init_gdt();
    this->desctable.init_idt();

    this->interruptHandler = InterruptHandler();
    this->interruptHandler.init(&screen);
    // start listening to interrupts
    this->interruptHandler.setIgnoreInterrupts(false);

    this->timer = Timer();
    this->timer.init(&interruptHandler);


    // GDT, interrupts, timer now sets

    this->disk = Disk();
    this->keyboard = Keyboard();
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

    while (true);
}
