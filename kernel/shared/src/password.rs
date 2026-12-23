//! Password hashing and the strict `/MantOS/conf/password.yml` record.
//! This file is included by the SDK as well as the kernel.
pub const PATH: &str = "/MantOS/conf/password.yml";
pub const ITERATIONS: u32 = 20_000;
pub const MAX_PASSWORD: usize = 128;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record { pub iterations: u32, pub salt: [u8; 16], pub hash: [u8; 32] }
#[derive(Clone, Copy)]
pub struct Sha256 { state: [u32; 8], buffer: [u8; 64], used: usize, length: u64 }
impl Sha256 {
    pub fn new() -> Self {
        Self { state: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
            0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19], buffer: [0; 64], used: 0, length: 0 }
    }
    pub fn update(&mut self, mut input: &[u8]) {
        self.length = self.length.wrapping_add(input.len() as u64);
        if self.used != 0 {
            let take = (64 - self.used).min(input.len());
            self.buffer[self.used..self.used + take].copy_from_slice(&input[..take]);
            self.used += take;
            input = &input[take..];
            if self.used == 64 {
                let block = self.buffer;
                self.state = Self::compress(self.state, &block);
                self.used = 0;
            }
        }
        while input.len() >= 64 {
            let block: &[u8; 64] = input[..64].try_into().unwrap();
            self.state = Self::compress(self.state, block);
            input = &input[64..];
        }
        if !input.is_empty() {
            self.buffer[..input.len()].copy_from_slice(input);
            self.used = input.len();
        }
    }
    pub fn finish(mut self, output: &mut [u8; 32]) {
        let bits = self.length.wrapping_mul(8);
        self.buffer[self.used] = 0x80;
        self.used += 1;
        if self.used > 56 {
            self.buffer[self.used..].fill(0);
            let block = self.buffer;
            self.state = Self::compress(self.state, &block);
            self.used = 0;
        }
        self.buffer[self.used..56].fill(0);
        self.buffer[56..].copy_from_slice(&bits.to_be_bytes());
        let block = self.buffer;
        self.state = Self::compress(self.state, &block);
        for (word, bytes) in self.state.iter().zip(output.chunks_exact_mut(4)) {
            bytes.copy_from_slice(&word.to_be_bytes());
        }
    }
    fn compress(mut state: [u32; 8], block: &[u8; 64]) -> [u32; 8] {
        const K: [u32; 64] = [
            0x428a2f98,0x71374491,0xb5c0fbcf,0xe9b5dba5,0x3956c25b,0x59f111f1,0x923f82a4,0xab1c5ed5,0xd807aa98,0x12835b01,0x243185be,0x550c7dc3,0x72be5d74,0x80deb1fe,0x9bdc06a7,0xc19bf174,
            0xe49b69c1,0xefbe4786,0x0fc19dc6,0x240ca1cc,0x2de92c6f,0x4a7484aa,0x5cb0a9dc,0x76f988da,0x983e5152,0xa831c66d,0xb00327c8,0xbf597fc7,0xc6e00bf3,0xd5a79147,0x06ca6351,0x14292967,
            0x27b70a85,0x2e1b2138,0x4d2c6dfc,0x53380d13,0x650a7354,0x766a0abb,0x81c2c92e,0x92722c85,0xa2bfe8a1,0xa81a664b,0xc24b8b70,0xc76c51a3,0xd192e819,0xd6990624,0xf40e3585,0x106aa070,
            0x19a4c116,0x1e376c08,0x2748774c,0x34b0bcb5,0x391c0cb3,0x4ed8aa4a,0x5b9cca4f,0x682e6ff3,0x748f82ee,0x78a5636f,0x84c87814,0x8cc70208,0x90befffa,0xa4506ceb,0xbef9a3f7,0xc67178f2,
        ];
        let mut w = [0u32; 64];
        for (word, bytes) in w.iter_mut().zip(block.chunks_exact(4)) {
            *word = u32::from_be_bytes(bytes.try_into().unwrap());
        }
        for i in 16..64 {
            let x = w[i - 15];
            let y = w[i - 2];
            let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
            let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a,mut b,mut c,mut d,mut e,mut f,mut g,mut h] = state;
        macro_rules! round {
            ($i:expr) => {{
                let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
                let ch = (e & f) ^ (!e & g);
                let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[$i]).wrapping_add(w[$i]);
                let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
                let maj = (a & b) ^ (a & c) ^ (b & c);
                let t2 = s0.wrapping_add(maj);
                h=g; g=f; f=e; e=d.wrapping_add(t1); d=c; c=b; b=a; a=t1.wrapping_add(t2);
            }};
        }
        macro_rules! rounds {
            ($($i:expr),*) => {$(round!($i);)*};
        }
        rounds!(0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,
            16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,
            32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,
            48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63);
        for (word, value) in state.iter_mut().zip([a,b,c,d,e,f,g,h]) {
            *word = word.wrapping_add(value);
        }
        state
    }
}
pub fn sha256(input: &[u8], output: &mut [u8; 32]) {
    let mut hash = Sha256::new();
    hash.update(input);
    hash.finish(output);
}
pub fn hmac(key: &[u8], input: &[u8], output: &mut [u8; 32]) {
    let mut normalized = [0u8; 64];
    if key.len() > 64 { sha256(key, &mut normalized[..32].try_into().unwrap()); }
    else { normalized[..key.len()].copy_from_slice(key); }
    let mut inner = Sha256::new();
    let mut pad = [0x36u8; 64];
    for (p, k) in pad.iter_mut().zip(normalized) { *p ^= k; }
    inner.update(&pad);
    inner.update(input);
    let mut inner_hash = [0u8; 32];
    inner.finish(&mut inner_hash);
    let mut outer = Sha256::new();
    for p in &mut pad { *p ^= 0x36 ^ 0x5c; }
    outer.update(&pad);
    outer.update(&inner_hash);
    outer.finish(output);
}
struct Hmac { inner: Sha256, outer: Sha256 }

impl Hmac {
    fn new(key: &[u8]) -> Self {
        let mut normalized = [0u8; 64];
        if key.len() > 64 { sha256(key, &mut normalized[..32].try_into().unwrap()); }
        else { normalized[..key.len()].copy_from_slice(key); }
        let mut inner = Sha256::new();
        let mut outer = Sha256::new();
        let mut pad = [0x36u8; 64];
        for (p, k) in pad.iter_mut().zip(normalized) { *p ^= k; }
        inner.update(&pad);
        for p in &mut pad { *p ^= 0x36 ^ 0x5c; }
        outer.update(&pad);
        Self { inner, outer }
    }

    fn hash_salt(&self, salt: &[u8], output: &mut [u8; 32]) {
        let mut inner = self.inner;
        inner.update(salt);
        inner.update(&1u32.to_be_bytes());
        let mut inner_hash = [0u8; 32];
        inner.finish(&mut inner_hash);
        let mut outer = self.outer;
        outer.update(&inner_hash);
        outer.finish(output);
    }

    #[inline(never)]
    fn hash(&self, input: &[u8], output: &mut [u8; 32]) {
        assert!(input.len() <= 32);
        let mut inner = self.inner;
        let mut block = [0u8; 64];
        block[..input.len()].copy_from_slice(input);
        block[input.len()] = 0x80;
        block[56..].copy_from_slice(&((64 + input.len()) as u64 * 8).to_be_bytes());
        inner.state = Sha256::compress(inner.state, &block);
        for (word, bytes) in inner.state.iter().zip(block.chunks_exact_mut(4)) {
            bytes.copy_from_slice(&word.to_be_bytes());
        }
        let mut outer = self.outer;
        block[32..56].fill(0);
        block[32] = 0x80;
        block[56..].copy_from_slice(&768u64.to_be_bytes());
        outer.state = Sha256::compress(outer.state, &block);
        for (word, bytes) in outer.state.iter().zip(output.chunks_exact_mut(4)) {
            bytes.copy_from_slice(&word.to_be_bytes());
        }
    }
}

#[inline(never)]
pub fn pbkdf2(password: &[u8], salt: &[u8], iterations: u32, output: &mut [u8; 32]) {
    let hmac = Hmac::new(password);
    hmac.hash_salt(salt, output);
    let mut u = *output;
    for _ in 1..iterations {
        let mut next = [0u8; 32];
        hmac.hash(&u, &mut next);
        u = next;
        for (t, value) in output.iter_mut().zip(u) { *t ^= value; }
    }
}
pub fn equal(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    for index in 0..left.len().max(right.len()) {
        difference |= usize::from(left.get(index).copied().unwrap_or(0) ^ right.get(index).copied().unwrap_or(0));
    }
    difference == 0
}
impl Record {
    pub fn check(&self, password: &[u8]) -> bool {
        if !(1000..=1_000_000).contains(&self.iterations)
            || !(8..=MAX_PASSWORD).contains(&password.len()) { return false; }
        let mut hash = [0u8; 32];
        pbkdf2(password, &self.salt, self.iterations, &mut hash);
        equal(&hash, &self.hash)
    }
    pub fn parse(text: &str) -> Option<Self> {
        let mut lines = [""; 5];
        let mut count = 0;
        for line in text.split('\n') { *lines.get_mut(count)? = line; count += 1; }
        if count != 5 || !lines[4].is_empty() || lines[0] != "algorithm: pbkdf2-sha256" { return None; }
        let iteration_text = lines[1].strip_prefix("iterations: ")?;
        if iteration_text.is_empty() || !iteration_text.bytes().all(|byte| byte.is_ascii_digit())
            || (iteration_text.len() > 1 && iteration_text.starts_with('0')) { return None; }
        let iterations = iteration_text.parse::<u32>().ok()?;
        if !(1000..=1_000_000).contains(&iterations) { return None; }
        Some(Self { iterations, salt: decode_hex(lines[2].strip_prefix("salt: ")?, 16)?,
            hash: decode_hex(lines[3].strip_prefix("hash: ")?, 32)? })
    }
    pub fn encode<'a>(&self, output: &'a mut [u8]) -> Option<&'a str> {
        if !(1000..=1_000_000).contains(&self.iterations) { return None; }
        fn text(output: &mut [u8], at: &mut usize, value: &str) -> Option<()> {
            let end = at.checked_add(value.len())?;
            output.get_mut(*at..end)?.copy_from_slice(value.as_bytes());
            *at = end;
            Some(())
        }
        fn hex(output: &mut [u8], at: &mut usize, bytes: &[u8]) -> Option<()> {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            for byte in bytes {
                text(output, at, core::str::from_utf8(&[HEX[(byte >> 4) as usize], HEX[(byte & 15) as usize]]).ok()?)?;
            }
            Some(())
        }
        let mut at = 0;
        let mut iterations = [0u8; 7];
        let mut value = self.iterations;
        let mut start = iterations.len();
        while value != 0 {
            start -= 1;
            iterations[start] = b'0' + (value % 10) as u8;
            value /= 10;
        }
        let number = core::str::from_utf8(&iterations[start..]).ok()?;
        text(output, &mut at, "algorithm: pbkdf2-sha256\niterations: ")?;
        text(output, &mut at, number)?;
        text(output, &mut at, "\nsalt: ")?;
        hex(output, &mut at, &self.salt)?;
        text(output, &mut at, "\nhash: ")?;
        hex(output, &mut at, &self.hash)?;
        text(output, &mut at, "\n")?;
        core::str::from_utf8(&output[..at]).ok()
    }
}
fn decode_hex<const N: usize>(text: &str, _: usize) -> Option<[u8; N]> {
    if text.len() != N * 2 { return None; }
    let mut output = [0u8; N];
    for (i, byte) in output.iter_mut().enumerate() {
        let high = (text.as_bytes()[i * 2] as char).to_digit(16)?;
        let low = (text.as_bytes()[i * 2 + 1] as char).to_digit(16)?;
        *byte = ((high << 4) | low) as u8;
    }
    Some(output)
}
#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::string::{String, ToString};
    use std::vec::Vec;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| std::format!("{b:02x}")).collect()
    }

    #[test]
    fn published_sha256_and_hmac_vectors() {
        let mut out = [0u8; 32];
        sha256(b"abc", &mut out);
        assert_eq!(hex(&out), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        sha256(b"", &mut out);
        assert_eq!(hex(&out), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        hmac(b"key", b"The quick brown fox jumps over the lazy dog", &mut out);
        assert_eq!(hex(&out), "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8");
        hmac(&[0x0b; 20], b"Hi There", &mut out);
        assert_eq!(hex(&out), "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7");
    }

    #[test]
    fn published_pbkdf2_vectors_and_strict_records() {
        let mut out = [0u8; 32];
        pbkdf2(b"password", b"salt", 1, &mut out);
        assert_eq!(hex(&out), "120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b");
        pbkdf2(b"password", b"salt", 2, &mut out);
        assert_eq!(hex(&out), "ae4d0c95af6b46d32d0adff928f06dd02a303f8ef3c251dfd6e2d85a95474c43");
        pbkdf2(b"password", b"salt", 4096, &mut out);
        assert_eq!(hex(&out), "c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a");
        pbkdf2(b"password", &[b's'; 300], 2, &mut out);
        assert_eq!(hex(&out), "f1d6ff712c963916fa43a316d1fbeb464bc64bbe00b5fc9f4fee84fbd1eb05e5");
        let record = Record { iterations: 1000, salt: [1; 16], hash: [2; 32] };
        let mut bytes = [0u8; 160];
        let text = record.encode(&mut bytes).unwrap();
        assert_eq!(Record::parse(text), Some(record));
        let bad = ["".to_string(), "algorithm: pbkdf2-sha256\n".to_string(),
            text.replace("iterations: 1000", "iterations: 999"), text.replace("salt: ", "salt: x"),
            text.replace("\n", "\r\n"), text.to_string() + "extra: 1\n"];
        for bad in bad {
            assert_eq!(Record::parse(&bad), None, "{bad}");
        }
        assert!(!record.check(b"12345678"));
        let mut invalid = record;
        invalid.iterations = 999;
        assert!(!invalid.check(b"12345678"));
        assert!(invalid.encode(&mut bytes).is_none());
        let _ = Vec::<u8>::new();
    }
}
