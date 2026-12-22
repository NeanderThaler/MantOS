#ifndef HDD_PARTITIONS_H
#define HDD_PARTITIONS_H

struct partition{
  uint8_t bootable;
  uint32_t chs_firstsec; //CHS entry for first sector (3byte)
  uint8_t partitiontype;
  uint32_t chs_lastsec; //CHS entry for last sector (3byte)
  uint32_t lba_firstsec; //start sector, relative to LBA
  uint32_t lba_numsec; // number of sectors, relative to LBA
};


#endif
