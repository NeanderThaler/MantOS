#ifndef MANTOS_MEMORYMANAGER_H
#define MANTOS_MEMORYMANAGER_H

#include <stdint.h>
#include <stddef.h>
#include "../drivers/Screen.h"

typedef struct meminfoPage{
    uint32_t base0;
    uint32_t base1;
    uint32_t length0;
    uint32_t length1;
    uint32_t type;
    uint32_t acpi;
} __attribute__((packed));

class MemoryManager {

    private:
        static MemoryManager* instance;
        uint32_t freeaddress = 0x200000;
    public:
        MemoryManager();
        MemoryManager* init();
        static MemoryManager* getInstance();
        uint32_t reserveMemoryAddress(size_t size);
        void printMemoryInfo(Screen*);


};


#endif //MANTOS_MEMORYMANAGER_H
