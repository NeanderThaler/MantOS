#include <stdint.h>
#include "../cpu/ports.h"
#include "Disk.h"

namespace {

const uint32_t ATA_SECTOR_SIZE = 512;
const uint32_t ATA_WORDS_PER_SECTOR = ATA_SECTOR_SIZE / 2;
const uint32_t ATA_MAX_SECTORS = 256;
const uint32_t ATA_POLL_LIMIT = 1000000;

const uint8_t ATA_STATUS_ERR = 0x01;
const uint8_t ATA_STATUS_DRQ = 0x08;
const uint8_t ATA_STATUS_DF = 0x20;
const uint8_t ATA_STATUS_BSY = 0x80;

const uint8_t ATA_CMD_READ_PIO = 0x20;
const uint8_t ATA_CMD_WRITE_PIO = 0x30;
const uint8_t ATA_CMD_READ_PIO_EXT = 0x24;
const uint8_t ATA_CMD_WRITE_PIO_EXT = 0x34;
const uint8_t ATA_CMD_CACHE_FLUSH = 0xE7;
const uint8_t ATA_CMD_CACHE_FLUSH_EXT = 0xEA;

uint16_t channel_base(uint8_t devno) {
    return 0x1F0 - ((devno >> 1) * 0x80);
}

void ata_400ns_delay(uint16_t port) {
    for (uint8_t i = 0; i < 4; ++i) {
        inb(port + 0x206);
    }
}

bool wait_for_not_busy(uint16_t port) {
    for (uint32_t i = 0; i < ATA_POLL_LIMIT; ++i) {
        uint8_t status = inb(port + 7);
        if (status & (ATA_STATUS_ERR | ATA_STATUS_DF)) {
            return false;
        }
        if (!(status & ATA_STATUS_BSY)) {
            return true;
        }
    }
    return false;
}

bool wait_for_completion(uint16_t port) {
    for (uint32_t i = 0; i < ATA_POLL_LIMIT; ++i) {
        uint8_t status = inb(port + 7);
        if (status & (ATA_STATUS_ERR | ATA_STATUS_DF)) {
            return false;
        }
        if (!(status & (ATA_STATUS_BSY | ATA_STATUS_DRQ))) {
            return true;
        }
    }
    return false;
}

bool wait_for_drq(uint16_t port) {
    for (uint32_t i = 0; i < ATA_POLL_LIMIT; ++i) {
        uint8_t status = inb(port + 7);
        if (status & (ATA_STATUS_ERR | ATA_STATUS_DF)) {
            return false;
        }
        if (!(status & ATA_STATUS_BSY) && (status & ATA_STATUS_DRQ)) {
            return true;
        }
    }
    return false;
}

bool wait_for_identify(uint16_t port) {
    for (uint32_t i = 0; i < ATA_POLL_LIMIT; ++i) {
        uint8_t status = inb(port + 7);
        if (status & (ATA_STATUS_ERR | ATA_STATUS_DF)) {
            return false;
        }
        if (!(status & ATA_STATUS_BSY) && (status & ATA_STATUS_DRQ)) {
            return true;
        }
    }
    return false;
}

void program_task_file(uint16_t port, uint16_t count, uint64_t lba,
                       bool high) {
    uint32_t shift = high ? 24 : 0;
    outb(port + 2, high ? (uint8_t)(count >> 8) : (uint8_t)count);
    outb(port + 3, (uint8_t)(lba >> shift));
    outb(port + 4, (uint8_t)(lba >> (shift + 8)));
    outb(port + 5, (uint8_t)(lba >> (shift + 16)));
}

bool start_transfer(uint16_t port, uint8_t drive, uint16_t count,
                    uint64_t lba, bool lba48, bool write) {
    if (!wait_for_not_busy(port)) {
        return false;
    }
    uint8_t status = inb(port + 7);
    if (status & (ATA_STATUS_ERR | ATA_STATUS_DF)) {
        return false;
    }

    uint8_t select = lba48 ? 0x40 : 0xE0;
    select |= drive << 4;
    if (!lba48) {
        select |= (lba >> 24) & 0x0F;
    }
    outb(port + 6, select);

    if (lba48) {
        program_task_file(port, count, lba, true);
        program_task_file(port, count, lba, false);
    } else {
        program_task_file(port, count, lba, false);
    }
    ata_400ns_delay(port);

    uint8_t command;
    if (write) {
        command = lba48 ? ATA_CMD_WRITE_PIO_EXT : ATA_CMD_WRITE_PIO;
    } else {
        command = lba48 ? ATA_CMD_READ_PIO_EXT : ATA_CMD_READ_PIO;
    }
    outb(port + 7, command);
    return true;
}

bool flush_cache(uint16_t port, bool lba48) {
    if (!wait_for_completion(port)) {
        return false;
    }
    outb(port + 7, lba48 ? ATA_CMD_CACHE_FLUSH_EXT : ATA_CMD_CACHE_FLUSH);
    return wait_for_completion(port);
}

} // namespace

Disk::Disk() : info{}, devno(0) {}

void Disk::init(uint8_t devno){
  this->devno = devno;
  this->info.reserved = 0;

  if (devno>=4)
    return;

  uint8_t drive = devno%2;
  uint8_t channel = (devno>>1);
  uint16_t port = 0x1F0-(channel*0x80);

  if (!wait_for_not_busy(port)) {
    return;
  }
  outb(port+6,0xA0+drive*0x10); // master (0xA0) or slave (0xB0)
  ata_400ns_delay(port);
  outb(port+2,0x00);
  outb(port+3,0x00);
  outb(port+4,0x00);
  outb(port+5,0x00);
  // send command
  outb(port+7,0xEC);

  ata_400ns_delay(port);
  uint8_t status = inb(port + 7);
  if (status == 0) {
    return;
  }
  if (!wait_for_identify(port)) {
    return;
  }

  uint8_t signature_low = inb(port + 4);
  uint8_t signature_high = inb(port + 5);
  if (signature_low == 0x14 && signature_high == 0xEB) {
    this->info.type = IDE_ATAPI;
    this->info.reserved = 1;
    return;
  }
  if (signature_low == 0x3C && signature_high == 0xC3) {
    this->info.type = IDE_SATA;
  } else if (signature_low != 0 || signature_high != 0) {
    return;
  } else {
    this->info.type = IDE_ATA;
  }
  this->info.reserved = 1;

  uint16_t identify[256];
  for (uint16_t i = 0; i < 256; ++i) {
    identify[i] = inw(port);
  }

  this->info.capabilities = identify[83];
  this->info.udma1 = identify[88];
  this->info.udma2 = identify[93];
  this->info.channel = channel;
  this->info.drive = drive;

  const uint8_t start = 27;
  for (uint8_t i = start; i < 47; ++i) {
    this->info.model[(i - start) * 2] = identify[i] >> 8;
    this->info.model[(i - start) * 2 + 1] = identify[i] & 0x00FF;
  }
  this->info.model[40] = 0;

  if (identify[83] & 0x0400) {
    this->info.size = ((uint64_t)identify[100] & 0xffff) |
                      (((uint64_t)identify[101] & 0xffff) << 16) |
                      (((uint64_t)identify[102] & 0xffff) << 32) |
                      (((uint64_t)identify[103] & 0xffff) << 48);
  } else {
    this->info.size = ((uint64_t)identify[60] & 0xffff) |
                      (((uint64_t)identify[61] & 0xffff) << 16);
  }
}


bool Disk::read(uint64_t sector, uint8_t* buffer, uint32_t buffersize) {
    return transfer(sector, 0, buffer, buffersize, false);
}

bool Disk::write(uint64_t sector, const uint8_t* buffer, uint32_t buffersize) {
    if (buffersize % ATA_SECTOR_SIZE != 0) {
        return false;
    }
    return transfer(sector, buffer, 0, buffersize, true);
}

bool Disk::transfer(uint64_t sector, const uint8_t* source,
                    uint8_t* destination, uint32_t buffersize, bool write) {
    if ((!write && !destination) || (write && !source) ||
        buffersize == 0 || devno >= 4 || !info.reserved ||
        info.type == IDE_ATAPI) {
        return false;
    }

    uint32_t sectors = buffersize / ATA_SECTOR_SIZE;
    if (buffersize % ATA_SECTOR_SIZE != 0) {
        sectors++;
    }

    bool lba48 = (info.capabilities & 0x0400) != 0;
    uint64_t limit = lba48 ? 0x1000000000000ULL : 0x10000000ULL;
    if (sector >= limit || sectors > limit - sector || sector >= info.size ||
        sectors > info.size - sector) {
        return false;
    }

    uint16_t port = channel_base(devno);
    uint8_t drive = devno % 2;
    uint32_t completed = 0;
    const uint32_t max_chunk = lba48 ? ATA_MAX_SECTORS : 255;

    while (completed < sectors) {
        uint32_t remaining = sectors - completed;
        uint16_t chunk = remaining > max_chunk
                       ? (uint16_t)max_chunk : (uint16_t)remaining;
        if (!start_transfer(port, drive, chunk, sector + completed,
                            lba48, write)) {
            return false;
        }

        for (uint16_t i = 0; i < chunk; ++i) {
            if (!wait_for_drq(port)) {
                return false;
            }

            uint32_t buffer_offset = (completed + i) * ATA_SECTOR_SIZE;

            if (write) {
                for (uint32_t word = 0; word < ATA_WORDS_PER_SECTOR; ++word) {
                    outw(port, (uint16_t)source[buffer_offset + word * 2] |
                             ((uint16_t)source[buffer_offset + word * 2 + 1] << 8));
                }
            } else {
                for (uint32_t word = 0; word < ATA_WORDS_PER_SECTOR; ++word) {
                    uint16_t value = inw(port);
                    uint32_t offset = buffer_offset + word * 2;
                    if (offset < buffersize) {
                        destination[offset] = (uint8_t)value;
                    }
                    if (offset + 1 < buffersize) {
                        destination[offset + 1] = (uint8_t)(value >> 8);
                    }
                }
            }
        }

        if (!write && !wait_for_completion(port)) {
            return false;
        }
        if (write && !flush_cache(port, lba48)) {
            return false;
        }
        completed += chunk;
    }
    return true;
}
