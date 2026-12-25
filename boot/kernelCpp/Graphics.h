#ifndef GRAPHICS_H
#define GRAPHICS_H

#include <stdint.h>

constexpr uint32_t GRAPHICS_INFO_ADDRESS = 0x8000;
constexpr uint32_t GRAPHICS_INFO_MAGIC = 0x4D474658;
constexpr uint32_t GRAPHICS_INFO_VERSION = 1;

/// The mode stays as the BIOS set it; the kernel draws the text console itself.
constexpr uint32_t GRAPHICS_FIXED_MODE = 2;

struct GraphicsInfo {
    uint32_t magic;
    uint32_t version;
    uint32_t width;
    uint32_t height;
    uint32_t pitch;
    uint32_t bpp;
    uint32_t framebuffer_low;
    uint32_t framebuffer_high;
    uint32_t red_mask;
    uint32_t red_shift;
    uint32_t green_mask;
    uint32_t green_shift;
    uint32_t blue_mask;
    uint32_t blue_shift;
    uint32_t flags;
};

class SerialPort;

void graphics_probe(SerialPort& serial);

#endif
