#ifndef FAT32_H
#define FAT32_H

#include <stdint.h>

typedef bool (*Fat32ReadSector)(void* context, uint64_t sector, uint8_t* output,
                                uint32_t count);
typedef bool (*Fat32WriteSector)(void* context, uint64_t sector, const uint8_t* input,
                                 uint32_t count);

struct Fat32File {
    uint32_t first_cluster;
    uint32_t size;
    bool directory;
};

class Fat32Reader {
  public:
    Fat32Reader();
    bool mount(void* context, Fat32ReadSector read, uint64_t sector_count);
    bool mount_writable(void* context, Fat32ReadSector read, Fat32WriteSector write,
                        uint64_t sector_count);
    bool find(const char* path, Fat32File& file);
    bool read(const Fat32File& file, uint8_t* output, uint32_t capacity,
              uint32_t* size, uint8_t* digest = 0);
    bool read_path(const char* path, uint8_t* output, uint32_t capacity,
                   uint32_t* size, uint8_t* digest = 0);
    uint64_t partition_first_sector() const { return partition_start; }
    uint64_t partition_sector_count() const { return partition_sectors; }
    bool used_sectors(uint64_t& sectors);
    bool write_file_sector(const Fat32File& file, uint32_t offset, const uint8_t input[512]);

  private:
    void* context;
    Fat32ReadSector read_sector;
    Fat32WriteSector write_sector;
    uint64_t disk_sectors;
    uint64_t partition_start;
    uint64_t partition_sectors;
    uint32_t sectors_per_cluster;
    uint32_t reserved_sectors;
    uint32_t fat_count;
    uint32_t fat_sectors;
    uint32_t root_cluster;
    uint32_t cluster_count;
    uint32_t data_sectors;
    uint64_t fat_start;
    uint64_t data_start;
    uint8_t sector[512];
    uint64_t cached_sector;
    bool cache_valid;

    bool absolute_read(uint64_t lba, uint8_t* output);
    bool cluster_sector(uint32_t cluster, uint32_t index);
    bool next_cluster(uint32_t cluster, uint32_t& next, bool& end);
    bool valid_cluster(uint32_t cluster) const;
    bool find_in_directory(uint32_t directory, const char* name, uint32_t length,
                           Fat32File& file);
};

#endif
