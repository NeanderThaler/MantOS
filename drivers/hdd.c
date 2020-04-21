#include "serialport.h"

void hdd_read(){
  write_serial("read");
}


void hdd_write(){
  write_serial("write");
}
