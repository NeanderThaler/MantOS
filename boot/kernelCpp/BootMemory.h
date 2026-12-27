#ifndef BOOT_MEMORY_H
#define BOOT_MEMORY_H

#include <stdint.h>

bool memory_range_usable(const uint8_t* map, uint64_t start, uint64_t size);

inline void memory_zero_range(uint8_t* destination, uint64_t start, uint64_t end) {
    while (start < end && end - start >= 4) {
        *reinterpret_cast<uint32_t*>(destination + start) = 0;
        start += 4;
    }
    while (start < end) destination[start++] = 0;
}

#endif
