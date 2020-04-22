#ifndef SERIALPORT_H
#define SERIALPORT_H
#include <stdint.h>

/* Public serial port API */

void init_serial();
void write_serial(char* a);
void write_serial_byte(unsigned char byte);
void write_serial_word(uint16_t byte);

#endif
