//! The cryptography of the WPA2 handshake: SHA-1, HMAC-SHA1, the 802.11i PRF
//! and AES-128 key unwrap (RFC 3394).

#[derive(Clone, Copy)]
struct Sha1 {
    state: [u32; 5],
    block: [u8; 64],
    length: u64,
}

impl Sha1 {
    const NEW: Self = Self {
        state: [
            0x6745_2301,
            0xefcd_ab89,
            0x98ba_dcfe,
            0x1032_5476,
            0xc3d2_e1f0,
        ],
        block: [0; 64],
        length: 0,
    };

    fn update(&mut self, data: &[u8]) {
        for &byte in data {
            self.block[(self.length % 64) as usize] = byte;
            self.length += 1;
            if self.length % 64 == 0 {
                self.compress();
            }
        }
    }

    fn finish(mut self) -> [u8; 20] {
        let bits = self.length * 8;
        self.update(&[0x80]);
        while self.length % 64 != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut digest = [0; 20];
        for (bytes, word) in digest.chunks_exact_mut(4).zip(self.state) {
            bytes.copy_from_slice(&word.to_be_bytes());
        }
        digest
    }

    fn compress(&mut self) {
        let mut w = [0u32; 80];
        for (word, bytes) in w.iter_mut().zip(self.block.chunks_exact(4)) {
            *word = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = self.state;
        for (i, &word) in w.iter().enumerate() {
            let (f, k) = match i / 20 {
                0 => ((b & c) | (!b & d), 0x5a82_7999),
                1 => (b ^ c ^ d, 0x6ed9_eba1),
                2 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
                _ => (b ^ c ^ d, 0xca62_c1d6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            (a, b, c, d, e) = (next, a, b.rotate_left(30), c, d);
        }
        for (state, value) in self.state.iter_mut().zip([a, b, c, d, e]) {
            *state = state.wrapping_add(value);
        }
    }
}

/// HMAC-SHA1 of the concatenation of `parts`.
pub fn hmac_sha1(key: &[u8], parts: &[&[u8]]) -> [u8; 20] {
    let mut block = [0; 64];
    if key.len() > block.len() {
        let mut hash = Sha1::NEW;
        hash.update(key);
        block[..20].copy_from_slice(&hash.finish());
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha1::NEW;
    inner.update(&block.map(|byte| byte ^ 0x36));
    for part in parts {
        inner.update(part);
    }
    let mut outer = Sha1::NEW;
    outer.update(&block.map(|byte| byte ^ 0x5c));
    outer.update(&inner.finish());
    outer.finish()
}

/// The pseudo-random function of IEEE 802.11i; fills all of `output`.
pub fn prf(key: &[u8], label: &[u8], data: &[u8], output: &mut [u8]) {
    for (counter, chunk) in output.chunks_mut(20).enumerate() {
        let hash = hmac_sha1(key, &[label, &[0], data, &[counter as u8]]);
        chunk.copy_from_slice(&hash[..chunk.len()]);
    }
}

const fn xtime(x: u8) -> u8 {
    (x << 1) ^ if x & 0x80 != 0 { 0x1b } else { 0 }
}

const fn sbox() -> [u8; 256] {
    let mut table = [0x63; 256];
    // p runs through all powers of 3 in GF(2^8), q is always its inverse.
    let (mut p, mut q) = (1u8, 1u8);
    loop {
        p ^= xtime(p);
        q ^= q << 1;
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 0x09;
        }
        table[p as usize] =
            q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4) ^ 0x63;
        if p == 1 {
            return table;
        }
    }
}

const fn invert(table: [u8; 256]) -> [u8; 256] {
    let mut inverse = [0; 256];
    let mut i = 0;
    while i < 256 {
        inverse[table[i] as usize] = i as u8;
        i += 1;
    }
    inverse
}

static SBOX: [u8; 256] = sbox();
static INVERSE_SBOX: [u8; 256] = invert(sbox());

type RoundKeys = [[u8; 16]; 11];

fn expand(key: &[u8; 16]) -> RoundKeys {
    let mut keys = [*key; 11];
    let mut round_constant = 1;
    for round in 1..keys.len() {
        let last = keys[round - 1];
        let mut word = [last[13], last[14], last[15], last[12]].map(|b| SBOX[usize::from(b)]);
        word[0] ^= round_constant;
        for i in 0..16 {
            word[i % 4] ^= last[i];
            keys[round][i] = word[i % 4];
        }
        round_constant = xtime(round_constant);
    }
    keys
}

fn add(state: &mut [u8; 16], key: &[u8; 16]) {
    for (byte, key) in state.iter_mut().zip(key) {
        *byte ^= key;
    }
}

fn multiply(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0;
    while b != 0 {
        if b & 1 != 0 {
            product ^= a;
        }
        a = xtime(a);
        b >>= 1;
    }
    product
}

/// MixColumns or its inverse, depending on the coefficients.
fn mix(state: &mut [u8; 16], factors: [u8; 4]) {
    for column in state.chunks_exact_mut(4) {
        let old = [column[0], column[1], column[2], column[3]];
        for (row, byte) in column.iter_mut().enumerate() {
            *byte = (0..4).fold(0, |sum, i| sum ^ multiply(old[(row + i) % 4], factors[i]));
        }
    }
}

fn decrypt(keys: &RoundKeys, mut state: [u8; 16]) -> [u8; 16] {
    add(&mut state, &keys[10]);
    for round in (0..10).rev() {
        // InvShiftRows and InvSubBytes
        let old = state;
        for (i, byte) in state.iter_mut().enumerate() {
            *byte = INVERSE_SBOX[usize::from(old[(i + 16 - 4 * (i % 4)) % 16])];
        }
        add(&mut state, &keys[round]);
        if round > 0 {
            mix(&mut state, [14, 11, 13, 9]);
        }
    }
    state
}

const WRAP_CHECK: u64 = 0xa6a6_a6a6_a6a6_a6a6;

/// Undoes the AES key wrap of RFC 3394 and returns the length of the plain
/// data, 8 bytes less than `wrapped`. `output` is garbage if this fails.
pub fn unwrap(kek: &[u8; 16], wrapped: &[u8], output: &mut [u8]) -> Option<usize> {
    if wrapped.len() < 24 || wrapped.len() % 8 != 0 {
        return None;
    }
    let length = wrapped.len() - 8;
    let plain = output.get_mut(..length)?;
    plain.copy_from_slice(&wrapped[8..]);
    let mut check = u64::from_be_bytes(wrapped[..8].try_into().ok()?);
    let keys = expand(kek);
    let blocks = length / 8;
    for pass in (0..6).rev() {
        for i in (0..blocks).rev() {
            let step = (blocks * pass + i + 1) as u64;
            let half = &mut plain[8 * i..8 * i + 8];
            let mut block = [0; 16];
            block[..8].copy_from_slice(&(check ^ step).to_be_bytes());
            block[8..].copy_from_slice(half);
            let block = decrypt(&keys, block);
            check = u64::from_be_bytes(block[..8].try_into().ok()?);
            half.copy_from_slice(&block[8..]);
        }
    }
    (check == WRAP_CHECK).then_some(length)
}

#[cfg(test)]
extern crate std;
#[cfg(test)]
use std::vec::Vec;

/// The access point's direction, which only the tests need.
#[cfg(test)]
pub fn wrap(kek: &[u8; 16], plain: &[u8]) -> Vec<u8> {
    let keys = expand(kek);
    let mut output = [&[0; 8], plain].concat();
    let mut check = WRAP_CHECK;
    let blocks = plain.len() / 8;
    for pass in 0..6 {
        for i in 0..blocks {
            let mut block = [0; 16];
            block[..8].copy_from_slice(&check.to_be_bytes());
            block[8..].copy_from_slice(&output[8 + 8 * i..16 + 8 * i]);
            let block = encrypt(&keys, block);
            check =
                u64::from_be_bytes(block[..8].try_into().unwrap()) ^ (blocks * pass + i + 1) as u64;
            output[8 + 8 * i..16 + 8 * i].copy_from_slice(&block[8..]);
        }
    }
    output[..8].copy_from_slice(&check.to_be_bytes());
    output
}

#[cfg(test)]
fn encrypt(keys: &RoundKeys, mut state: [u8; 16]) -> [u8; 16] {
    add(&mut state, &keys[0]);
    for round in 1..11 {
        // SubBytes and ShiftRows
        let old = state;
        for (i, byte) in state.iter_mut().enumerate() {
            *byte = SBOX[usize::from(old[(i + 4 * (i % 4)) % 16])];
        }
        if round < 10 {
            mix(&mut state, [2, 3, 1, 1]);
        }
        add(&mut state, &keys[round]);
    }
    state
}

#[cfg(test)]
pub(super) fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{vec, vec::Vec};

    fn sha1(data: &[u8]) -> Vec<u8> {
        let mut hash = Sha1::NEW;
        hash.update(data);
        hash.finish().to_vec()
    }

    #[test]
    fn sha1_matches_fips_180_vectors() {
        assert_eq!(sha1(b""), hex("da39a3ee5e6b4b0d3255bfef95601890afd80709"));
        assert_eq!(
            sha1(b"abc"),
            hex("a9993e364706816aba3e25717850c26c9cd0d89d")
        );
        assert_eq!(
            sha1(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            hex("84983e441c3bd26ebaae4aa1f95129e5e54670f1")
        );
        assert_eq!(
            sha1(&vec![b'a'; 1_000_000]),
            hex("34aa973cd4c4daa4f61eeb2bdbad27316534016f")
        );
    }

    #[test]
    fn hmac_sha1_matches_rfc_2202() {
        let counting: Vec<u8> = (1..=25).collect();
        let long = [0xaa; 80];
        let cases: [(&[u8], &[u8], &str); 7] = [
            (
                &[0x0b; 20],
                b"Hi There",
                "b617318655057264e28bc0b6fb378c8ef146be00",
            ),
            (
                b"Jefe",
                b"what do ya want for nothing?",
                "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79",
            ),
            (
                &[0xaa; 20],
                &[0xdd; 50],
                "125d7342b9ac11cd91a39af48aa17b4f63f175d3",
            ),
            (
                &counting,
                &[0xcd; 50],
                "4c9007f4026250c6bc8414f9bf50c86c2d7235da",
            ),
            (
                &[0x0c; 20],
                b"Test With Truncation",
                "4c1a03424b55e07fe7f27be1d58bb9324a9a5a04",
            ),
            (
                &long,
                b"Test Using Larger Than Block-Size Key - Hash Key First",
                "aa4ae5e15272d00e95705637ce8a3b55ed402112",
            ),
            (
                &long,
                b"Test Using Larger Than Block-Size Key and Larger Than One Block-Size Data",
                "e8e99d0f45237d786d6bbaa7965c7808bbff1a91",
            ),
        ];
        for (key, data, digest) in cases {
            assert_eq!(hmac_sha1(key, &[data]).to_vec(), hex(digest));
        }
    }

    #[test]
    fn prf_matches_ieee_802_11i_annex_vectors() {
        let cases: [(&[u8], &[u8], &str); 3] = [
            (
                &[0x0b; 20],
                b"Hi There",
                "bcd4c650b30b9684951829e0d75f9d54b862175ed9f00606e17d8da35402ffee\
                 75df78c3d31e0f889f012120c0862beb67753e7439ae242edb8373698356cf5a",
            ),
            (
                b"Jefe",
                b"what do ya want for nothing?",
                "51f4de5b33f249adf81aeb713a3c20f4fe631446fabdfa58244759ae58ef9009\
                 a99abf4eac2ca5fa87e692c440eb40023e7babb206d61de7b92f41529092b8fc",
            ),
            (
                &[0xaa; 20],
                &[0xdd; 50],
                "e1ac546ec4cb636f9976487be5c86be17a0252ca5d8d8df12cfb0473525249ce\
                 9dd8d177ead710bc9b590547239107aef7b4abd43d87f0a68f1cbd9e2b6f7607",
            ),
        ];
        for (key, data, expected) in cases {
            let mut output = [0; 64];
            prf(key, b"prefix", data, &mut output);
            assert_eq!(output.to_vec(), hex(expected));
        }
    }

    #[test]
    fn aes_matches_fips_197_and_rfc_3394() {
        let key: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
        let data = hex("00112233445566778899aabbccddeeff");
        let cipher = hex("69c4e0d86a7b0430d8cdb78070b4c55a");
        let keys = expand(&key);
        assert_eq!(
            encrypt(&keys, data.clone().try_into().unwrap()).to_vec(),
            cipher
        );
        assert_eq!(decrypt(&keys, cipher.try_into().unwrap()).to_vec(), data);

        let wrapped = hex("1fa68b0a8112b447aef34bd8fb5a7b829d3e862371d2cfe5");
        assert_eq!(wrap(&key, &data), wrapped);
        let mut plain = [0; 16];
        assert_eq!(unwrap(&key, &wrapped, &mut plain), Some(16));
        assert_eq!(plain.to_vec(), data);

        let mut damaged = wrapped.clone();
        damaged[20] ^= 1;
        assert_eq!(unwrap(&key, &damaged, &mut plain), None);
        for length in 0..wrapped.len() {
            assert_eq!(unwrap(&key, &wrapped[..length], &mut plain), None);
        }
        assert_eq!(unwrap(&key, &wrapped, &mut plain[..15]), None);
    }
}
