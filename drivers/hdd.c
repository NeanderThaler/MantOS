#include "serialport.h"
#include "../cpu/ports.h"
#include "screen.h"
#include "../libc/mini_printf.h"

/*
#define insl(port, buf, nr) __asm__ ("cld;rep;insl\n\t"   ::"d"(port), "D"(buf), "c"(nr))
#define outsl(buf, nr, port) __asm__ ("cld;rep;outsl\n\t"   ::"d"(port), "S" (buf), "c" (nr))

#define    ATA_SR_BSY      0x80
#define    ATA_SR_DRDY      0x40
#define    ATA_SR_DF      0x20
#define    ATA_SR_DSC      0x10
#define    ATA_SR_DRQ      0x08
#define    ATA_SR_CORR      0x04
#define    ATA_SR_IDX      0x02
#define    ATA_SR_ERR      0x01

#define    ATA_ER_BBK      0x80
#define    ATA_ER_UNC      0x40
#define    ATA_ER_MC      0x20
#define    ATA_ER_IDNF      0x10
#define    ATA_ER_MCR      0x08
#define    ATA_ER_ABRT      0x04
#define    ATA_ER_TK0NF   0x02
#define    ATA_ER_AMNF      0x01

// ATA-Commands:
#define      ATA_CMD_READ_PIO         0x20
#define      ATA_CMD_READ_PIO_EXT      0x24
#define      ATA_CMD_READ_DMA         0xC8
#define      ATA_CMD_READ_DMA_EXT      0x25
#define      ATA_CMD_WRITE_PIO         0x30
#define      ATA_CMD_WRITE_PIO_EXT      0x34
#define      ATA_CMD_WRITE_DMA         0xCA
#define      ATA_CMD_WRITE_DMA_EXT      0x35
#define      ATA_CMD_CACHE_FLUSH      0xE7
#define      ATA_CMD_CACHE_FLUSH_EXT   0xEA
#define      ATA_CMD_PACKET            0xA0
#define       ATA_CMD_IDENTIFY_PACKET      0xA1
#define       ATA_CMD_IDENTIFY         0xEC

#define      ATAPI_CMD_READ      0xA8
#define      ATAPI_CMD_EJECT      0x1B

#define    ATA_IDENT_DEVICETYPE   0
#define    ATA_IDENT_CYLINDERS   2
#define    ATA_IDENT_HEADS      6
#define    ATA_IDENT_SECTORS      12
#define    ATA_IDENT_SERIAL   20
#define    ATA_IDENT_MODEL      54
#define    ATA_IDENT_CAPABILITIES   98
#define    ATA_IDENT_FIELDVALID   106
#define    ATA_IDENT_MAX_LBA   120
#define   ATA_IDENT_COMMANDSETS   164
#define    ATA_IDENT_MAX_LBA_EXT   200


// ATA-ATAPI Task-File:
#define      ATA_REG_DATA      0x00
#define      ATA_REG_ERROR      0x01
#define      ATA_REG_FEATURES   0x01
#define      ATA_REG_SECCOUNT0   0x02
#define      ATA_REG_LBA0      0x03
#define      ATA_REG_LBA1      0x04
#define      ATA_REG_LBA2      0x05
#define      ATA_REG_HDDEVSEL   0x06
#define      ATA_REG_COMMAND      0x07
#define      ATA_REG_STATUS      0x07
#define      ATA_REG_SECCOUNT1   0x08
#define      ATA_REG_LBA3      0x09
#define      ATA_REG_LBA4      0x0A
#define      ATA_REG_LBA5      0x0B
#define      ATA_REG_CONTROL      0x0C
#define      ATA_REG_ALTSTATUS   0x0C
#define      ATA_REG_DEVADDRESS   0x0D



struct channel {
   unsigned short base;  // I/O Base.
   unsigned short ctrl;  // Control Base
   unsigned short bmide; // Bus Master IDE
   unsigned char  nIEN;  // nIEN (No Interrupt);
} channels[2];

unsigned char ide_buf[2048] = {0};
unsigned static char ide_irq_invoked = 0;
unsigned static char atapi_packet[12] = {0xA8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0};

struct ide_device {
   unsigned char  reserved;    // 0 (Empty) or 1 (This Drive really exists).
   unsigned char  channel;     // 0 (Primary Channel) or 1 (Secondary Channel).
   unsigned char  drive;       // 0 (Master Drive) or 1 (Slave Drive).
   unsigned short type;        // 0: ATA, 1:ATAPI.
   unsigned short sign;       // Drive Signature
   unsigned short capabilities;// Features.
   unsigned int   commandsets; // Command Sets Supported.
   unsigned int   size;       // Size in Sectors.
   unsigned char  model[41];   // Model in string.
} ide_devices[4];


unsigned char ide_read(unsigned char channel, unsigned char reg) {
   unsigned char result;
   if   (reg > 0x07 && reg < 0x0C) ide_write(channel, ATA_REG_CONTROL, 0x80 | channels[channel].nIEN);
   if   (reg < 0x08) result = inb(channels[channel].base  + reg - 0x00);
   else if   (reg < 0x0C) result = inb(channels[channel].base  + reg - 0x06);
   else if   (reg < 0x0E) result = inb(channels[channel].ctrl  + reg - 0x0A);
   else if   (reg < 0x16) result = inb(channels[channel].bmide + reg - 0x0E);
   if   (reg > 0x07 && reg < 0x0C) ide_write(channel, ATA_REG_CONTROL, channels[channel].nIEN);
   return result;
}

void ide_write(unsigned char channel, unsigned char reg, unsigned char data) {
   if   (reg > 0x07 && reg < 0x0C) ide_write(channel, ATA_REG_CONTROL, 0x80 | channels[channel].nIEN);
   if   (reg < 0x08) outb(data, channels[channel].base  + reg - 0x00);
   else if   (reg < 0x0C) outb(data, channels[channel].base  + reg - 0x06);
   else if   (reg < 0x0E) outb(data, channels[channel].ctrl  + reg - 0x0A);
   else if   (reg < 0x16) outb(data, channels[channel].bmide + reg - 0x0E);
   if   (reg > 0x07 && reg < 0x0C) ide_write(channel, ATA_REG_CONTROL, channels[channel].nIEN);
}

void ide_read_buffer(unsigned char channel, unsigned char reg, unsigned int buffer, unsigned int quads) {
   if   (reg > 0x07 && reg < 0x0C) ide_write(channel, ATA_REG_CONTROL, 0x80 | channels[channel].nIEN);
   asm("pushw %es; movw %ds, %ax; movw %ax, %es");
   if   (reg < 0x08) insl(channels[channel].base  + reg - 0x00, buffer, quads);
   else if   (reg < 0x0C) insl(channels[channel].base  + reg - 0x06, buffer, quads);
   else if   (reg < 0x0E) insl(channels[channel].ctrl  + reg - 0x0A, buffer, quads);
   else if   (reg < 0x16) insl(channels[channel].bmide + reg - 0x0E, buffer, quads);
   asm("popw %es;");
   if   (reg > 0x07 && reg < 0x0C) ide_write(channel, ATA_REG_CONTROL, channels[channel].nIEN);
}

unsigned char ide_polling(unsigned char channel, unsigned int advanced_check) {

   // (I) Delay 400 nanosecond for BSY to be set:
   // -------------------------------------------------
   ide_read(channel, ATA_REG_ALTSTATUS); // Reading Alternate Status Port wastes 100ns.
   ide_read(channel, ATA_REG_ALTSTATUS); // Reading Alternate Status Port wastes 100ns.
   ide_read(channel, ATA_REG_ALTSTATUS); // Reading Alternate Status Port wastes 100ns.
   ide_read(channel, ATA_REG_ALTSTATUS); // Reading Alternate Status Port wastes 100ns.

   // (II) Wait for BSY to be cleared:
   // -------------------------------------------------
   while (ide_read(channel, ATA_REG_STATUS) & ATA_SR_BSY); // Wait for BSY to be zero.

   if (advanced_check) {

      unsigned char state = ide_read(channel, ATA_REG_STATUS); // Read Status Register.

      // (III) Check For Errors:
      // -------------------------------------------------
      if (state & ATA_SR_ERR) return 2; // Error.

      // (IV) Check If Device fault:
      // -------------------------------------------------
      if (state & ATA_SR_DF ) return 1; // Device Fault.

      // (V) Check DRQ:
      // -------------------------------------------------
      // BSY = 0; DF = 0; ERR = 0 so we should check for DRQ now.
      if (!(state & ATA_SR_DRQ)) return 3; // DRQ should be set

   }

   return 0; // No Error.

}

unsigned char ide_print_error(unsigned int drive, unsigned char err) {

   if (err == 0) return err;

   kprint(" IDE:");
   if (err == 1) {kprint("- Device Fault\n     "); err = 19;}
   else if (err == 2) {
        unsigned char st = ide_read(ide_devices[drive].channel, ATA_REG_ERROR);
        if (st & ATA_ER_AMNF)   {kprint("- No Address Mark Found\n     ");   err = 7;}
        if (st & ATA_ER_TK0NF)   {kprint("- No Media or Media Error\n     ");   err = 3;}
        if (st & ATA_ER_ABRT)   {kprint("- Command Aborted\n     ");      err = 20;}
        if (st & ATA_ER_MCR)   {kprint("- No Media or Media Error\n     ");   err = 3;}
        if (st & ATA_ER_IDNF)   {kprint("- ID mark not Found\n     ");      err = 21;}
        if (st & ATA_ER_MC)   {kprint("- No Media or Media Error\n     ");   err = 3;}
        if (st & ATA_ER_UNC)   {kprint("- Uncorrectable Data Error\n     ");   err = 22;}
        if (st & ATA_ER_BBK)   {kprint("- Bad Sectors\n     ");       err = 13;}
   } else  if (err == 3)           {kprint("- Reads Nothing\n     "); err = 23;}
     else  if (err == 4)  {kprint("- Write Protected\n     "); err = 8;}

     kprint("- [");
     if (ide_devices[drive].channel==0)
        kprint("Primary");
      else
        kprint("Secondary");
      kprint("  ");
      if (ide_devices[drive].drive==0)
           kprint("Master");
         else
           kprint("Slave");
    kprint("] ");
    kprint(ide_devices[drive].model);

   return err;
}

void ide_initialize(unsigned int BAR0, unsigned int BAR1, unsigned int BAR2, unsigned int BAR3,
unsigned int BAR4) {

   int i, j, k, count = 0;

   // 1- Detect I/O Ports which interface IDE Controller:
   channels[ATA_PRIMARY  ].base  = (BAR0 &= 0xFFFFFFFC) + 0x1F0*(!BAR0);
   channels[ATA_PRIMARY  ].ctrl  = (BAR1 &= 0xFFFFFFFC) + 0x3F4*(!BAR1);
   channels[ATA_SECONDARY].base  = (BAR2 &= 0xFFFFFFFC) + 0x170*(!BAR2);
   channels[ATA_SECONDARY].ctrl  = (BAR3 &= 0xFFFFFFFC) + 0x374*(!BAR3);
   channels[ATA_PRIMARY  ].bmide = (BAR4 &= 0xFFFFFFFC) + 0; // Bus Master IDE
   channels[ATA_SECONDARY].bmide = (BAR4 &= 0xFFFFFFFC) + 8; // Bus Master IDE

   channels[ATA_PRIMARY  ].nIEN = 0;
   channels[ATA_SECONDARY].nIEN = 0;


   // 2- Disable IRQs:
   ide_write(ATA_PRIMARY  , ATA_REG_CONTROL, 2);
   ide_write(ATA_SECONDARY, ATA_REG_CONTROL, 2);

   // 3- Detect ATA-ATAPI Devices:
  for (i = 0; i < 2; i++)
     for (j = 0; j < 2; j++) {

        unsigned char err = 0, type = IDE_ATA, status;
        ide_devices[count].reserved   = 0; // Assuming that no drive here.

        // (I) Select Drive:
        ide_write(i, ATA_REG_HDDEVSEL, 0xA0 | (j<<4)); // Select Drive.
        sleep(10); // Wait 1ms for drive select to work.

        // (II) Send ATA Identify Command:
        ide_write(i, ATA_REG_COMMAND, ATA_CMD_IDENTIFY);
        sleep(10); // This function should be implemented in your OS. which waits for 1 ms. it is based on System Timer Device Driver.

        // (III) Polling:
        if (!(ide_read(i, ATA_REG_STATUS))) continue; // If Status = 0, No Device.

        while(1) {
           status = ide_read(i, ATA_REG_STATUS);
           kprint("lopo");
           write_serial_byte(status);
           if ( (status & ATA_SR_ERR)) {err = 1; break;} // If Err, Device is not ATA.
           if (!(status & ATA_SR_BSY)) break; // Everything is right.
           sleep(10);
        }

        // (IV) Probe for ATAPI Devices:

        if (err) {
           unsigned char cl = ide_read(i,ATA_REG_LBA1);
           unsigned char ch = ide_read(i,ATA_REG_LBA2);

           if   (cl == 0x14 && ch ==0xEB) type = IDE_ATAPI;
           else if   (cl == 0x69 && ch ==0x96) type = IDE_ATAPI;
           else continue; // Unknown Type (And always not be a device).

           ide_write(i, ATA_REG_COMMAND, ATA_CMD_IDENTIFY_PACKET);
           sleep(1);
        }

        // (V) Read Identification Space of the Device:
        ide_read_buffer(i, ATA_REG_DATA, (unsigned int) ide_buf, 128);

        // (VI) Read Device Parameters:
        ide_devices[count].reserved   = 1;
        ide_devices[count].type      = type;
        ide_devices[count].channel   = i;
        ide_devices[count].drive   = j;
        ide_devices[count].sign      = ((unsigned short *) (ide_buf + ATA_IDENT_DEVICETYPE   ))[0];
        ide_devices[count].capabilities = ((unsigned short *) (ide_buf + ATA_IDENT_CAPABILITIES   ))[0];
        ide_devices[count].commandsets  = ((unsigned int   *) (ide_buf + ATA_IDENT_COMMANDSETS   ))[0];

        // (VII) Get Size:
        if (ide_devices[count].commandsets & (1<<26)){
           // Device uses 48-Bit Addressing:
           ide_devices[count].size   = ((unsigned int   *) (ide_buf + ATA_IDENT_MAX_LBA_EXT   ))[0];
           // Note that Quafios is 32-Bit Operating System, So last 2 Words are ignored.
        } else {
           // Device uses CHS or 28-bit Addressing:
           ide_devices[count].size   = ((unsigned int   *) (ide_buf + ATA_IDENT_MAX_LBA   ))[0];
           write_serial_byte(&ide_devices[count].size);
        }

        // (VIII) String indicates model of device (like Western Digital HDD and SONY DVD-RW...):
        for(k = ATA_IDENT_MODEL; k < (ATA_IDENT_MODEL+40); k+=2) {
           ide_devices[count].model[k - ATA_IDENT_MODEL] = ide_buf[k+1];
           ide_devices[count].model[(k+1) - ATA_IDENT_MODEL] = ide_buf[k];
          write_serial_byte(ide_buf[k+1]);
          write_serial_byte(ide_buf[k]);
      }
        ide_devices[count].model[40] = 0; // Terminate String.




        if (ide_devices[count].reserved == 1) {
           kprint(" Found Drive ");
           if (i==0)
             kprint("_0_");
             if (i==1)
               kprint("_1_");
           if (ide_devices[count].type == 0)
             kprint("ATA ");
           else
             kprint("ATAPI");
             kprint((const char*)ide_devices[count].model);
        count++;

      }
     }
}*/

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
   unsigned char  reserved;    // 0 (Empty) or 1 (This Drive really exists).
   unsigned char  channel;     // 0 (Primary Channel) or 1 (Secondary Channel).
   unsigned char  drive;       // 0 (Master Drive) or 1 (Slave Drive).
   unsigned short type;        // 0: ATA, 1:SATA 2:ATAPI.
   unsigned short sign;       // Drive Signature
   unsigned short capabilities;// Features.
   unsigned int   commandsets; // Command Sets Supported.
   unsigned int   size;       // Size in Sectors.
   unsigned char  model[41];   // Model in string.
} ide_devices[4];

void _hdd_printDeviceInfo(unsigned char devno){
  if (ide_devices[devno].reserved==0)
    return;

    write_serial_byte(ide_devices[devno].reserved);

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

  kprint(ide_devices[devno].model);
  kprint("|\n");


}

void _hdd_initdevice(unsigned char devno){
  if (devno>=4)
    return;

  unsigned char drive = devno%2;
  unsigned char channel = (devno>>1);
  uint16_t port = 0x1F0-(channel*0x80);


  unsigned char status = inb(port+7);
  outb(port+6,0xA0+drive*0x10); // master (0xA0) or slave (0xB0)
  outb(port+2,0x00);
  outb(port+3,0x00);
  outb(port+4,0x00);
  outb(port+5,0x00);
  outb(port+7,0xEC);

  // test for device
  ide_devices[devno].reserved=0;
  ide_devices[devno].type=0;
  for (int i=0;i<10;i++){
    status = inb(port+7);
    write_serial_byte(status);
    if (status&0x01){
      write_serial_word(inb(port+1));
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

    write_serial_byte(inb(port+4));
    write_serial_byte(inb(port+5));

    uint16_t identify[256];
    for (int i=0;i<256;i++){
      identify[i] = inw(port);
      write_serial_word(identify[i]);
    }

    ide_devices[devno].capabilities = identify[83];
    if (identify[83]&0x400){
       // supports 48 mode
    }



    ide_devices[devno].channel   = channel;
    ide_devices[devno].drive   = drive;

    write_serial_word(identify[100]);
    write_serial_word(identify[101]);
    write_serial_word(identify[102]);


    int start=27;
    for (int i=start;i<47;i++){
      write_serial_word(identify[i]);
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

void hdd_read(){
  for (unsigned char i=0;i<4;i++){
    _hdd_initdevice(i);
    _hdd_printDeviceInfo(i);
  }

  return;
  /*write_serial_word(identify[0]);
  write_serial_byte(0x45);
  write_serial_word(identify[60]);
  write_serial_word(identify[61]);
  write_serial_byte(0x45);
  write_serial_word(identify[83]); // suports LDA mode
  write_serial_byte(0x45);
  write_serial_word(identify[88]); // UDMA
  write_serial_byte(0x45);
  write_serial_word(identify[100]);
  write_serial_word(identify[101]);
  write_serial_word(identify[102]);
  write_serial_word(identify[103]);

  write_serial_byte(0x45);
  write_serial_byte(0x46);
  write_serial_byte(0x47);

  // reading

  outb(port+6,0x40); // set master
  outb(port+2,0x00);
  outb(port+3,0x00);
  outb(port+4,0x00);
  outb(port+5,0x00);
  outb(port+2,0x10);
  outb(port+3,0x00);
  outb(port+4,0x00);
  outb(port+5,0x00);
  /*for (int i=0;i<10;i++){
    status = inb(port+7);
    write_serial_byte(status);
    sleep(1);
  }*/
  /*outb(port+7,0x24);
  write_serial_byte(inb(port+5));
  for (int i=0;i<256;i++){
    inw(port+0);
    write_serial_word(0x1234);
  }
  for (int i=0;i<10;i++){
    status = inb(port+7);
    write_serial_byte(status);
    sleep(1);
  }*/

}


void hdd_write(){
  write_serial("write");
}
