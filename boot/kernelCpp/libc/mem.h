#ifndef MEM_H
#define MEM_H

#include <stdint.h>
#include <stddef.h>


void memory_copy(uint8_t *source, uint8_t *dest, int nbytes);
void memset(uint8_t *dest, uint8_t val, uint32_t len);

void* malloc(size_t size);
void* calloc(size_t size);
void free (void* ptr);

#endif
