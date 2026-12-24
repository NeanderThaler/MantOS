use alloc::{format, vec};

use mantos_sdk as sdk;

fn argument_size() -> Option<usize> {
    let mut buffer = [0u8; 16];
    let length = sdk::argument(1, &mut buffer)?;
    let text = core::str::from_utf8(&buffer[..length]).ok()?;
    let size = text.parse::<usize>().ok()?;
    (size > 0 && size <= 4 * 1024 * 1024).then_some(size)
}

fn process_memory() -> u64 {
    sdk::find_process(u64::from(sdk::getpid())).map_or(0, |process| process.memory_bytes)
}

fn pack_once(size: usize) -> Option<(u64, usize)> {
    let mut data = vec![0; size];
    let mut random = 0x9e37_79b9u32;
    for (index, byte) in data.iter_mut().enumerate() {
        if index % 4 == 0 {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *byte = (random >> 24) as u8;
        } else {
            *byte = (index % 251) as u8;
        }
    }
    let packed = miniz_oxide::deflate::compress_to_vec(&data, 6);
    let unpacked = miniz_oxide::inflate::decompress_to_vec(&packed).ok()?;
    if unpacked != data {
        return None;
    }
    let checksum = packed.iter().fold(0u64, |sum, byte| {
        sum.wrapping_mul(0x0100_0193).wrapping_add(u64::from(*byte))
    });
    Some((checksum, packed.len()))
}

pub fn run() -> u64 {
    let Some(size) = argument_size() else {
        sdk::write_str("usage: worker pack SIZE (1..4194304)\n");
        return 1;
    };
    let first = pack_once(size);
    let memory = process_memory();
    let second = pack_once(size);
    let ok = first.is_some() && first == second && process_memory() == memory;
    match first {
        Some((_, packed)) if ok => sdk::write_str(&format!("pack ok {size} -> {packed}\n")),
        _ => sdk::write_str("pack failed\n"),
    }
    u64::from(!ok)
}
