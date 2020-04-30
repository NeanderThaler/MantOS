#include <stdint.h>
#include "../cpu/ports.h"
#include "../drivers/serialport.h"
#include "../drivers/Screen.h"
#include "../drivers/Disk.h"


void main() {
    Screen screen = Screen();
    screen.printLine("MantOS");
    screen.printLine("----------------");



    screen.printLine("initialising Serial Port");
    SerialPort().init();


    uint8_t *readbyteP;
    readbyteP = (uint8_t*) 0x9002;
    uint8_t STARTDEVICE = *readbyteP;


    if (STARTDEVICE>=0x80 && STARTDEVICE<=0x83){
      screen.printLine("booting from HDD");
      Disk disk = Disk();
      uint8_t buffer[512];
      disk.init(0);
      disk.read(0x200,buffer,sizeof buffer);
      for (int i=0;i<512;i++)
        SerialPort().write_byte(buffer[i]);
    }else{
      screen.printLine("cannot boot from your boot device");
    }
}
