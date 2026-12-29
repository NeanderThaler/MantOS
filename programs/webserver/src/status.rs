//! One cache for all connections. Only refreshes advance the CPU baseline.
use core::fmt::{self, Write};
use mantos_sdk as sdk;

const TICKS_PER_SECOND: u64 = 100;
#[cfg(target_arch = "arm")]
const ARCH: &str = if cfg!(feature = "tablet") {
    "ARMv7-A"
} else {
    "ARMv6"
};
#[cfg(target_arch = "arm")]
const MODEL: &str = if cfg!(feature = "tablet") {
    "Samsung Galaxy Tab S"
} else {
    "Raspberry Pi 1 B+"
};
#[cfg(target_arch = "x86_64")]
const MODEL: &str = "PC";
#[cfg(target_arch = "x86_64")]
const ARCH: &str = "x86_64";

pub struct Status {
    sampled: Option<u64>,
    counters: Option<(u64, u64)>,
    body: [u8; 512],
    len: usize,
}

impl Status {
    pub const fn new() -> Self {
        Self {
            sampled: None,
            counters: None,
            body: [0; 512],
            len: 0,
        }
    }

    pub fn json(&mut self, now: u64) -> &[u8] {
        self.snapshot(now, || (sdk::system_info(), Cpu::read()))
    }

    fn snapshot(&mut self, now: u64, read: impl FnOnce() -> (sdk::SystemInfo, Cpu)) -> &[u8] {
        if let Some(last) = self.sampled {
            if now.wrapping_sub(last) < 5 * TICKS_PER_SECOND {
                return &self.body[..self.len];
            }
        }
        let (info, cpu) = read();
        let counters = (info.total_ticks != 0 && info.idle_ticks <= info.total_ticks)
            .then_some((info.total_ticks, info.idle_ticks));
        let busy = self
            .counters
            .zip(counters)
            .and_then(|(before, after)| busy_percent(before, after));
        self.counters = counters;
        self.sampled = Some(now);
        self.len = 0;
        // A failed system_info returns all zeros. A real sample includes this process.
        let memory =
            info.memory_total_bytes != 0 && info.memory_used_bytes <= info.memory_total_bytes;
        let result = write!(
            self,
            concat!(
                r#"{{"model":"{}","cpu":{},"arch":"{}","cores":{},"mhz":{},"#,
                r#""uptime":{},"processes":{},"total":{},"used":{},"cpuPercent":{}}}"#
            ),
            MODEL,
            cpu,
            ARCH,
            Number(cpu.cores),
            Number(cpu.mhz),
            Number((now != 0).then_some(now / TICKS_PER_SECOND)),
            Number((info.process_count != 0).then_some(info.process_count)),
            Number(memory.then_some(info.memory_total_bytes)),
            Number(memory.then_some(info.memory_used_bytes)),
            Number(busy)
        );
        // All fields are bounded: at most 96 escaped brand bytes and six u64 values.
        if result.is_err() {
            self.body[..2].copy_from_slice(b"{}");
            self.len = 2;
        }
        &self.body[..self.len]
    }
}

impl Write for Status {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self.len + text.len();
        self.body
            .get_mut(self.len..end)
            .ok_or(fmt::Error)?
            .copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

fn busy_percent((total, idle): (u64, u64), (next_total, next_idle): (u64, u64)) -> Option<u64> {
    let elapsed = next_total.checked_sub(total)?;
    let busy = elapsed.checked_sub(next_idle.checked_sub(idle)?)?;
    busy.checked_mul(100)?
        .checked_add(elapsed / 2)?
        .checked_div(elapsed)
}

struct Number(Option<u64>);

impl fmt::Display for Number {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Some(n) => write!(f, "{}", n),
            None => f.write_str("null"),
        }
    }
}

// The SDK exposes neither board identity nor physical core count. Only x86-64
// provides a userspace instruction for the processor brand and base frequency.
struct Cpu {
    brand: [u8; 48],
    mhz: Option<u64>,
    cores: Option<u64>,
}

impl Default for Cpu {
    fn default() -> Self {
        Self {
            brand: [0; 48],
            mhz: None,
            cores: None,
        }
    }
}

impl Cpu {
    #[cfg(target_arch = "arm")]
    fn read() -> Self {
        let mut cpu = Self::default();
        let name: &[u8] = if cfg!(feature = "tablet") {
            b"Exynos 5420"
        } else {
            cpu.cores = Some(1);
            b"ARM1176JZF-S"
        };
        cpu.brand[..name.len()].copy_from_slice(name);
        cpu
    }

    #[cfg(target_arch = "x86_64")]
    fn read() -> Self {
        use core::arch::x86_64::__cpuid;
        let mut cpu = Self::default();
        // CPUID is mandatory on x86-64. Check leaf availability before use.
        #[allow(unused_unsafe)]
        unsafe {
            if __cpuid(0x8000_0000).eax >= 0x8000_0004 {
                for (i, chunk) in cpu.brand.chunks_exact_mut(16).enumerate() {
                    let leaf = __cpuid(0x8000_0002 + i as u32);
                    for (dest, word) in chunk
                        .chunks_exact_mut(4)
                        .zip([leaf.eax, leaf.ebx, leaf.ecx, leaf.edx])
                    {
                        dest.copy_from_slice(&word.to_le_bytes());
                    }
                }
            }
            if __cpuid(0).eax >= 0x16 {
                let base = __cpuid(0x16).eax & 0xffff;
                cpu.mhz = (base != 0).then_some(base as u64);
            }
        }
        cpu
    }
}

impl fmt::Display for Cpu {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let end = self
            .brand
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.brand.len());
        let brand = &self.brand[..end];
        if !brand.iter().all(|b| (32..=126).contains(b)) || brand.iter().all(|&b| b == b' ') {
            return f.write_str("null");
        }
        f.write_char('"')?;
        for &b in brand.trim_ascii() {
            if matches!(b, b'"' | b'\\') {
                f.write_char('\\')?;
            }
            f.write_char(b as char)?;
        }
        f.write_char('"')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_requests_do_not_shift_the_interval() {
        let mut status = Status::new();
        let mut info = sdk::SystemInfo {
            total_ticks: 1000,
            idle_ticks: 900,
            process_count: 2,
            memory_total_bytes: 1 << 33,
            memory_used_bytes: 42,
        };
        let mut cpu = Cpu::default();
        cpu.brand[..6].copy_from_slice(b" A\"B\\ ");
        let first = status.snapshot(1234, || (info, cpu));
        let text = core::str::from_utf8(first).unwrap();
        assert!(text.starts_with(r#"{"model":"PC","cpu":"A\"B\\","arch":""#));
        assert!(text.ends_with(
            r#""uptime":12,"processes":2,"total":8589934592,"used":42,"cpuPercent":null}"#
        ));
        status.snapshot(1733, || panic!("cache miss"));
        info.total_ticks += 500;
        info.idle_ticks += 125;
        assert!(status
            .snapshot(1734, || (info, Cpu::default()))
            .ends_with(br#""cpuPercent":75}"#));
    }

    #[test]
    fn absent_and_invalid_samples_are_not_zero_load() {
        let mut status = Status::new();
        let body = status.snapshot(0, || (sdk::SystemInfo::EMPTY, Cpu::default()));
        assert!(body.starts_with(br#"{"model":"PC","cpu":null,"#));
        assert!(body.ends_with(
            br#""uptime":null,"processes":null,"total":null,"used":null,"cpuPercent":null}"#
        ));
        assert_eq!(busy_percent((10, 3), (10, 3)), None);
        assert_eq!(busy_percent((10, 3), (9, 2)), None);
        assert_eq!(busy_percent((10, 3), (11, 5)), None);
        assert_eq!(busy_percent((10, 3), (11, 4)), Some(0));
        assert_eq!(busy_percent((10, 3), (11, 3)), Some(100));
    }
}
