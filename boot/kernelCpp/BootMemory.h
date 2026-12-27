#ifndef BOOT_MEMORY_H
#define BOOT_MEMORY_H

#include <stddef.h>
#include <stdint.h>

inline bool memory_entry_usable(const uint8_t* raw) {
    uint32_t type = (uint32_t)raw[16] | ((uint32_t)raw[17] << 8) |
                    ((uint32_t)raw[18] << 16) | ((uint32_t)raw[19] << 24);
    uint32_t attributes = (uint32_t)raw[20] | ((uint32_t)raw[21] << 8) |
                          ((uint32_t)raw[22] << 16) | ((uint32_t)raw[23] << 24);
    return type == 1 && (attributes & 1) != 0;
}

bool memory_range_usable(const uint8_t* map, uint64_t start, uint64_t size);

inline void memory_zero_range(uint8_t* destination, size_t start, size_t end) {
    while (start < end && end - start >= 4) {
        *reinterpret_cast<uint32_t*>(destination + start) = 0;
        start += 4;
    }
    while (start < end) destination[start++] = 0;
}

#endif
