#include "Graphics.h"
#include "cpu/ports.h"
#include "drivers/Serialport.h"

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

extern "C" bool bios_video_call(uint16_t* registers, uint8_t* output, uint32_t bytes);

constexpr uint32_t VBE_BUFFER = 0x60000;
constexpr uint32_t MAX_VBE_MODES = 256;

uint16_t read16(const uint8_t* data) {
    return static_cast<uint16_t>(data[0] | (data[1] << 8));
}

uint32_t read32(const uint8_t* data) {
    return read16(data) | (static_cast<uint32_t>(read16(data + 2)) << 16);
}

bool vbe_call(uint16_t function, uint16_t bx, uint16_t cx, uint8_t* output, uint32_t bytes) {
    uint16_t registers[3] = {function, bx, cx};
    return bios_video_call(registers, output, bytes);
}

/// Fills `output` for a mode with 32 bits per pixel and a linear framebuffer.
bool describe_mode(const uint8_t* mode, uint16_t version, GraphicsInfo& output) {
    const uint16_t attributes = read16(mode);
    // Supported, graphics, linear framebuffer; direct color.
    if ((attributes & 0x91) != 0x91 || mode[0x19] != 32 || mode[0x1B] != 6) {
        return false;
    }
    output.width = read16(mode + 0x12);
    output.height = read16(mode + 0x14);
    // VBE 3 describes the linear framebuffer apart from the banked one.
    const bool linear = version >= 0x300 && read16(mode + 0x32) != 0 && mode[0x36] != 0;
    output.pitch = read16(mode + (linear ? 0x32 : 0x10));
    const uint8_t* colors = mode + (linear ? 0x36 : 0x1F);
    output.red_mask = ((1u << colors[0]) - 1) << colors[1];
    output.red_shift = colors[1];
    output.green_mask = ((1u << colors[2]) - 1) << colors[3];
    output.green_shift = colors[3];
    output.blue_mask = ((1u << colors[4]) - 1) << colors[5];
    output.blue_shift = colors[5];
    output.framebuffer_low = read32(mode + 0x28);
    output.framebuffer_high = 0;
    output.bpp = 32;
    return output.framebuffer_low != 0 && output.width >= 800 && output.height >= 600 &&
           output.width <= TARGET_WIDTH && output.height <= TARGET_HEIGHT &&
           output.pitch >= output.width * 4;
}

/// Switches to the largest mode up to 1920x1080 that the video BIOS offers.
void set_vbe_mode(GraphicsInfo* result, SerialPort& serial) {
    uint8_t* shared = reinterpret_cast<uint8_t*>(VBE_BUFFER);
    uint8_t block[512];
    shared[0] = 'V';
    shared[1] = 'B';
    shared[2] = 'E';
    shared[3] = '2';
    if (!vbe_call(0x4F00, 0, 0, block, sizeof block)) {
        serial.write("boot: no VESA BIOS\n");
        return;
    }
    const uint16_t version = read16(block + 4);
    // The list may lie in the shared buffer, which the next call overwrites.
    const uint16_t* list = reinterpret_cast<const uint16_t*>(
        static_cast<uint32_t>(read16(block + 16)) * 16 + read16(block + 14));
    uint16_t modes[MAX_VBE_MODES];
    uint32_t count = 0;
    while (count < MAX_VBE_MODES && list[count] != 0xFFFF) {
        modes[count] = list[count];
        ++count;
    }

    GraphicsInfo best{};
    uint16_t best_mode = 0;
    for (uint32_t i = 0; i < count; ++i) {
        GraphicsInfo candidate{};
        if (vbe_call(0x4F01, 0, modes[i], block, 256) &&
            describe_mode(block, version, candidate) &&
            candidate.width * candidate.height > best.width * best.height) {
            best = candidate;
            best_mode = modes[i];
        }
    }
    if (best_mode == 0 ||
        !vbe_call(0x4F02, static_cast<uint16_t>(best_mode | 0x4000), 0, block, 0)) {
        serial.write("boot: no usable graphics mode\n");
        return;
    }
    best.magic = GRAPHICS_INFO_MAGIC;
    best.version = GRAPHICS_INFO_VERSION;
    best.flags = GRAPHICS_FIXED_MODE;
    *result = best;
    serial.write("boot: graphics mode set\n");
}

} // namespace

void graphics_probe(SerialPort& serial) {
    GraphicsInfo* output = reinterpret_cast<GraphicsInfo*>(GRAPHICS_INFO_ADDRESS);
    *output = GraphicsInfo{};

    uint64_t framebuffer = 0;
    if (!find_qemu_vga(framebuffer)) {
        set_vbe_mode(output, serial);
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
