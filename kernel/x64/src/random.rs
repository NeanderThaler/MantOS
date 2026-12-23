use mantos_core::random;
use mantos_core::runtime::Target;
use crate::process::Pc;

fn source(output: &mut [u8]) -> bool {
    let rdrand = core::arch::x86_64::__cpuid(1).ecx & (1 << 30) != 0;
    for chunk in output.chunks_mut(8) {
        if !rdrand {
            let value = unsafe { core::arch::x86_64::_rdtsc() }
                ^ u64::from(crate::drivers::timer::ticks());
            let bytes = value.to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
            continue;
        }
        let mut value = 0u64;
        let ok: u8;
        unsafe {
            core::arch::asm!("rdrand {value}", "setc {ok}",
                value = inout(reg) value => value, ok = out(reg_byte) ok,
                options(nostack));
        }
        if ok == 0 {
            let fallback = unsafe { core::arch::x86_64::_rdtsc() }
                ^ u64::from(crate::drivers::timer::ticks());
            let bytes = fallback.to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
            continue;
        }
        let bytes = value.to_le_bytes();
        chunk.copy_from_slice(&bytes[..chunk.len()]);
    }
    true
}

pub fn call(address: u64, length: u64) -> u64 {
    let Ok(length) = usize::try_from(length) else { return 0; };
    if length > 256 { return 0; }
    let Some(output) = Pc::user_memory(address, length, true) else { return 0; };
    let output = unsafe { &mut *output };
    u64::from(random::fill(output, source, || {
        crate::drivers::timer::ticks() ^ unsafe { core::arch::x86_64::_rdtsc() }
    }))
}
