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
#include "BootMemory.h"


extern "C" void prepare_long_mode();
extern "C" void enter_long_mode(uint32_t kernel_address);

namespace {

const uint32_t KERNEL64_ADDRESS = 0x100000;
const uint32_t KERNEL64_CAPACITY = 0x1E0000;
const uint32_t LEGACY_CAPACITY = 512 * 1024;
const uint16_t SET_CURRENT = 1;
const uint16_t SET_FALLBACK = 2;
const uint16_t SET_LEGACY = 0;
const uint64_t IMAGE_MAGIC = 0x444e45534f544e4dULL;

const uint8_t* memory_map() {
    return reinterpret_cast<const uint8_t*>(0x94000);
}

bool boot_layout_usable() {
    return memory_range_usable(memory_map(), KERNEL64_ADDRESS, KERNEL64_CAPACITY) &&
           memory_range_usable(memory_map(), 0x2E0000, 0x20000);
}

bool disk_read(void* context, uint64_t sector, uint8_t* output) {
    return static_cast<Disk*>(context)->read(sector, output, 512);
}

bool valid_image(const uint8_t* image, uint32_t size) {
    uint32_t last = size;
    while (last != 0 && image[last - 1] == 0) --last;
    if (last < 8) return false;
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

void report(Screen& screen, SerialPort& serial, const char* text) {
    serial.write((char*)text);
    screen.printNewLine(text);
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

    Disk disk;
    disk.init(0);
    Fat32Reader fat;
    bool selected = false;
    char version[41] = {0};
    bool mounted = fat.mount(&disk, disk_read, disk.sector_count());
    bool layout_ok = mounted && boot_layout_usable();
    if (!mounted) {
        report(screen, serial, "boot: FAT32 mount failed; trying legacy kernel");
    } else if (!layout_ok) {
        report(screen, serial, "boot: E820 layout unusable; trying legacy kernel");
    }
    if (layout_ok) {
        if (load_set(fat, "current", SET_CURRENT, version)) {
            selected = true;
            report_set(screen, serial, "current", version);
        } else {
            report(screen, serial, "boot: current missing or damaged; trying fallback");
            if (load_set(fat, "fallback", SET_FALLBACK, version)) {
                selected = true;
                report_set(screen, serial, "fallback", version);
            } else {
                report(screen, serial, "boot: fallback missing or damaged; trying legacy kernel");
            }
        }
    } else {
        report(screen, serial, "boot: no usable kernel sets; trying legacy kernel");
    }
    if (!selected && !load_legacy(disk)) {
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

