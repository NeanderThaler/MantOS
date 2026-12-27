#include <stdint.h>
#include <stddef.h>
#include "cpu/ports.h"
#include "drivers/Serialport.h"
#include "drivers/Screen.h"
#include "drivers/Disk.h"
#include "Graphics.h"
#include "Fat32.h"
#include "KernelSet.h"
#include "KernelState.h"
#include "BootMemory.h"


extern "C" void prepare_long_mode();
extern "C" void enter_long_mode(uint32_t kernel_address);
extern "C" bool bios_disk_read(uint64_t sector, uint8_t* output, uint32_t count);
extern "C" uint8_t bios_disk_error();

bool ata_write(void* context, uint64_t sector, const uint8_t* input, uint32_t count) {
    return count == 1 && static_cast<Disk*>(context)->write(sector, input, 512);
}

const char* SLOT_FOLDERS[7] = {"current", "fallback", "next", "a", "b", "c", "d"};

uint16_t slot_selection(uint8_t slot) {
    return slot < 2 ? (uint16_t)(slot + 1) : slot;
}

bool boot_state_write(Fat32Reader& fat, BootState& state) {
    uint8_t sector[512];
    boot_state_encode(state, sector);
    Fat32File file;
    return fat.find("/MantOS/kernel/boot.st8", file) && file.size == sizeof sector &&
           fat.write_file_sector(file, 0, sector);
}

bool read_boot_state(Fat32Reader& fat, BootState& state) {
    uint8_t sector[512];
    uint32_t size = 0;
    return fat.read_path("/MantOS/kernel/boot.st8", sector, sizeof sector, &size, 0) &&
           size == sizeof sector && boot_state_decode(sector, state);
}

namespace {

const uint32_t KERNEL64_ADDRESS = 0x100000;
const uint32_t KERNEL64_CAPACITY = 40 * 1024 * 1024;
const uint32_t STACK_TOP = 0x03000000;
const uint32_t STACK_SIZE = 0x20000;
const uint32_t LEGACY_CAPACITY = 512 * 1024;
const uint16_t SET_LEGACY = 0;
const uint16_t SET_TRIAL = 0x8000;
const uint64_t IMAGE_MAGIC = 0x444e45534f544e4dULL;
const uint64_t RAM_HANDOFF_ADDRESS = 0x9010;
const uint64_t RAM_HANDOFF_SIZE = 56;
const uint64_t RAM_HANDOFF_MAGIC = 0x4d414e534f424952ULL;
const uint32_t RAM_HANDOFF_FLAG = 1;
const uint64_t MAX_RAM_COPY = 1024ULL * 1024 * 1024;
/// For files that programs write to the RAM disk.
const uint64_t RAM_DISK_ROOM = 64ULL * 1024 * 1024;
const uint64_t PAGE_ALIGNMENT = 4096;
const uint64_t RESERVED_RANGES[][2] = {
    {0, 0x600000},
    {0x640000, 0x850000},
    {KERNEL64_ADDRESS, KERNEL64_ADDRESS + KERNEL64_CAPACITY},
    {0x2fe0000, 0x3000000}
};

const uint8_t* memory_map() {
    return reinterpret_cast<const uint8_t*>(0x94000);
}

bool boot_layout_usable() {
    return memory_range_usable(memory_map(), KERNEL64_ADDRESS, KERNEL64_CAPACITY) &&
           memory_range_usable(memory_map(), STACK_TOP - STACK_SIZE, STACK_SIZE);
}

bool ranges_overlap(uint64_t left, uint64_t left_size,
                    uint64_t right, uint64_t right_size) {
    return left < right + right_size && right < left + left_size;
}

uint64_t align_up(uint64_t value) {
    return (value + PAGE_ALIGNMENT - 1) & ~(PAGE_ALIGNMENT - 1);
}

uint64_t ram_size() {
    uint32_t count = (uint32_t)memory_map()[0] | ((uint32_t)memory_map()[1] << 8);
    if (count == 0 || count > 128) return 0;
    uint64_t total = 0;
    for (uint32_t i = 0; i < count; ++i) {
        const uint8_t* raw = memory_map() + 4 + i * 24;
        uint64_t length = 0;
        for (uint32_t j = 0; j < 8; ++j) length |= (uint64_t)raw[8 + j] << (j * 8);
        uint32_t type = (uint32_t)raw[16] | ((uint32_t)raw[17] << 8) |
                        ((uint32_t)raw[18] << 16) | ((uint32_t)raw[19] << 24);
        if (type == 1) {
            if (length > ~0ULL - total) return 0;
            total += length;
        }
    }
    return total;
}

bool find_ram(uint64_t bytes, uint64_t& address) {
    address = align_up(KERNEL64_ADDRESS + KERNEL64_CAPACITY);
    for (uint32_t attempt = 0; attempt < 16; ++attempt) {
        if (address + bytes < address || address + bytes > 0x100000000ULL) return false;
        bool reserved = false;
        uint64_t next = address;
        for (uint32_t i = 0; i < sizeof RESERVED_RANGES / sizeof RESERVED_RANGES[0]; ++i) {
            uint64_t start = RESERVED_RANGES[i][0];
            uint64_t end = RESERVED_RANGES[i][1];
            if (ranges_overlap(address, bytes, start, end - start)) {
                reserved = true;
                if (align_up(end) > next) next = align_up(end);
            }
        }
        if (!reserved && memory_range_usable(memory_map(), address, bytes)) return true;
        if (next <= address) return false;
        address = next;
    }
    return false;
}

/// `used` bytes must be copied; the RAM disk gets `bytes`.
bool ram_copy_layout(Fat32Reader& fat, uint64_t& address, uint64_t& used, uint64_t& bytes) {
    uint64_t sectors = 0;
    if (!fat.used_sectors(sectors) || sectors > ~0ULL / 512) return false;
    used = sectors * 512;
    uint64_t limit = ram_size() / 2;
    if (limit > MAX_RAM_COPY) limit = MAX_RAM_COPY;
    if (used == 0 || used > limit) return false;
    uint64_t partition = fat.partition_sector_count() * 512;
    for (uint64_t room = RAM_DISK_ROOM; room != 0; room /= 2) {
        bytes = used + room < partition ? used + room : partition;
        if (bytes <= limit && find_ram(bytes, address)) return true;
    }
    bytes = used;
    return find_ram(bytes, address);
}

bool disk_read(void* context, uint64_t sector, uint8_t* output, uint32_t count) {
    return static_cast<Disk*>(context)->read(sector, output, count * 512);
}

bool bios_read(void*, uint64_t sector, uint8_t* output, uint32_t count) {
    while (count != 0) {
        uint32_t chunk = count < 127 ? count : 127;
        if (sector + chunk < sector || !bios_disk_read(sector, output, chunk)) return false;
        sector += chunk;
        output += chunk * 512;
        count -= chunk;
    }
    return true;
}

uint64_t bios_partition_sectors() {
    uint8_t sector[512];
    if (!bios_read(0, 0, sector, 1)) return 0;
    if (sector[510] != 0x55 || sector[511] != 0xaa) return 0;
    for (uint32_t index = 0; index < 4; ++index) {
        const uint8_t* entry = sector + 446 + index * 16;
        if (entry[4] != 0x0b && entry[4] != 0x0c) continue;
        uint32_t start = (uint32_t)entry[8] | ((uint32_t)entry[9] << 8) |
                         ((uint32_t)entry[10] << 16) | ((uint32_t)entry[11] << 24);
        uint32_t count = (uint32_t)entry[12] | ((uint32_t)entry[13] << 8) |
                         ((uint32_t)entry[14] << 16) | ((uint32_t)entry[15] << 24);
        if (start != 0 && count != 0) return (uint64_t)start + count;
    }
    return 0;
}

bool valid_image(const uint8_t* image, uint32_t size) {
    uint32_t last = size;
    while (last != 0 && image[last - 1] == 0) --last;
    if (last < 8) return false;
    // A new image starts with a jump over the offset of its end mark. Older
    // images, maybe the fallback or the recovery kernel, have only the mark.
    if (last >= 16 && image[0] == 0xe9 && image[1] == 0x0b && image[2] == 0 &&
        image[3] == 0 && image[4] == 0) {
        uint64_t end = 0;
        for (uint32_t i = 0; i < 8; ++i) end |= (uint64_t)image[8 + i] << (i * 8);
        if (end != (uint64_t)last - 8) return false;
    }
    uint64_t magic = 0;
    for (uint32_t i = 0; i < 8; ++i) magic |= (uint64_t)image[last - 8 + i] << (i * 8);
    return magic == IMAGE_MAGIC;
}

bool load_legacy(Disk& disk) {
    uint8_t* image = reinterpret_cast<uint8_t*>(KERNEL64_ADDRESS);
    if (!boot_layout_usable() ||
        disk.sector_count() < 1 + LEGACY_CAPACITY / 512 ||
        !disk.read(1, image, LEGACY_CAPACITY) || !valid_image(image, LEGACY_CAPACITY)) {
        return false;
    }
    *reinterpret_cast<volatile uint16_t*>(0x9004) = SET_LEGACY;
    return true;
}

bool load_set(Fat32Reader& fat, const char* folder, uint16_t selection,
              char* version) {
    char list_path[64];
    char kernel_path[64];
    if (!kernel_set_paths(folder, list_path, sizeof list_path,
                          kernel_path, sizeof kernel_path)) return false;

    uint8_t list_data[512];
    uint32_t list_size = 0;
    KernelSetInfo info;
    if (!fat.read_path(list_path, list_data, sizeof list_data, &list_size) ||
        !parse_kernel_set(list_data, list_size, info) ||
        info.size > KERNEL64_CAPACITY ||
        !memory_range_usable(memory_map(), KERNEL64_ADDRESS, info.size)) return false;
    uint8_t digest[32];
    uint32_t size = 0;
    uint8_t* image = reinterpret_cast<uint8_t*>(KERNEL64_ADDRESS);
    if (!fat.read_path(kernel_path, image, info.size, &size, digest) ||
        !kernel_set_matches(info, size, digest) || !valid_image(image, size)) return false;
    *reinterpret_cast<volatile uint16_t*>(0x9004) = selection;
    for (uint32_t i = 0; i < 40 && info.version[i]; ++i) version[i] = info.version[i];
    version[40] = 0;
    return true;
}

void report(Screen& screen, SerialPort& serial, const char* text);

void store32(uint8_t* output, uint32_t value) {
    for (uint32_t i = 0; i < 4; ++i) output[i] = (uint8_t)(value >> (i * 8));
}

void store64(uint8_t* output, uint64_t value) {
    for (uint32_t i = 0; i < 8; ++i) output[i] = (uint8_t)(value >> (i * 8));
}

void clear_handoff() {
    uint8_t* handoff = reinterpret_cast<uint8_t*>(RAM_HANDOFF_ADDRESS);
    for (uint32_t i = 0; i < RAM_HANDOFF_SIZE; ++i) handoff[i] = 0;
}

bool copy_bios_partition(Fat32Reader& fat, Screen& screen, SerialPort& serial) {
    uint64_t address = 0;
    uint64_t used = 0;
    uint64_t bytes = 0;
    uint64_t first_sector = fat.partition_first_sector();
    if (!ram_copy_layout(fat, address, used, bytes)) {
        report(screen, serial, "boot: BIOS disk is too large or has no safe RAM");
        return false;
    }
    uint64_t sectors = used / 512;
    if (address > 0xffffffffULL || sectors > 0xffffffffULL) return false;
    clear_handoff();
    report(screen, serial, "boot: copying BIOS disk to RAM");
    uint8_t* destination = reinterpret_cast<uint8_t*>(address);
    uint32_t done = 0;
    uint32_t calls = 0;
    while (done < sectors) {
        uint32_t remaining = (uint32_t)sectors - done;
        uint32_t chunk = remaining < 127 ? remaining : 127;
        if (!bios_read(0, first_sector + done, destination + (uint64_t)done * 512, chunk)) {
            clear_handoff();
            report(screen, serial, "boot: BIOS disk copy failed");
            return false;
        }
        done += chunk;
        if (++calls % 32 == 0) {
            serial.write_byte('.');
            char progress[] = "boot: copied     MiB";
            uint32_t mebibytes = done / 2048;
            for (uint32_t at = 16; at >= 13; --at) {
                progress[at] = (char)('0' + mebibytes % 10);
                mebibytes /= 10;
                if (mebibytes == 0) break;
            }
            screen.replaceCurrentLine(progress);
        }
    }
    for (uint64_t place = used; place < bytes; place += 4) {
        *reinterpret_cast<uint32_t*>((uint32_t)(address + place)) = 0;
    }
    uint8_t* handoff = reinterpret_cast<uint8_t*>(RAM_HANDOFF_ADDRESS);
    store64(handoff + 16, address);
    store64(handoff + 24, bytes);
    store64(handoff + 32, first_sector);
    store64(handoff + 40, bytes / 512);
    store64(handoff + 48, fat.partition_sector_count());
    store32(handoff + 8, RAM_HANDOFF_FLAG);
    store64(handoff, RAM_HANDOFF_MAGIC);
    serial.write_byte('\n');
    report(screen, serial, "boot: BIOS disk copied to RAM");
    return true;
}

void report(Screen& screen, SerialPort& serial, const char* text) {
    serial.write((char*)text);
    screen.printNewLine(text);
}

void report_bios_error(Screen& screen, SerialPort& serial) {
    uint8_t error = bios_disk_error();
    if (error == 2) {
        report(screen, serial, "boot: BIOS extended disk calls missing");
    } else if (error == 3) {
        report(screen, serial, "boot: BIOS disk read failed");
    } else if (error == 4) {
        report(screen, serial, "boot: invalid BIOS disk transfer");
    }
}

void report_set(Screen& screen, SerialPort& serial, const char* folder,
                const char* version) {
    char message[80] = "boot: ";
    uint32_t at = 6;
    for (uint32_t i = 0; folder[i] && at < 78; ++i) message[at++] = folder[i];
    message[at++] = ' ';
    for (uint32_t i = 0; version[i] && at < 79; ++i) message[at++] = version[i];
    message[at] = 0;
    report(screen, serial, message);
}

} // namespace

extern "C" void kernel_main() {
    SerialPort serial;
    serial.init();
    serial.write_word(0xDDD0);
    Screen screen;
    screen.init();
    screen.clear();
    clear_handoff();

    Disk disk;
    disk.init(0);
    Fat32Reader fat;
    Fat32Reader bios_fat;
    bool selected = false;
    bool ram_copy_needed = false;
    char version[41] = {0};
    bool mounted = disk.sector_count() != 0
        ? fat.mount_writable(&disk, disk_read, ata_write, disk.sector_count())
        : fat.mount(&disk, disk_read, disk.sector_count());
    bool layout_ok = mounted && boot_layout_usable();
    if (!mounted) {
        report(screen, serial, "boot: FAT32 mount failed; trying legacy kernel");
    } else if (!layout_ok) {
        report(screen, serial, "boot: E820 layout unusable; trying legacy kernel");
    }
    BootState boot_state;
    BootState* have_boot_state = 0;
    if (layout_ok && read_boot_state(fat, boot_state)) have_boot_state = &boot_state;
    Fat32File next_file;
    bool next_exists = layout_ok && fat.find("/MantOS/kernel/next/kernel.sys", next_file);
    BootSelection choice = boot_select(have_boot_state, next_exists && disk.sector_count() != 0,
                                       boot_state);
    if (layout_ok && have_boot_state && boot_state.trial == 2 && !next_exists &&
        disk.sector_count() != 0) {
        report(screen, serial, "boot: staged kernel is missing; rolling back");
        boot_state.trial = 4;
        ++boot_state.sequence;
        boot_state_write(fat, boot_state);
        choice = BOOT_ACTIVE;
    }
    if (layout_ok && next_exists && disk.sector_count() == 0) {
        report(screen, serial, "boot: next ignored: BIOS disk cannot persist updates");
    } else if (layout_ok && next_exists && !have_boot_state) {
        report(screen, serial, "boot: next ignored until installed with kernel install");
    }
    if (layout_ok && choice == BOOT_CANDIDATE) {
        report(screen, serial, "boot: trying kernel update once");
        if (boot_state.trial != 2 || boot_state.sequence == ~0ULL) {
            choice = BOOT_ACTIVE;
        } else {
            boot_state.trial = 3;
            ++boot_state.sequence;
            if (!boot_state_write(fat, boot_state)) {
                report(screen, serial, "boot: cannot record update; trying previous kernel");
                boot_state.trial = 4;
                ++boot_state.sequence;
                boot_state_write(fat, boot_state);
                choice = BOOT_ACTIVE;
            } else if (!load_set(fat, SLOT_FOLDERS[boot_state.candidate],
                                 slot_selection(boot_state.candidate) | SET_TRIAL, version)) {
                report(screen, serial, "boot: update missing or damaged; trying previous kernel");
                boot_state.trial = 4;
                ++boot_state.sequence;
                boot_state_write(fat, boot_state);
                choice = BOOT_ACTIVE;
            } else {
                selected = true;
                report_set(screen, serial, "next", version);
            }
        }
    }
    if (layout_ok && !selected) {
        if (choice == BOOT_ROLLBACK) {
            report(screen, serial, "boot: previous update failed; trying current kernel");
        }
        if (load_set(fat, SLOT_FOLDERS[boot_state.active], slot_selection(boot_state.active),
                     version)) {
            selected = true;
            report_set(screen, serial, "current", version);
        } else {
            report(screen, serial, "boot: current missing or damaged; trying fallback");
            if (load_set(fat, SLOT_FOLDERS[boot_state.fallback],
                         slot_selection(boot_state.fallback), version)) {
                selected = true;
                report_set(screen, serial, "fallback", version);
            } else {
                report(screen, serial, "boot: fallback missing or damaged; trying legacy kernel");
            }
        }
    } else if (!layout_ok) {
        report(screen, serial, "boot: no usable kernel sets; trying legacy kernel");
    }
    if (!selected) {
        report(screen, serial, "boot: reading the disk through the BIOS");
        uint64_t bios_sectors = bios_partition_sectors();
        if (bios_sectors == 0) report_bios_error(screen, serial);
        bool bios_mounted = bios_sectors != 0 &&
                            bios_fat.mount(0, bios_read, bios_sectors);
        if (!bios_mounted) report_bios_error(screen, serial);
        else report(screen, serial, "boot: BIOS disk mounted, loading the kernel");
        if (bios_mounted && boot_layout_usable()) {
            Fat32File bios_next;
            if (bios_fat.find("/MantOS/kernel/next/kernel.sys", bios_next)) {
                report(screen, serial, "boot: next ignored: BIOS disk cannot persist updates");
            }
            BootState bios_state;
            boot_select(read_boot_state(bios_fat, bios_state) ? &bios_state : 0, false, bios_state);
            if (load_set(bios_fat, SLOT_FOLDERS[bios_state.active],
                         slot_selection(bios_state.active), version)) {
                selected = true;
                ram_copy_needed = true;
                report_set(screen, serial, "current", version);
            } else if (load_set(bios_fat, SLOT_FOLDERS[bios_state.fallback],
                                slot_selection(bios_state.fallback), version)) {
                selected = true;
                ram_copy_needed = true;
                report_set(screen, serial, "fallback", version);
            }
        }
    }
    if (selected && ram_copy_needed && !copy_bios_partition(bios_fat, screen, serial)) {
        serial.write_word(0xDDD1);
        report(screen, serial, (char*)"boot: RAM disk unavailable; startup stopped");
        while (true) {}
    }
    if (!selected && !load_legacy(disk)) {
        serial.write_word(0xDDD1);
        report(screen, serial, (char*)"boot: no valid kernel; startup stopped");
        while (true) {}
    }

    graphics_probe(serial);
    prepare_long_mode();
    enter_long_mode(KERNEL64_ADDRESS);
    while (true) {}
}

