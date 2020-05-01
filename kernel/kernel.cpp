#include <stdint.h>
#include "../cpu/ports.h"
#include "../drivers/Serialport.h"
#include "../drivers/Screen.h"
#include "../drivers/Disk.h"
#include "../cpu/DescriptorTable.h"
#include "../drivers/Keyboard.h"
#include "../cpu/InterruptHandler.h"
#include "../kernel/Timer.h"


void main() {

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

    Timer timer = Timer();
    timer.init(&interruptHandler);
    interruptHandler.setIgnoreInterrupts(false);

    // GDT, interrupts, timer now sets

    Disk disk = Disk();
    Keyboard keyboard = Keyboard();


    screen.printLine("MantOS");
    screen.printLine("----------------");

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
