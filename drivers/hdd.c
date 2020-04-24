#include "serialport.h"
#include "../cpu/ports.h"
#include "screen.h"
#include "../libc/mini_printf.h"
#include "hdd_partitions.h"


#define      ATA_MASTER      0x00
#define      ATA_SLAVE      0x01

#define      IDE_ATA         0x00
#define      IDE_SATA      0x01
#define      IDE_ATAPI      0x02

// Channels:
#define      ATA_PRIMARY      0x00
#define      ATA_SECONDARY      0x01
// Directions:
#define      ATA_READ      0x00
#define      ATA_WRITE      0x01


struct ide_device {
   uint8_t  reserved;    // 0 (Empty) or 1 (This Drive really exists).
   uint8_t  channel;     // 0 (Primary Channel) or 1 (Secondary Channel).
   uint8_t  drive;       // 0 (Master Drive) or 1 (Slave Drive).
   uint16_t type;        // 0: ATA, 1:SATA 2:ATAPI.
   uint16_t sign;       // Drive Signature
   uint16_t capabilities;// Features.
   uint16_t udma1;      // udma mode
   uint16_t udma2;      // cable information
   uint32_t   size;       // Size in Sectors.
   uint8_t  model[41];   // Model in string.
} ide_devices[4];

void _hdd_printDeviceInfo(unsigned char devno){
  if (ide_devices[devno].reserved==0)
    return;

  char textbuf[100];
  mini_snprintf(textbuf, sizeof textbuf, "device %u ",devno);
  kprint(textbuf);

  if (ide_devices[devno].type==IDE_ATA)
    kprint("ATA");
  if (ide_devices[devno].type==IDE_SATA)
    kprint("SATA");
  if (ide_devices[devno].type==IDE_ATAPI)
    kprint("ATAPI");

  mini_snprintf(textbuf, sizeof textbuf, "size: %u KB ",ide_devices[devno].size>>1);
  kprint(textbuf);
  mini_snprintf(textbuf, sizeof textbuf, "cap: %x %x %x",ide_devices[devno].capabilities,ide_devices[devno].udma1,ide_devices[devno].udma2);
  kprint(textbuf);

  kprint(ide_devices[devno].model);
  kprint("|\n");


}

void _hdd_initdevice(uint8_t devno){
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
  ide_devices[devno].reserved=0;
  ide_devices[devno].type=0;
  for (int i=0;i<10;i++){
    status = inb(port+7);
    if (status&0x01){
      if (inb(port+4)==0x14 & inb(port+5)==0xEB) //ATAPI
        ide_devices[devno].type=IDE_ATAPI;
      if (inb(port+4)==0x3C & inb(port+5)==0xC3) //SATA
        ide_devices[devno].type=IDE_SATA;
      if (ide_devices[devno].type)
        ide_devices[devno].reserved=1;
      break;
    }
    if (status&0x08){
      ide_devices[devno].type=IDE_ATA; // ATA
      ide_devices[devno].reserved=1;
      break;
    }
    sleep(1);
  }
  if (!ide_devices[devno].reserved)
    return;

    sleep(1);
    uint16_t identify[256];
    for (int i=0;i<256;i++){
      identify[i] = inw(port);
    }

    ide_devices[devno].capabilities = identify[83];
    ide_devices[devno].udma1 = identify[88];
    ide_devices[devno].udma2 = identify[93];


    if (identify[83]&0x400){
       kprint("UDMA supported");
    }



    ide_devices[devno].channel   = channel;
    ide_devices[devno].drive   = drive;


    int start=27;
    for (int i=start;i<47;i++){
      ide_devices[devno].model[(i-start)*2] =  identify[i]>>8;
      ide_devices[devno].model[(i-start)*2+1] = identify[i] & 0x00FF;
    }
    ide_devices[devno].model[41]=0;

    ide_devices[devno].size = (unsigned int)(identify[101]<<16 | identify[100]);
    if (identify[102] | identify[103]){
      kprint("disk too large");
      ide_devices[devno].reserved = 0;
    }


}

void hdd_partition_read(uint8_t devno){
  uint16_t firstsector[256];
  hdd_read_sector(devno,0,firstsector);

  struct partition partinfo={0,0,0,0,0,0};

  uint8_t partinfostart = 223;
  partinfo.bootable = firstsector[partinfostart];
  partinfo.chs_firstsec = (firstsector[partinfostart]>>8)<<16 | firstsector[partinfostart+1];
  partinfo.partitiontype = (firstsector[partinfostart+2]>>8);
  partinfo.chs_lastsec = (firstsector[partinfostart+2]>>8)<<16 | firstsector[partinfostart+3];
  partinfo.lba_firstsec = firstsector[partinfostart+4] | firstsector[partinfostart+5]<<16;
  partinfo.lba_numsec = firstsector[partinfostart+6] | firstsector[partinfostart+7]<<16;


  char buf[100];
  mini_snprintf(buf,sizeof buf,"bootable: %u firstsec: %u\n", partinfo.bootable, partinfo.chs_firstsec);
  write_serial(buf);
  mini_snprintf(buf,sizeof buf,"type: %u lastsec: %u\n", partinfo.partitiontype, partinfo.chs_lastsec);
  write_serial(buf);
  mini_snprintf(buf,sizeof buf,"LBA| firstsec: %u numsec: %u\n", partinfo.lba_firstsec, partinfo.lba_numsec);
  write_serial(buf);

  write_serial_word(firstsector[226]);
  write_serial_word(firstsector[227]);
  write_serial_word(firstsector[228]);
  write_serial_word(firstsector[229]);



  uint16_t partsec[256];
  hdd_read_sector(devno,partinfo.lba_firstsec,partsec);

}


// reads one sector (512 byte) from HDD, stores result in sectordata
void hdd_read_sector(uint8_t devno, uint32_t sector, uint16_t *sectordata){
  // in 48bit IO mode
  uint8_t drive = devno%2;
  uint8_t channel = (devno>>1);
  uint16_t port = 0x1F0-(channel*0x80);


  uint8_t status;

  outb(port+6,0x40+drive*0x10); // master 0x40, slave 0x50

  for (int i=0;i<10;i++){
    status = inb(port+7);
    write_serial_byte(status);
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
      kprint("waiting\n");
      i--;
    }

  }


  for (uint16_t i=0;i<256;i++){
    sectordata[i] = inw(port+0);
    write_serial_word(sectordata[i]);
  }
  for (int i=0;i<10;i++){
    status = inb(port+7);
    write_serial_byte(status);
  }

}

void hdd_read(){
  for (unsigned char i=0;i<4;i++){
    _hdd_initdevice(i);
    _hdd_printDeviceInfo(i);
  }
  hdd_partition_read(0);

}


void hdd_write(){
  write_serial("write");
}
