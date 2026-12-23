use mantos_core::random;
use mantos_core::runtime::Target;
use crate::process::Pi;

const BASE: usize = 0x2010_4000;
const CTRL: *mut u32 = BASE as *mut u32;
const STATUS: *const u32 = (BASE + 4) as *const u32;
const DATA: *const u32 = (BASE + 8) as *const u32;

fn source(output: &mut [u8]) -> bool {
    unsafe {
        core::ptr::write_volatile(STATUS as *mut u32, 0x40000);
        core::ptr::write_volatile(CTRL, 1);
        let mut found = false;
        for _ in 0..10_000 {
            if core::ptr::read_volatile(STATUS) >> 24 != 0 { found = true; break; }
            let _ = crate::board::now();
        }
        if !found {
            core::ptr::write_volatile(CTRL, 0);
            return false;
        }
        for chunk in output.chunks_mut(4) {
            let mut ready = false;
            for _ in 0..10_000 {
                if core::ptr::read_volatile(STATUS) >> 24 != 0 {
                    ready = true;
                    break;
                }
                let _ = crate::board::now();
            }
            if !ready {
                core::ptr::write_volatile(CTRL, 0);
                return false;
            }
            let word = core::ptr::read_volatile(DATA).to_le_bytes();
            chunk.copy_from_slice(&word[..chunk.len()]);
        }
        core::ptr::write_volatile(CTRL, 0);
        true
    }
}

pub fn call(address: u64, length: u64) -> u64 {
    let Ok(length) = usize::try_from(length) else { return 0; };
    if length > 256 { return 0; }
    let Some(output) = Pi::user_memory(address, length, true) else { return 0; };
    let output = unsafe { &mut *output };
    u64::from(random::fill(output, source, || u64::from(crate::board::now())))
}
