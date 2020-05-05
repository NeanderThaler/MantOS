#include "mem.h"
#include "../kernel/MemoryManager.h"

void memory_copy(uint8_t *source, uint8_t *dest, int nbytes) {
    int i;
    for (i = 0; i < nbytes; i++) {
        *(dest + i) = *(source + i);
    }
}

void memset(uint8_t *dest, uint8_t val, uint32_t len) {
    uint8_t *temp = (uint8_t *)dest;
    for ( ; len != 0; len--) *temp++ = val;
}

void* malloc(size_t size) {
    uint32_t ret = MemoryManager::getInstance()->reserveMemoryAddress(size);
    return (void*)ret;
}

void* calloc(size_t size){
    void* ptr = malloc(size);
    for(int i=0;i<size;i++)
        *(((uint8_t* )ptr)+i)=0x00;

    return ptr;
}

void free (void* ptr){

}
