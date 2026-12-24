#include "KernelState.h"

namespace {

const uint8_t TRIAL_STABLE = 1;
const uint8_t TRIAL_STAGED = 2;
const uint8_t TRIAL_RUNNING = 3;
const uint8_t TRIAL_ROLLBACK = 4;

uint32_t stored32(const uint8_t* data) {
    return (uint32_t)data[0] | ((uint32_t)data[1] << 8) |
           ((uint32_t)data[2] << 16) | ((uint32_t)data[3] << 24);
}

uint64_t stored64(const uint8_t* data) {
    uint64_t value = 0;
    for (uint32_t i = 0; i < 8; ++i) value |= (uint64_t)data[i] << (i * 8);
    return value;
}

} // namespace

uint32_t boot_state_checksum(const uint8_t* data, uint32_t size) {
    uint32_t sum = 0x21666996U;
    for (uint32_t i = 0; i < size; ++i) sum = (sum ^ data[i]) * 0x01000193U;
    return sum;
}

bool boot_state_decode(const uint8_t sector[512], BootState& state) {
    const char magic[8] = {'M','N','T','K','S','T','1',0};
    for (uint32_t i = 0; i < 8; ++i) {
        if (sector[i] != (uint8_t)magic[i]) return false;
    }
    if (sector[510] != 0x55 || sector[511] != 0xaa ||
        stored32(sector + 32) != boot_state_checksum(sector, 32)) return false;
    state.trial = sector[8];
    state.active = sector[9];
    state.fallback = sector[10];
    state.candidate = sector[11];
    state.sequence = stored64(sector + 16);
    bool distinct = state.active != state.fallback && state.active != state.candidate &&
                    state.fallback != state.candidate;
    if (!distinct || state.active > 6 || state.fallback > 6 || state.candidate > 6 ||
        state.active == 2 || state.fallback == 2 || state.candidate < 3 ||
        (state.trial != TRIAL_STABLE && state.trial != TRIAL_STAGED &&
         state.trial != TRIAL_RUNNING && state.trial != TRIAL_ROLLBACK)) return false;
    return true;
}

void boot_state_encode(const BootState& state, uint8_t sector[512]) {
    for (uint32_t i = 0; i < 512; ++i) sector[i] = 0;
    const char magic[8] = {'M','N','T','K','S','T','1',0};
    for (uint32_t i = 0; i < 8; ++i) sector[i] = (uint8_t)magic[i];
    sector[8] = state.trial;
    sector[9] = state.active;
    sector[10] = state.fallback;
    sector[11] = state.candidate;
    for (uint32_t i = 0; i < 8; ++i) sector[16 + i] = (uint8_t)(state.sequence >> (i * 8));
    uint32_t checksum = boot_state_checksum(sector, 32);
    for (uint32_t i = 0; i < 4; ++i) sector[32 + i] = (uint8_t)(checksum >> (i * 8));
    sector[510] = 0x55;
    sector[511] = 0xaa;
}

BootSelection boot_select(const BootState* state, bool next_exists, BootState& resolved) {
    if (!state) {
        resolved.sequence = 0;
        resolved.active = 0;
        resolved.fallback = 1;
        resolved.candidate = 3;
        resolved.trial = TRIAL_STABLE;
        return BOOT_ACTIVE;
    }
    resolved = *state;
    if (state->trial == TRIAL_STABLE) return BOOT_ACTIVE;
    if (state->trial == TRIAL_STAGED && next_exists) return BOOT_CANDIDATE;
    if (state->trial == TRIAL_RUNNING || state->trial == TRIAL_ROLLBACK) return BOOT_ROLLBACK;
    return BOOT_ACTIVE;
}
