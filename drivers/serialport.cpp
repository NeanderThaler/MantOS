#include "../cpu/ports.h"
#include "serialport.h"




void SerialPort::init() {
   outb(this->port + 1, 0x00);    // Disable all interrupts
   outb(this->port + 3, 0x80);    // Enable DLAB (set baud rate divisor)
   outb(this->port + 0, 0x03);    // Set divisor to 3 (lo byte) 38400 baud
   outb(this->port + 1, 0x00);    //                  (hi byte)
   outb(this->port + 3, 0x03);    // 8 bits, no parity, one stop bit
   outb(this->port + 2, 0xC7);    // Enable FIFO, clear them, with 14-byte threshold
   outb(this->port + 4, 0x0B);    // IRQs enabled, RTS/DSR set
}

uint8_t SerialPort::is_transmit_empty() {
   return inb(this->port + 5) & 0x20;
}

void SerialPort::write(char* str) {
   while (this->is_transmit_empty() == 0);

   int i = 0;
   while (str[i] != 0) {
        outb(this->port,str[i++]);
   }
   outb(this->port,'\n');

}

void SerialPort::write_byte(unsigned char byte) {
  while (this->is_transmit_empty() == 0);
  outb(this->port,byte);
}

void SerialPort::write_word(uint16_t word) {
  while (this->is_transmit_empty() == 0);
  outb(this->port,word&0x00FF);
  outb(this->port,word>>8);
}

void SerialPort::write_dword(uint32_t dword) {
  while (this->is_transmit_empty() == 0);
  outb(this->port,dword&0x00FF);
  outb(this->port,dword>>8);
  outb(this->port,dword>>16);
  outb(this->port,dword>>24);
}
