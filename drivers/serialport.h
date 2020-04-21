#ifndef SERIALPORT_H
#define SERIALPORT_H
#include <stdint.h>

/* Public serial port API */

void init_serial();
void write_serial(char* a);

#endif
