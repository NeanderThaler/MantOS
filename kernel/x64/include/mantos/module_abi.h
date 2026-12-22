#ifndef MANTOS_MODULE_ABI_H
#define MANTOS_MODULE_ABI_H

#include <stdint.h>

#define MANTOS_MODULE_ABI_VERSION 1u
#define MANTOS_MODULE_FORMAT_VERSION 1u
#define MANTOS_MODULE_ARCH_X86_64 0x3864u
#define MANTOS_MODULE_MAGIC 0x4d414e53u

typedef struct MantosModuleContext {
    uint32_t abi_version;
    uint32_t flags;
    uint64_t exports;
    uint64_t user_data;
} MantosModuleContext;

typedef struct MantosModuleExports {
    uint32_t abi_version;
    uint32_t size;
    uint64_t outb;
    uint64_t inb;
    uint64_t alloc;
    uint64_t free;
    uint64_t serial_write;
    uint64_t map_memory;
    uint64_t register_driver;
} MantosModuleExports;

typedef struct MantosDriverOperations {
    uint32_t abi_version;
    uint32_t size;
    uint64_t open;
    uint64_t close;
    uint64_t read;
    uint64_t write;
    uint64_t ioctl;
} MantosDriverOperations;

typedef struct MantosModuleInfo {
    uint32_t magic;
    uint16_t format_version;
    uint16_t abi_version;
    uint32_t architecture;
    uint32_t flags;
    uint32_t init_offset;
    uint32_t exit_offset;
    uint32_t code_size;
    uint32_t data_size;
    uint32_t relocation_count;
} MantosModuleInfo;

#endif
