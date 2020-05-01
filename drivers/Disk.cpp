#include <stdint.h>
#include "../cpu/ports.h"
#include "Serialport.h"
#include "Disk.h"

void Disk::init(uint8_t devno){
  this->devno = devno;

  if (devno>=4)
    return;

  uint8_t drive = devno%2;
  uint8_t channel = (devno>>1);
  uint16_t port = 0x1F0-(channel*0x80);


  uint8_t status = inb(port+7);
  outb(port+6,0xA0+drive*0x10); // master (0xA0) or slave (0xB0)
  outb(port+2,0x00);
  outb(port+3,0x00);
  outb(port+4,0x00);
  outb(port+5,0x00);
  // send command
  outb(port+7,0xEC);

  // 400ns delay, ready status at least five times, more if drive not ready (status&0x80)
  for (int i=0;i<5;i++  ){
    status = inb(port+7);
    if (status&0x80)
      i--;
  }

  // test for device
  this->info.reserved=0;
  this->info.type=0;
  for (int i=0;i<10;i++){
    status = inb(port+7);
    if (status&0x01){
      if ( (inb(port+4)==0x14) & (inb(port+5)==0xEB) )//ATAPI
        this->info.type=IDE_ATAPI;
      if ( (inb(port+4)==0x3C) & (inb(port+5)==0xC3) )//SATA
        this->info.type=IDE_SATA;
      if (this->info.type)
        this->info.reserved=1;
      break;
    }
    if (status&0x08){
      this->info.type=IDE_ATA; // ATA
      this->info.reserved=1;
      break;
    }
  }
  if (!this->info.reserved)
    return;

    uint16_t identify[256];
    for (int i=0;i<256;i++){
      identify[i] = inw(port);
    }

    this->info.capabilities = identify[83];
    this->info.udma1 = identify[88];
    this->info.udma2 = identify[93];


    if (identify[83]&0x400){
       //"UDMA supported"
    }



    this->info.channel   = channel;
    this->info.drive   = drive;


    int start=27;
    for (int i=start;i<47;i++){
      this->info.model[(i-start)*2] =  identify[i]>>8;
      this->info.model[(i-start)*2+1] = identify[i] & 0x00FF;
    }
    this->info.model[41]=0;

    this->info.size = (unsigned int)(identify[101]<<16 | identify[100]);
    if (identify[102] | identify[103]){
      this->info.reserved = 0;
    }

}


// reads one sector (512 byte) from HDD, stores result in sectordata
void Disk::read_sector(uint32_t sector, uint16_t *sectordata){
  // in 48bit IO mode
  uint8_t drive = devno%2;
  uint8_t channel = (devno>>1);
  uint16_t port = 0x1F0-(channel*0x80);

  uint8_t status;

  outb(port+6,0x40+drive*0x10); // master 0x40, slave 0x50

  for (int i=0;i<10;i++){
    status = inb(port+7);
  }


  outb(port+2,0x00); // sectorcount high byte
  outb(port+3,sector>>24 & 0xFF000000); // LBA4
  outb(port+4,0x00); // LBA5
  outb(port+5,0x00); // LBA6
  outb(port+2,0x01); // sectorcount low byte
  outb(port+3, sector & 0x000000FF); // LBA1
  outb(port+4, (sector & 0x0000FF00) >>8); // LBA2
  outb(port+5, (sector & 0x00FF0000) >>16); // LBA3

  // send read Command
  outb(port+7,0x24);

  // 400ns delay, ready status at least five times, more if drive not ready (status&0x80)
  for (int i=0;i<5;i++  ){
    status = inb(port+7);
    if (status&0x80){
      i--;
    }

  }

  for (int i=0;i<10;i++){
    status = inb(port+7);
  }
}


void Disk::read(uint32_t sector, uint8_t* buffer, uint32_t buffersize){
  // TODO: read multiple sectors
  this->read_sector(sector,(uint16_t*)buffer);
}

void Disk::write(){

}
