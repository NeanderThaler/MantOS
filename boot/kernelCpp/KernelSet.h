#ifndef KERNEL_SET_H
#define KERNEL_SET_H

#include <stdint.h>

struct KernelSetInfo {
    char version[41];
    uint32_t size;
    uint8_t sha256[32];
};

bool kernel_set_paths(const char* folder, char* list_path, uint32_t list_capacity,
                      char* kernel_path, uint32_t kernel_capacity);
bool parse_kernel_set(const uint8_t* data, uint32_t size, KernelSetInfo& info);
bool kernel_set_matches(const KernelSetInfo& info, uint32_t size,
                        const uint8_t digest[32]);

#endif
