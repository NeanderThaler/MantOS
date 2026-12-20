#include <stdint.h>

namespace {

constexpr uint32_t PML4_ADDRESS = 0x70000;
constexpr uint32_t PDPT_ADDRESS = 0x71000;
constexpr uint32_t PD_ADDRESS = 0x72000;
constexpr uint64_t PRESENT_WRITE = 0x03;
constexpr uint64_t LARGE_PAGE = 0x83;

}

extern "C" void prepare_long_mode() {
    uint64_t* pml4 = reinterpret_cast<uint64_t*>(PML4_ADDRESS);
    uint64_t* pdpt = reinterpret_cast<uint64_t*>(PDPT_ADDRESS);
    uint64_t* pd = reinterpret_cast<uint64_t*>(PD_ADDRESS);

    for (uint32_t i = 0; i < 512; ++i) {
        pml4[i] = 0;
        pdpt[i] = 0;
        pd[i] = 0;
    }

    pml4[0] = PDPT_ADDRESS | PRESENT_WRITE;
    pdpt[0] = PD_ADDRESS | PRESENT_WRITE;
    for (uint32_t i = 0; i < 8; ++i) {
        pd[i] = (static_cast<uint64_t>(i) * 0x200000) | LARGE_PAGE;
    }
}
