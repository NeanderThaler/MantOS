#ifndef KERNEL_STATE_H
#define KERNEL_STATE_H

#include <stdint.h>

struct BootState {
    uint64_t sequence;
    uint8_t active;
    uint8_t fallback;
    uint8_t candidate;
    uint8_t trial;
};

enum BootSelection { BOOT_ACTIVE, BOOT_FALLBACK, BOOT_CANDIDATE, BOOT_ROLLBACK, BOOT_LEGACY };

bool boot_state_decode(const uint8_t sector[512], BootState& state);
uint32_t boot_state_checksum(const uint8_t* data, uint32_t size);
void boot_state_encode(const BootState& state, uint8_t sector[512]);
BootSelection boot_select(const BootState* state, bool next_exists, BootState& resolved);

#endif
