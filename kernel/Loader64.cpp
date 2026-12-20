#include <stdint.h>

namespace {

constexpr uint32_t PML4_ADDRESS = 0x70000;
constexpr uint32_t PDPT_ADDRESS = 0x71000;
constexpr uint32_t PD_ADDRESS = 0x72000;
constexpr uint32_t PT_ADDRESS = 0x73000;
constexpr uint32_t PAGE_SIZE = 0x1000;
constexpr uint32_t PAGE_TABLE_COUNT = 32;
constexpr uint32_t ENTRIES_PER_TABLE = 512;
constexpr uint64_t PRESENT_WRITE_USER = 0x07;
constexpr uint64_t PRESENT_WRITE = 0x03;
constexpr uint64_t USER_PAGE = 0x04;

bool is_user_page(uint32_t address) {
    const bool program = address >= 0x400000 && address < 0x500000;
    const bool stack = address >= 0x700000 && address < 0x800000;
    return program || stack;
}

}

extern "C" void prepare_long_mode() {
    uint64_t* pml4 = reinterpret_cast<uint64_t*>(PML4_ADDRESS);
    uint64_t* pdpt = reinterpret_cast<uint64_t*>(PDPT_ADDRESS);
    uint64_t* pd = reinterpret_cast<uint64_t*>(PD_ADDRESS);
    uint64_t* tables = reinterpret_cast<uint64_t*>(PT_ADDRESS);

    for (uint32_t i = 0; i < 512; ++i) {
        pml4[i] = 0;
        pdpt[i] = 0;
        pd[i] = 0;
    }
    for (uint32_t i = 0; i < PAGE_TABLE_COUNT * ENTRIES_PER_TABLE; ++i) {
        tables[i] = 0;
    }

    pml4[0] = PDPT_ADDRESS | PRESENT_WRITE_USER;
    pdpt[0] = PD_ADDRESS | PRESENT_WRITE_USER;

    for (uint32_t table = 0; table < PAGE_TABLE_COUNT; ++table) {
        pd[table] = (PT_ADDRESS + table * PAGE_SIZE) | PRESENT_WRITE_USER;
        for (uint32_t entry = 0; entry < ENTRIES_PER_TABLE; ++entry) {
            const uint32_t page = table * ENTRIES_PER_TABLE + entry;
            const uint32_t address = page * PAGE_SIZE;
            const uint64_t flags = PRESENT_WRITE | (is_user_page(address) ? USER_PAGE : 0);
            tables[table * ENTRIES_PER_TABLE + entry] = address | flags;
        }
    }
}
