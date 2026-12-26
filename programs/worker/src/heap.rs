use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use alloc::boxed::Box;

use mantos_sdk as sdk;

struct Entry {
    data: Vec<u8>,
    tag: u8,
}

fn fill(data: &mut [u8], tag: u8) {
    for (index, byte) in data.iter_mut().enumerate() {
        *byte = tag ^ index as u8;
    }
}

fn check(data: &[u8], tag: u8) -> bool {
    data.iter().enumerate().all(|(index, byte)| *byte == tag ^ index as u8)
}

fn number(index: usize) -> Option<u64> {
    let mut buffer = [0u8; 16];
    let length = sdk::argument(index, &mut buffer)?;
    let mut value = 0u64;
    for byte in &buffer[..length] {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u64::from(byte - b'0'))?;
    }
    Some(value)
}

fn process_memory() -> u64 {
    sdk::find_process(u64::from(sdk::getpid())).map_or(0, |process| process.memory_bytes)
}

fn random(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1);
    *state
}

pub fn benchmark() -> u64 {
    let start = sdk::ticks();
    let (maps_before, unmaps_before) = sdk::heap_stats();
    let mut checksum = 0u64;
    for index in 0..1_000_000u64 {
        let size = 16 + (index % 241) as usize;
        let data = vec![index as u8; size];
        checksum = checksum.wrapping_add(data[0] as u64);
    }
    let elapsed = sdk::ticks().wrapping_sub(start);
    let (maps, unmaps) = sdk::heap_stats();
    let text = format!(
        "heap bench ticks={} maps={} unmaps={} checksum={}\n",
        elapsed,
        maps - maps_before,
        unmaps - unmaps_before,
        checksum
    );
    sdk::write_str(&text);
    0
}

pub fn run() -> u64 {
    let seed = match number(1) {
        Some(value) => value,
        None => {
            sdk::write_str("heap usage: worker heap SEED STEPS\n");
            return 1;
        }
    };
    let steps = match number(2) {
        Some(value) => value,
        None => {
            sdk::write_str("heap usage: worker heap SEED STEPS\n");
            return 1;
        }
    };
    let mut state = seed ^ 0x9e37_79b9;
    let before = process_memory();
    let mut slots: Vec<Option<Entry>> = (0..32).map(|_| None).collect();
    let mut sum = 0u64;
    let mut bytes = 0u64;
    for step in 0..steps {
        let value = random(&mut state);
        let index = value as usize % slots.len();
        let tag = (value >> 32) as u8;
        if slots[index].is_some() && value & 1 == 0 {
            let entry = slots[index].take().unwrap();
            if !check(&entry.data, entry.tag) {
                sdk::write_str("heap content failed\n");
                return 1;
            }
            bytes += entry.data.len() as u64;
            sum += entry.data.iter().fold(0u64, |sum, byte| sum.wrapping_add(u64::from(*byte)));
        } else if let Some(entry) = slots[index].as_mut() {
            if !check(&entry.data, entry.tag) {
                sdk::write_str("heap content failed\n");
                return 1;
            }
            let size = (random(&mut state) as usize % 8192).max(1);
            entry.data.resize(size, entry.tag);
            fill(&mut entry.data, entry.tag);
        } else {
            let size = (value as usize % 8192).max(1);
            let mut data = vec![0; size];
            fill(&mut data, tag);
            slots[index] = Some(Entry { data, tag });
        }
        if step % 127 == 0 {
            let boxed = Box::new(step);
            sum = sum.wrapping_add(*boxed);
        }
    }
    for entry in slots.into_iter().flatten() {
        if !check(&entry.data, entry.tag) {
            sdk::write_str("heap content failed\n");
            return 1;
        }
        bytes += entry.data.len() as u64;
        sum += entry.data.iter().fold(0u64, |sum, byte| sum.wrapping_add(u64::from(*byte)));
    }
    let mut totals = BTreeMap::new();
    totals.insert("bytes", bytes);
    totals.insert("sum", sum);
    drop(totals);
    let after = process_memory();
    let text: String = format!(
        "heap ok bytes={} sum={} before={} after={}\n",
        bytes, sum, before, after
    );
    sdk::write_str(&text);
    0
}
