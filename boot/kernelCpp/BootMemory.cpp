#include "BootMemory.h"

namespace {

uint64_t read64(const uint8_t* data) {
    uint64_t value = 0;
    for (uint32_t i = 0; i < 8; ++i) value |= (uint64_t)data[i] << (i * 8);
    return value;
}

bool ranges_overlap(uint64_t left, uint64_t left_size,
                    uint64_t right, uint64_t right_size) {
    if (left < right) return right - left < left_size;
    return left - right < right_size;
}

} // namespace

bool memory_range_usable(const uint8_t* map, uint64_t start, uint64_t size) {
    uint32_t count = (uint32_t)map[0] | ((uint32_t)map[1] << 8);
    if (count == 0 || count > 128 || size == 0 || start + size < start) return false;
    uint64_t cursor = start;
    const uint64_t end = start + size;
    while (cursor < end) {
        bool found = false;
        uint64_t next = cursor;
        for (uint32_t i = 0; i < count; ++i) {
            const uint8_t* raw = map + 4 + i * 24;
            uint64_t base = read64(raw);
            uint64_t length = read64(raw + 8);
            uint32_t type = (uint32_t)raw[16] | ((uint32_t)raw[17] << 8) |
                            ((uint32_t)raw[18] << 16) | ((uint32_t)raw[19] << 24);
            if (length == 0 || base + length < base) return false;
            if (type != 1 && ranges_overlap(start, size, base, length)) return false;
            if (type == 1 && base <= cursor && base + length > cursor) {
                if (base + length > next) next = base + length;
                found = true;
            }
        }
        if (!found || next <= cursor) return false;
        cursor = next > end ? end : next;
    }
    return true;
}
