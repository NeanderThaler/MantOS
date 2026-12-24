#ifndef SHA256_H
#define SHA256_H

#include <stdint.h>

class Sha256 {
  public:
    Sha256();
    void update(const uint8_t* data, uint32_t size);
    void finish(uint8_t digest[32]);

  private:
    uint32_t state[8];
    uint64_t bytes;
    uint8_t block[64];
    uint32_t used;
    void transform(const uint8_t* block);
};

#endif
