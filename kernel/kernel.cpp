#include <stdint.h>
#include "../cpu/ports.h"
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

extern "C" void kernel_main() {

    // initialize Basic Stuff
    Screen screen = Screen();
    screen.init();
    SerialPort serialport = SerialPort();
    DescriptorTable desctable = DescriptorTable();
    desctable.init(&screen);
    desctable.init_gdt();
    desctable.init_idt();
    InterruptHandler interruptHandler = InterruptHandler();
    interruptHandler.init(&screen);

    // start listening to interrupts
    interruptHandler.setIgnoreInterrupts(false);

    Timer timer = Timer();
    timer.init(&interruptHandler);


    // GDT, interrupts, timer now sets

    Disk disk = Disk();
    Keyboard keyboard = Keyboard();
    keyboard.init(&interruptHandler);


    // print Logo
    screen.printLine("");
    screen.printLine(Logo1);
    screen.printLine(Logo2);
    screen.printLine(Logo3);
    screen.printLine("");

    screen.printLine("initialising Serial Port");
    serialport.init();


    uint8_t *readbyteP;
    readbyteP = (uint8_t*) 0x9002;
    uint8_t STARTDEVICE = *readbyteP;


    if (STARTDEVICE>=0x80 && STARTDEVICE<=0x83){
      screen.printLine("boot device hooked");

      uint8_t buffer[512];
      disk.init(0);
      disk.read(0x200,buffer,sizeof buffer);
      for (int i=0;i<512;i++)
        serialport.write_byte(buffer[i]);
    }else{
      screen.printLine("cannot find boot device");
    }




    asm volatile ("int $0x3");
    asm volatile ("int $0x4");


    screen.printLine("end");
    while (true);

}
