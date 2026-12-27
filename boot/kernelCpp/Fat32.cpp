#include "Fat32.h"
#include "Sha256.h"

namespace {

const uint32_t SECTOR_SIZE = 512;
const uint32_t DIRECTORY_ENTRY_SIZE = 32;
const uint32_t MAX_LONG_NAME = 255;

uint16_t word(const uint8_t* data) {
    return (uint16_t)data[0] | ((uint16_t)data[1] << 8);
}

uint32_t dword(const uint8_t* data) {
    return (uint32_t)data[0] | ((uint32_t)data[1] << 8) |
           ((uint32_t)data[2] << 16) | ((uint32_t)data[3] << 24);
}

char ascii_lower(char value) {
    return value >= 'A' && value <= 'Z' ? (char)(value + 32) : value;
}

bool name_equal(const uint16_t* long_name, uint32_t long_length,
                const uint8_t* entry, const char* wanted, uint32_t length) {
    if (long_length != 0) {
        if (long_length != length) return false;
        for (uint32_t i = 0; i < length; ++i) {
            if (long_name[i] > 0x7f ||
                ascii_lower((char)long_name[i]) != ascii_lower(wanted[i])) {
                return false;
            }
        }
        return true;
    }
    uint8_t short_name[11];
    for (uint32_t i = 0; i < 11; ++i) short_name[i] = entry[i];
    uint32_t short_length = 0;
    while (short_length < 8 && short_name[short_length] != ' ') ++short_length;
    uint32_t extension_length = 0;
    while (extension_length < 3 && short_name[8 + extension_length] != ' ') {
        ++extension_length;
    }
    bool dot = extension_length != 0;
    if (short_length + dot + extension_length != length) return false;
    uint32_t position = 0;
    for (uint32_t i = 0; i < short_length; ++i, ++position) {
        if (ascii_lower((char)short_name[i]) != ascii_lower(wanted[position])) return false;
    }
    if (dot) {
        if (wanted[position++] != '.') return false;
        for (uint32_t i = 0; i < extension_length; ++i, ++position) {
            if (ascii_lower((char)short_name[8 + i]) != ascii_lower(wanted[position])) {
                return false;
            }
        }
    }
    return true;
}

uint8_t short_checksum(const uint8_t* entry) {
    uint8_t sum = 0;
    for (uint32_t i = 0; i < 11; ++i) {
        sum = (uint8_t)(((sum & 1) << 7) | (sum >> 1));
        sum += entry[i];
    }
    return sum;
}

} // namespace

Fat32Reader::Fat32Reader()
    : context(0), read_sector(0), write_sector(0), disk_sectors(0), partition_start(0),
      partition_sectors(0), sectors_per_cluster(0), reserved_sectors(0),
      fat_count(0), fat_sectors(0), root_cluster(0), cluster_count(0),
      data_sectors(0), fat_start(0), data_start(0), sector{}, cached_sector(0), cache_valid(false) {}

bool Fat32Reader::absolute_read(uint64_t lba, uint8_t* output) {
    if (lba >= disk_sectors) return false;
    if (!cache_valid || cached_sector != lba) {
        if (!read_sector(context, lba, sector, 1)) return false;
        cached_sector = lba;
        cache_valid = true;
    }
    for (uint32_t i = 0; i < SECTOR_SIZE; ++i) output[i] = sector[i];
    return true;
}

bool Fat32Reader::mount(void* new_context, Fat32ReadSector read,
                        uint64_t sector_count) {
    context = new_context;
    read_sector = read;
    disk_sectors = sector_count;
    cache_valid = false;
    if (!read || sector_count == 0 || !absolute_read(0, sector) ||
        sector[510] != 0x55 || sector[511] != 0xaa) return false;

    for (uint32_t index = 0; index < 4; ++index) {
        const uint8_t* partition = sector + 446 + index * 16;
        uint8_t type = partition[4];
        if (type != 0x0b && type != 0x0c) continue;
        uint32_t start = dword(partition + 8);
        uint32_t count = dword(partition + 12);
        if (start == 0 || count == 0 || start > sector_count ||
            count > sector_count - start || !absolute_read(start, sector) ||
            sector[510] != 0x55 || sector[511] != 0xaa || word(sector + 11) != 512) {
            continue;
        }
        uint32_t spc = sector[13];
        uint32_t reserved = word(sector + 14);
        uint32_t fats = sector[16];
        uint32_t total = word(sector + 19) ? word(sector + 19) : dword(sector + 32);
        uint32_t fat_size = word(sector + 22) ? word(sector + 22) : dword(sector + 36);
        uint32_t new_root = dword(sector + 44);
        uint16_t flags = word(sector + 40);
        if (spc == 0 || spc > 128 || (spc & (spc - 1)) != 0 || reserved == 0 ||
            fats == 0 || total == 0 || fat_size == 0 || word(sector + 17) != 0 ||
            ((flags & 0x80) == 0 && (flags & 0x0f) != 0) ||
            (flags & 0x0f) >= fats) continue;
        uint64_t fat_region_wide = (uint64_t)fats * fat_size;
        uint64_t overhead_wide = (uint64_t)reserved + fat_region_wide;
        if (overhead_wide >= total || total > count || fat_region_wide > 0xffffffffULL) continue;
        uint32_t fat_region = (uint32_t)fat_region_wide;
        uint32_t overhead = reserved + fat_region;
        uint32_t data_sectors = total - overhead;
        uint32_t clusters = data_sectors / spc;
        if (clusters == 0 || clusters >= 0x0ffffff0U || new_root < 2 ||
            new_root >= 0x0ffffff0U ||
            (uint64_t)new_root > (uint64_t)clusters + 1) continue;
        uint64_t fat_bytes = ((uint64_t)clusters + 2) * 4;
        uint64_t fat_needed = (fat_bytes + 511) / 512;
        if (fat_needed > fat_size) continue;

        partition_start = start;
        partition_sectors = count;
        sectors_per_cluster = spc;
        reserved_sectors = reserved;
        fat_count = fats;
        fat_sectors = fat_size;
        root_cluster = new_root;
        cluster_count = (uint32_t)clusters;
        this->data_sectors = data_sectors;
        fat_start = (uint64_t)start + reserved + (flags & 0x0f) * fat_size;
        data_start = (uint64_t)start + overhead;
        cache_valid = false;
        return true;
    }
    return false;
}

bool Fat32Reader::mount_writable(void* new_context, Fat32ReadSector read,
                                 Fat32WriteSector write, uint64_t sector_count) {
    if (!mount(new_context, read, sector_count)) return false;
    write_sector = write;
    return write_sector != 0;
}

bool Fat32Reader::valid_cluster(uint32_t cluster) const {
    return cluster >= 2 && cluster < 0x0ffffff0U &&
           (uint64_t)cluster <= (uint64_t)cluster_count + 1;
}

bool Fat32Reader::cluster_sector(uint32_t cluster, uint32_t index) {
    if (!valid_cluster(cluster) || index >= sectors_per_cluster) return false;
    uint64_t relative = (uint64_t)(cluster - 2) * sectors_per_cluster + index;
    if (relative >= data_sectors) return false;
    return absolute_read(data_start + relative, sector);
}

bool Fat32Reader::next_cluster(uint32_t cluster, uint32_t& next, bool& end) {
    if (!valid_cluster(cluster)) return false;
    uint64_t offset = (uint64_t)cluster * 4;
    uint64_t fat_sector = offset / SECTOR_SIZE;
    if (fat_sector >= fat_sectors) return false;
    uint64_t lba = fat_start + fat_sector;
    if (lba < fat_start || lba >= data_start ||
        lba >= partition_start + partition_sectors || !absolute_read(lba, sector)) return false;
    uint32_t offset_in_sector = (uint32_t)(offset % SECTOR_SIZE);
    uint32_t value = dword(sector + offset_in_sector) & 0x0fffffff;
    end = value >= 0x0ffffff8;
    if (end) return true;
    if (value < 2 || value >= 0x0ffffff0 || value > (uint32_t)cluster_count + 1) {
        return false;
    }
    next = value;
    return true;
}

bool Fat32Reader::find_in_directory(uint32_t directory, const char* name,
                                    uint32_t length, Fat32File& file) {
    if (!valid_cluster(directory) || length == 0 || length > MAX_LONG_NAME) return false;
    uint16_t long_name[MAX_LONG_NAME + 5] = {};
    uint32_t long_length = 0;
    uint32_t sequence = 0;
    uint8_t checksum = 0;
    bool long_valid = false;
    uint32_t visited = 0;
    uint32_t cluster = directory;

    while (true) {
        if (++visited > cluster_count || !valid_cluster(cluster)) return false;
        for (uint32_t cluster_index = 0; cluster_index < sectors_per_cluster;
             ++cluster_index) {
            if (!cluster_sector(cluster, cluster_index)) return false;
            for (uint32_t entry_index = 0; entry_index < 16; ++entry_index) {
                const uint8_t* entry = sector + entry_index * DIRECTORY_ENTRY_SIZE;
                if (entry[0] == 0) return false;
                if (entry[0] == 0xe5) {
                    long_valid = false;
                    long_length = 0;
                    continue;
                }
                if (entry[11] == 0x0f) {
                    uint8_t order = entry[0];
                    uint32_t part = order & 0x1f;
                    if ((order & 0x40) != 0) {
                        if (part == 0 || part > 20) {
                            long_valid = false;
                            continue;
                        }
                        sequence = part;
                        checksum = entry[13];
                        long_length = 0;
                        long_valid = true;
                    } else if (!long_valid || part == 0 || part + 1 != sequence ||
                               entry[13] != checksum) {
                        long_valid = false;
                        long_length = 0;
                        continue;
                    }
                    if (!long_valid) continue;
                    const uint32_t positions[13] = {1, 3, 5, 7, 9, 14, 16, 18, 20,
                                                   22, 24, 28, 30};
                    uint32_t base = (part - 1) * 13;
                    for (uint32_t i = 0; i < 13; ++i) {
                        long_name[base + i] = word(entry + positions[i]);
                    }
                    if (part != 1) {
                        sequence = part;
                        continue;
                    }
                    uint32_t actual = 0;
                    bool terminated = false;
                    for (uint32_t i = 0; i < MAX_LONG_NAME; ++i) {
                        uint16_t value = long_name[i];
                        if (value == 0) {
                            actual = i;
                            terminated = true;
                            break;
                        }
                        if (value == 0xffff) {
                            long_valid = false;
                            break;
                        }
                        actual = i + 1;
                    }
                    if (!long_valid || actual == 0 || (!terminated && actual != MAX_LONG_NAME)) {
                        long_valid = false;
                        long_length = 0;
                        continue;
                    }
                    long_length = actual;
                    sequence = 1;
                    continue;
                }

                bool matches = false;
                if (long_valid && sequence == 1 && checksum == short_checksum(entry)) {
                    matches = name_equal(long_name, long_length, entry, name, length);
                } else {
                    matches = name_equal(0, 0, entry, name, length);
                }
                long_valid = false;
                long_length = 0;
                sequence = 0;
                if (!matches || (entry[11] & 0x08) != 0) continue;
                file.first_cluster = ((uint32_t)word(entry + 20) << 16) | word(entry + 26);
                file.size = dword(entry + 28);
                file.directory = (entry[11] & 0x10) != 0;
                if (!valid_cluster(file.first_cluster) && file.size != 0) return false;
                return true;
            }
        }
        bool end = false;
        uint32_t next = 0;
        if (!next_cluster(cluster, next, end)) return false;
        if (end) return false;
        cluster = next;
    }
}

bool Fat32Reader::find(const char* path, Fat32File& file) {
    if (!path || path[0] != '/') return false;
    uint32_t directory = root_cluster;
    const char* component = path + 1;
    while (*component) {
        const char* end = component;
        while (*end && *end != '/') ++end;
        uint32_t length = (uint32_t)(end - component);
        if (length == 0) return false;
        if (!find_in_directory(directory, component, length, file)) return false;
        if (*end == 0) return !file.directory;
        if (!file.directory) return false;
        directory = file.first_cluster;
        component = end + 1;
    }
    return false;
}

bool Fat32Reader::read(const Fat32File& file, uint8_t* output, uint32_t capacity,
                       uint32_t* size, uint8_t* digest) {
    if (!output || !size || file.directory || file.size > capacity ||
        (file.size != 0 && !valid_cluster(file.first_cluster))) return false;
    Sha256 sha;
    uint32_t remaining = file.size;
    uint32_t cluster = file.first_cluster;
    uint32_t visited = 0;
    while (remaining != 0) {
        if (++visited > cluster_count || !valid_cluster(cluster)) return false;
        for (uint32_t cluster_index = 0; cluster_index < sectors_per_cluster && remaining;
             ++cluster_index) {
            if (!cluster_sector(cluster, cluster_index)) return false;
            uint32_t amount = remaining < SECTOR_SIZE ? remaining : SECTOR_SIZE;
            for (uint32_t i = 0; i < amount; ++i) {
                output[i] = sector[i];
            }
            sha.update(output, amount);
            output += amount;
            remaining -= amount;
        }
        if (remaining == 0) break;
        bool end = false;
        if (!next_cluster(cluster, cluster, end) || end) return false;
    }
    if (file.size != 0) {
        bool end = false;
        while (!end) {
            if (!next_cluster(cluster, cluster, end)) return false;
            if (end) break;
            if (++visited > cluster_count || !valid_cluster(cluster)) return false;
        }
    }
    *size = file.size;
    if (digest) sha.finish(digest);
    return true;
}

bool Fat32Reader::read_path(const char* path, uint8_t* output, uint32_t capacity,
                            uint32_t* size, uint8_t* digest) {
    Fat32File file;
    return find(path, file) && read(file, output, capacity, size, digest);
}

bool Fat32Reader::write_file_sector(const Fat32File& file, uint32_t offset,
                                    const uint8_t input[512]) {
    if (!write_sector || file.directory || offset % SECTOR_SIZE != 0 ||
        offset > file.size || file.size - offset < SECTOR_SIZE ||
        (file.size != 0 && !valid_cluster(file.first_cluster))) return false;
    uint32_t sector_in_file = offset / SECTOR_SIZE;
    uint32_t cluster = file.first_cluster;
    uint32_t visited = 0;
    while (true) {
        if (++visited > cluster_count || !valid_cluster(cluster)) return false;
        if (sector_in_file < sectors_per_cluster) {
            uint64_t relative = (uint64_t)(cluster - 2) * sectors_per_cluster + sector_in_file;
            if (relative >= data_sectors) return false;
            uint64_t lba = data_start + relative;
            if (lba < partition_start || lba >= partition_start + partition_sectors ||
                lba >= disk_sectors) return false;
            return write_sector(context, lba, input, 1);
        }
        sector_in_file -= sectors_per_cluster;
        bool end = false;
        uint32_t next = 0;
        if (!next_cluster(cluster, next, end) || end) return false;
        cluster = next;
    }
}

bool Fat32Reader::used_sectors(uint64_t& sectors) {
    if (cluster_count == 0 || fat_count == 0 || fat_sectors == 0) return false;
    uint64_t highest = 1;
    uint64_t entries = (uint64_t)cluster_count + 2;
    for (uint64_t cluster = 2; cluster < entries; ++cluster) {
        uint64_t offset = cluster * 4;
        uint64_t fat_sector = offset / SECTOR_SIZE;
        if (fat_sector >= fat_sectors) return false;
        uint64_t lba = fat_start + fat_sector;
        if (lba < fat_start || lba >= data_start || !absolute_read(lba, sector)) return false;
        uint32_t value = dword(sector + offset % SECTOR_SIZE) & 0x0fffffffU;
        if (value != 0 && cluster > highest) highest = cluster;
    }
    uint64_t overhead = (uint64_t)reserved_sectors +
                        (uint64_t)fat_count * fat_sectors;
    uint64_t used = overhead + (uint64_t)(highest - 1) * sectors_per_cluster;
    if (highest == 1 || used == 0 || used > partition_sectors) return false;
    sectors = used;
    return true;
}
