use core::arch::asm;
use core::fmt::Write;

use crate::fault::{halt, Console};

const NMI: u64 = 2;
const DOUBLE_FAULT: u64 = 8;
const PAGE_FAULT: u64 = 14;
const MACHINE_CHECK: u64 = 18;

/// Stack contents built by `exception_common` in entry.asm.
#[repr(C)]
struct ExceptionFrame {
    _registers: [u64; 15],
    vector: u64,
    error: u64,
    rip: u64,
    cs: u64,
    _rflags: u64,
    _rsp: u64,
    _ss: u64,
}

/// Whether a fault can be contained by ending the current process. The three
/// excluded vectors report machine state rather than an error in the program.
fn is_process_fault(vector: u64, cs: u64) -> bool {
    cs & 3 == 3 && !matches!(vector, NMI | DOUBLE_FAULT | MACHINE_CHECK)
}

fn can_grow_stack(vector: u64, error: u64, cs: u64) -> bool {
    vector == PAGE_FAULT
        && cs & 3 == 3
        && error & 0x01 == 0
        && error & 0x08 == 0
        && error & 0x10 == 0
}

fn name(vector: u64) -> &'static str {
    match vector {
        0 => "divide error",
        NMI => "non-maskable interrupt",
        6 => "invalid opcode",
        7 => "device not available",
        DOUBLE_FAULT => "double fault",
        13 => "general protection fault",
        PAGE_FAULT => "page fault",
        MACHINE_CHECK => "machine check",
        _ => "CPU exception",
    }
}

fn fault_address() -> u64 {
    let address: u64;
    unsafe {
        asm!("mov {}, cr2", out(reg) address, options(nomem, nostack, preserves_flags));
    }
    address
}

#[no_mangle]
extern "C" fn exception_handler(frame: &ExceptionFrame) {
    if can_grow_stack(frame.vector, frame.error, frame.cs)
        && crate::process::memory::grow_stack(fault_address())
    {
        return;
    }
    let process_fault = is_process_fault(frame.vector, frame.cs);
    let _ = if process_fault {
        write!(Console, "\nProcess {} stopped: ", crate::process::current_id())
    } else {
        write!(Console, "\nKernel stopped: ")
    };
    let reason = if process_fault
        && frame.vector == PAGE_FAULT
        && mantos_core::program_memory::is_guard::<crate::process::Pc>(fault_address())
    {
        "thread stack overflow"
    } else {
        name(frame.vector)
    };
    let _ = write!(
        Console,
        "{} (vector {}, error {:#x}) at {:#x}",
        reason,
        frame.vector,
        frame.error,
        frame.rip
    );
    if frame.vector == PAGE_FAULT {
        let _ = write!(Console, ", address {:#x}", fault_address());
    }
    let _ = writeln!(Console);

    if process_fault {
        crate::sched::clear_hold();
        crate::process::fault_active();
    }
    if !process_fault {
        crate::kernel_update::fault_reset();
    }
    halt()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KERNEL_CODE: u64 = 0x08;
    const USER_CODE: u64 = 0x23;

    #[test]
    fn only_faults_raised_by_user_code_are_contained() {
        for vector in [0, 6, 13, PAGE_FAULT] {
            assert!(is_process_fault(vector, USER_CODE));
            assert!(!is_process_fault(vector, KERNEL_CODE));
        }
    }

    #[test]
    fn machine_level_events_are_never_blamed_on_the_process() {
        for vector in [NMI, DOUBLE_FAULT, MACHINE_CHECK] {
            assert!(!is_process_fault(vector, USER_CODE));
        }
    }

    #[test]
    fn only_present_data_faults_from_user_mode_can_grow_the_stack() {
        assert!(can_grow_stack(PAGE_FAULT, 0, USER_CODE));
        assert!(can_grow_stack(PAGE_FAULT, 0x04, USER_CODE));
        assert!(can_grow_stack(PAGE_FAULT, 0x06, USER_CODE));
        for vector in [0, 6, 13, NMI, DOUBLE_FAULT, MACHINE_CHECK] {
            assert!(!can_grow_stack(vector, 0, USER_CODE));
        }
        for error in [0x01, 0x08, 0x10, 0x09, 0x11, 0x18, 0x1f] {
            assert!(!can_grow_stack(PAGE_FAULT, error, USER_CODE));
        }
        assert!(can_grow_stack(PAGE_FAULT, 0x02 | 0x04 | 0x20, USER_CODE));
        for cs in [KERNEL_CODE, 0x22, 0x03] {
            assert_eq!(can_grow_stack(PAGE_FAULT, 0, cs), cs & 3 == 3);
        }
    }
}
