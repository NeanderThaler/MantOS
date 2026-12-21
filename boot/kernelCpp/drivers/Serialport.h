#ifndef SERIALPORT_H
#define SERIALPORT_H
#include <stdint.h>

/* Public serial port API */

class SerialPort{
  private:
    uint8_t is_transmit_empty();
    uint16_t port = 0x3f8;   /* COM1 */
  public:
    void init();
    void write(char* a);
    void write_byte(unsigned char byte);
    void write_word(uint16_t word);
    void write_dword(uint32_t dword);

};

#endif
