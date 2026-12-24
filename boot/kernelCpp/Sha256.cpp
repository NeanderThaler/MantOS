#include "Sha256.h"

namespace {

uint32_t rotate(uint32_t value, uint32_t bits) {
    return (value >> bits) | (value << (32 - bits));
}

uint32_t load_word(const uint8_t* data) {
    return ((uint32_t)data[0] << 24) | ((uint32_t)data[1] << 16) |
           ((uint32_t)data[2] << 8) | data[3];
}

void store_word(uint8_t* output, uint32_t value) {
    output[0] = (uint8_t)(value >> 24);
    output[1] = (uint8_t)(value >> 16);
    output[2] = (uint8_t)(value >> 8);
    output[3] = (uint8_t)value;
}

} // namespace

Sha256::Sha256()
    : state{0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
            0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19},
      bytes(0), block{}, used(0) {}

void Sha256::transform(const uint8_t* input) {
    static const uint32_t constants[64] = {
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5,
        0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
        0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
        0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
        0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3,
        0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5,
        0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
        0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2};
    uint32_t words[64];
    for (uint32_t i = 0; i < 16; ++i) {
        words[i] = load_word(input + i * 4);
    }
    for (uint32_t i = 16; i < 64; ++i) {
        uint32_t s0 = rotate(words[i - 15], 7) ^ rotate(words[i - 15], 18) ^
                      (words[i - 15] >> 3);
        uint32_t s1 = rotate(words[i - 2], 17) ^ rotate(words[i - 2], 19) ^
                      (words[i - 2] >> 10);
        words[i] = words[i - 16] + s0 + words[i - 7] + s1;
    }
    uint32_t a = state[0], b = state[1], c = state[2], d = state[3];
    uint32_t e = state[4], f = state[5], g = state[6], h = state[7];
    for (uint32_t i = 0; i < 64; ++i) {
        uint32_t sum1 = rotate(e, 6) ^ rotate(e, 11) ^ rotate(e, 25);
        uint32_t choose = (e & f) ^ (~e & g);
        uint32_t first = h + sum1 + choose + constants[i] + words[i];
        uint32_t sum0 = rotate(a, 2) ^ rotate(a, 13) ^ rotate(a, 22);
        uint32_t majority = (a & b) ^ (a & c) ^ (b & c);
        uint32_t second = sum0 + majority;
        h = g;
        g = f;
        f = e;
        e = d + first;
        d = c;
        c = b;
        b = a;
        a = first + second;
    }
    state[0] += a;
    state[1] += b;
    state[2] += c;
    state[3] += d;
    state[4] += e;
    state[5] += f;
    state[6] += g;
    state[7] += h;
}

void Sha256::update(const uint8_t* data, uint32_t size) {
    bytes += size;
    while (size != 0) {
        uint32_t amount = 64 - used;
        if (amount > size) {
            amount = size;
        }
        for (uint32_t i = 0; i < amount; ++i) {
            block[used + i] = data[i];
        }
        used += amount;
        data += amount;
        size -= amount;
        if (used == 64) {
            transform(block);
            used = 0;
        }
    }
}

void Sha256::finish(uint8_t digest[32]) {
    uint64_t bits = bytes * 8;
    block[used++] = 0x80;
    if (used > 56) {
        while (used < 64) {
            block[used++] = 0;
        }
        transform(block);
        used = 0;
    }
    while (used < 56) {
        block[used++] = 0;
    }
    for (uint32_t i = 0; i < 8; ++i) {
        block[56 + i] = (uint8_t)(bits >> (56 - i * 8));
    }
    transform(block);
    for (uint32_t i = 0; i < 8; ++i) {
        store_word(digest + i * 4, state[i]);
    }
}
