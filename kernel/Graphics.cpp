#include "Graphics.h"
#include "../cpu/ports.h"

namespace {

constexpr uint32_t PCI_CONFIG_ADDRESS = 0xCF8;
constexpr uint32_t PCI_CONFIG_DATA = 0xCFC;
constexpr uint16_t DISPI_INDEX = 0x1CE;
constexpr uint16_t DISPI_DATA = 0x1CF;
constexpr uint16_t DISPI_ID = 0x0;
constexpr uint16_t DISPI_VIDEO_MEMORY = 0xA;
constexpr uint32_t TARGET_WIDTH = 1920;
constexpr uint32_t TARGET_HEIGHT = 1080;
constexpr uint32_t TARGET_BPP = 32;

uint32_t pci_address(uint32_t slot, uint32_t function, uint32_t offset) {
    return 0x80000000u | (slot << 11) | (function << 8) | (offset & 0xFC);
}

uint32_t pci_read(uint32_t slot, uint32_t function, uint32_t offset) {
    outl(PCI_CONFIG_ADDRESS, pci_address(slot, function, offset));
    return inl(PCI_CONFIG_DATA);
}

void pci_write(uint32_t slot, uint32_t function, uint32_t offset, uint32_t value) {
    outl(PCI_CONFIG_ADDRESS, pci_address(slot, function, offset));
    outl(PCI_CONFIG_DATA, value);
}

uint16_t dispi_read(uint16_t index) {
    outw(DISPI_INDEX, index);
    return inw(DISPI_DATA);
}

bool find_qemu_vga(uint64_t& framebuffer) {
    for (uint32_t slot = 0; slot < 32; ++slot) {
        const uint32_t id = pci_read(slot, 0, 0);
        if ((id & 0xFFFF) != 0x1234 || (id >> 16) != 0x1111) {
            continue;
        }

        const uint32_t class_code = pci_read(slot, 0, 8);
        if ((class_code >> 24) != 0x03) {
            continue;
        }

        const uint32_t bar = pci_read(slot, 0, 0x10);
        if ((bar & 1) != 0) {
            return false;
        }

        framebuffer = bar & 0xFFFFF000u;
        if ((bar & 0x06) == 0x04) {
            framebuffer |= static_cast<uint64_t>(pci_read(slot, 0, 0x14)) << 32;
        }

        uint32_t command = pci_read(slot, 0, 0x04);
        command = (command & 0xFFFF0000u) | ((command & 0xFFFFu) | 0x0006u);
        pci_write(slot, 0, 0x04, command);
        return framebuffer != 0;
    }
    return false;
}

} // namespace

void graphics_probe() {
    GraphicsInfo* output = reinterpret_cast<GraphicsInfo*>(GRAPHICS_INFO_ADDRESS);
    *output = GraphicsInfo{};

    uint64_t framebuffer = 0;
    if (!find_qemu_vga(framebuffer)) {
        return;
    }

    const uint16_t id = dispi_read(DISPI_ID);
    if (id < 0xB0C0 || id > 0xB0C5) {
        return;
    }

    const uint64_t frame_size = static_cast<uint64_t>(TARGET_WIDTH) * TARGET_HEIGHT * 4;
    const uint32_t required_memory = static_cast<uint32_t>((frame_size + 65535) / 65536);
    if (dispi_read(DISPI_VIDEO_MEMORY) < required_memory) {
        return;
    }

    output->magic = GRAPHICS_INFO_MAGIC;
    output->version = GRAPHICS_INFO_VERSION;
    output->width = TARGET_WIDTH;
    output->height = TARGET_HEIGHT;
    output->pitch = TARGET_WIDTH * 4;
    output->bpp = TARGET_BPP;
    output->framebuffer_low = static_cast<uint32_t>(framebuffer);
    output->framebuffer_high = static_cast<uint32_t>(framebuffer >> 32);
    output->red_mask = 0x00FF0000;
    output->red_shift = 16;
    output->green_mask = 0x0000FF00;
    output->green_shift = 8;
    output->blue_mask = 0x000000FF;
    output->blue_shift = 0;
    output->flags = 1;
}
