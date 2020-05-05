#include "MemoryManager.h"
#include "../libc/mem.h"
#include "../libc/mini_printf.h"


MemoryManager* MemoryManager::instance = 0;
MemoryManager* MemoryManager::getInstance(){
    return MemoryManager::instance;
}

MemoryManager::MemoryManager(){
    MemoryManager::instance = this;
}

MemoryManager* MemoryManager::init(){
    MemoryManager* ptr = (MemoryManager*) malloc(sizeof this);
    memory_copy((uint8_t*) this, (uint8_t*) ptr, sizeof this);
    MemoryManager::instance = ptr;
    return ptr;
}

uint32_t MemoryManager::reserveMemoryAddress(size_t size) {
    uint32_t pagesize = 0;
    while (pagesize < size) {
        pagesize += 4096;
    }
    this->freeaddress += pagesize;
    return this->freeaddress;
}


void MemoryManager::printMemoryInfo(Screen* screen){
    screen->printNewLine("Memory Info");
    char textbuf[128];
    uint32_t* num = (uint32_t*) 0x9100;
    for (int i=0;i<*num;i++) {
        meminfoPage *page = (meminfoPage *)( 0x9104+(i* (24)) );
        snprintf(textbuf, sizeof textbuf, "   Base%x %x Length%x %x |%x|%x ", page->base0, page->base1, page->length0,
                 page->length1,page->type,page->acpi);
        screen->printNewLine(textbuf);
    }




}