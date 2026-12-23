#include <stdint.h>
#include <stddef.h>
#include "cpu/ports.h"
#include "drivers/Serialport.h"
#include "drivers/Screen.h"
#include "drivers/Disk.h"
#include "cpu/DescriptorTable.h"
#include "drivers/Keyboard.h"
#include "cpu/InterruptHandler.h"
#include "Timer.h"
#include "Kernel.h"
#include "libc/mem.h"
#include "KernelShell.h"
#include "libc/mini_printf.h"
#include "MemoryManager.h"
#include "Graphics.h"
#include "Fat32.h"
#include "KernelSet.h"


 extern "C" void prepare_long_mode();
extern "C" void enter_long_mode(uint32_t kernel_address);

namespace {

const uint32_t KERNEL64_ADDRESS = 0x100000;
const uint32_t KERNEL64_CAPACITY = 0x700000;
const uint32_t STAGING_ADDRESS = 0x2000000;
const uint32_t LEGACY_CAPACITY = 512 * 1024;
const uint16_t SET_CURRENT = 1;
const uint16_t SET_FALLBACK = 2;
const uint16_t SET_LEGACY = 0;
const uint64_t IMAGE_MAGIC = 0x444e45534f544e4dULL;

struct MemoryEntry {
    uint64_t base;
    uint64_t length;
    uint32_t type;
};

uint64_t read64(const uint8_t* data) {
    uint64_t value = 0;
    for (uint32_t i = 0; i < 8; ++i) value |= (uint64_t)data[i] << (i * 8);
    return value;
}

bool ranges_overlap(uint64_t left, uint64_t left_size,
                    uint64_t right, uint64_t right_size) {
    return left < right + right_size && right < left + left_size;
}

bool memory_range_usable(uint64_t start, uint64_t size) {
    const uint8_t* count_pointer = reinterpret_cast<const uint8_t*>(0x9100);
    uint32_t count = (uint32_t)count_pointer[0] | ((uint32_t)count_pointer[1] << 8);
    if (count == 0 || count > 128 || size == 0 || start + size < start) return false;
    uint64_t cursor = start;
    const uint64_t end = start + size;
    while (cursor < end) {
        bool found = false;
        uint64_t next = cursor;
        for (uint32_t i = 0; i < count; ++i) {
            const uint8_t* raw = reinterpret_cast<const uint8_t*>(0x9104 + i * 24);
            uint64_t base = read64(raw);
            uint64_t length = read64(raw + 8);
            uint32_t type = (uint32_t)raw[16] | ((uint32_t)raw[17] << 8) |
                            ((uint32_t)raw[18] << 16) | ((uint32_t)raw[19] << 24);
            if (length == 0 || base + length < base) return false;
            if (type != 1 && ranges_overlap(start, size, base, length)) return false;
            if (type == 1 && base <= cursor && base + length > cursor) {
                if (base + length > next) next = base + length;
                found = true;
            }
        }
        if (!found || next <= cursor) return false;
        cursor = next > end ? end : next;
    }
    return true;
}

bool disk_read(void* context, uint64_t sector, uint8_t* output) {
    return static_cast<Disk*>(context)->read(sector, output, 512);
}

void copy_memory(uint8_t* destination, const uint8_t* source, uint32_t size) {
    for (uint32_t i = 0; i < size; ++i) destination[i] = source[i];
}

bool valid_image(const uint8_t* image, uint32_t size) {
    uint32_t last = size;
    while (last != 0 && image[last - 1] == 0) --last;
    if (last < 8) return false;
    uint64_t magic = 0;
    for (uint32_t i = 0; i < 8; ++i) magic |= (uint64_t)image[last - 8 + i] << (i * 8);
    return magic == IMAGE_MAGIC;
}

bool load_legacy(Disk& disk, uint8_t* staging) {
    if (!memory_range_usable(KERNEL64_ADDRESS, LEGACY_CAPACITY) ||
        !memory_range_usable(STAGING_ADDRESS, LEGACY_CAPACITY) ||
        disk.sector_count() < 1 + LEGACY_CAPACITY / 512 ||
        !disk.read(1, staging, LEGACY_CAPACITY) || !valid_image(staging, LEGACY_CAPACITY)) {
        return false;
    }
    copy_memory(reinterpret_cast<uint8_t*>(KERNEL64_ADDRESS), staging, LEGACY_CAPACITY);
    *reinterpret_cast<volatile uint16_t*>(0x9004) = SET_LEGACY;
    return true;
}

bool load_set(Fat32Reader& fat, const char* folder, uint16_t selection,
              uint8_t* staging, char* version) {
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
        !memory_range_usable(STAGING_ADDRESS, info.size)) return false;
    uint8_t digest[32];
    uint32_t size = 0;
    if (!fat.read_path(kernel_path, staging, KERNEL64_CAPACITY, &size, digest) ||
        !kernel_set_matches(info, size, digest)) return false;
    copy_memory(reinterpret_cast<uint8_t*>(KERNEL64_ADDRESS), staging, size);
    *reinterpret_cast<volatile uint16_t*>(0x9004) = selection;
    for (uint32_t i = 0; i < 40 && info.version[i]; ++i) version[i] = info.version[i];
    version[40] = 0;
    return true;
}

void report(Screen& screen, SerialPort& serial, char* text) {
    serial.write(text);
    screen.printNewLine(text);
}

} // namespace

extern "C" void kernel_main() {
    SerialPort serial;
    serial.init();
    serial.write_word(0xDDD0);
    Screen screen;
    screen.init();
    screen.clear();

    Disk disk;
    disk.init(0);
    Fat32Reader fat;
    uint8_t* staging = reinterpret_cast<uint8_t*>(STAGING_ADDRESS);
    bool selected = false;
    char version[41] = {0};
    if (fat.mount(&disk, disk_read, disk.sector_count()) &&
        memory_range_usable(KERNEL64_ADDRESS, KERNEL64_CAPACITY) &&
        memory_range_usable(STAGING_ADDRESS, KERNEL64_CAPACITY) &&
        memory_range_usable(0x900000, 0x10000)) {
        if (load_set(fat, "current", SET_CURRENT, staging, version)) {
            selected = true;
            char message[80] = "boot: current ";
            uint32_t at = 14;
            for (uint32_t i = 0; version[i] && at < 79; ++i) message[at++] = version[i];
            message[at] = 0;
            report(screen, serial, message);
        } else {
            report(screen, serial, (char*)"boot: current damaged; trying fallback");
            if (load_set(fat, "fallback", SET_FALLBACK, staging, version)) {
                selected = true;
                char message[80] = "boot: fallback ";
                uint32_t at = 15;
                for (uint32_t i = 0; version[i] && at < 79; ++i) message[at++] = version[i];
                message[at] = 0;
                report(screen, serial, message);
            } else {
                report(screen, serial, (char*)"boot: fallback damaged; trying legacy kernel");
            }
        }
    } else {
        report(screen, serial, (char*)"boot: no usable kernel sets; trying legacy kernel");
    }
    if (!selected && !load_legacy(disk, staging)) {
        serial.write_word(0xDDD1);
        report(screen, serial, (char*)"boot: no valid kernel; startup stopped");
        while (true) {}
    }

    graphics_probe();
    prepare_long_mode();
    enter_long_mode(KERNEL64_ADDRESS);
    while (true) {}
}

Kernel* Kernel::instance = 0;
Kernel* Kernel::getInstance(){
    return Kernel::instance;
}

Kernel::Kernel(){
    Kernel::instance = this;
    this->init();
}

void Kernel::init(){

    // initialize Basic Stuff
    this->screen.init();
    this->serialport.init();
    this->desctable.init(&screen);
    this->desctable.init_gdt();
    this->desctable.init_idt();
    this->interruptHandler.init(&screen);
    // start listening to interrupts
    this->interruptHandler.setIgnoreInterrupts(false);

    this->timer.init(&interruptHandler);


    // GDT, interrupts, timer now sets

    this->keyboard.init(&interruptHandler);


    // print Logo
    this->screen.printNewLine("");
    this->screen.printNewLine(Logo1);
    this->screen.printNewLine(Logo2);
    this->screen.printNewLine(Logo3);
    this->screen.printNewLine("");

    this->screen.printNewLine("initialising Serial Port");
    this->serialport.init();


    uint8_t *readbyteP;
    readbyteP = (uint8_t*) 0x9002;
    uint8_t STARTDEVICE = *readbyteP;


    if (STARTDEVICE>=0x80 && STARTDEVICE<=0x83){
        screen.printNewLine("boot device hooked");

        uint8_t buffer[512];
        disk.init(0);
        disk.read(0x200,buffer,sizeof buffer);
        //for (int i=0;i<512;i++)
            //serialport.write_byte(buffer[i]);
    }else{
        screen.printNewLine("cannot find boot device");
    }


    asm volatile ("int $0x3");
    asm volatile ("int $0x4");


    KernelShell ks = KernelShell();
    ks.init();
    this->keyboard.setKeyHandler(&ks);
    ks.executeCommand("meminfo");

    while (true);
}


void *operator new(size_t size)
{
    return calloc(size);
}

void *operator new[](size_t size)
{
    return calloc(size);
}

void operator delete(void *p)
{
    free(p);
}

void operator delete[](void *p)
{
    free(p);
}

