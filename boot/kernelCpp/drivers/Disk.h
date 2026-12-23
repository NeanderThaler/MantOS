#ifndef DISK_H
#define DISK_H
#include <stdint.h>


#define      IDE_ATA         0x00
#define      IDE_SATA      0x01
#define      IDE_ATAPI      0x02

struct DeviceInfo{
   uint8_t  reserved;    // 0 (Empty) or 1 (This Drive really exists).
   uint8_t  channel;     // 0 (Primary Channel) or 1 (Secondary Channel).
   uint8_t  drive;       // 0 (Master Drive) or 1 (Slave Drive).
   uint16_t type;        // 0: ATA, 1:SATA 2:ATAPI.
   uint16_t sign;       // Drive Signature
   uint16_t capabilities;// Features.
   uint16_t udma1;      // udma mode
   uint16_t udma2;      // cable information
   uint64_t size;        // Size in Sectors.
   uint8_t  model[41];   // Model in string.
};

class Disk{

  private:
    DeviceInfo info;
    uint8_t devno;

    bool transfer(uint64_t sector, const uint8_t* source, uint8_t* destination,
                  uint32_t buffersize, bool write);

  public:
      Disk();
      void init(uint8_t devno);
      bool read(uint64_t sector, uint8_t* buffer, uint32_t buffersize);
      bool write(uint64_t sector, const uint8_t* buffer, uint32_t buffersize);
      uint64_t sector_count() const { return info.reserved ? info.size : 0; }
};

#endif
