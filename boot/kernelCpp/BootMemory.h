#ifndef BOOT_MEMORY_H
#define BOOT_MEMORY_H

#include <stdint.h>

bool memory_range_usable(const uint8_t* map, uint64_t start, uint64_t size);

#endif
