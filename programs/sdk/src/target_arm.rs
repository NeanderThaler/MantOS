use core::arch::asm;

use super::{encode_syscall_number, Word};

// The kernel sets the stack. Interrupts and faults cannot be seen from here.
#[cfg(target_os = "none")]
core::arch::global_asm!(
    ".section .text.start, \"ax\"",
    ".global _start",
    "_start:",
    "bl app_main",
    "mov r7, #0", // SYS_EXIT with the result of app_main in r0
    "svc #0",
    "b .",
);

#[inline]
pub(crate) fn syscall1(number: u64, arg1: Word) -> Word {
    let number = encode_syscall_number(number).expect("syscall number must fit in 32 bits");
    let result: Word;
    unsafe {
        asm!(
            "svc #0",
            inlateout("r0") arg1 => result,
            in("r7") number,
            options(nostack)
        );
    }
    result
}

#[inline]
pub(crate) fn syscall2(number: u64, arg1: Word, arg2: Word) -> Word {
    let number = encode_syscall_number(number).expect("syscall number must fit in 32 bits");
    let result: Word;
    unsafe {
        asm!(
            "svc #0",
            inlateout("r0") arg1 => result,
            in("r1") arg2,
            in("r7") number,
            options(nostack)
        );
    }
    result
}

#[inline]
pub(crate) fn syscall3(number: u64, arg1: Word, arg2: Word, arg3: Word) -> Word {
    let number = encode_syscall_number(number).expect("syscall number must fit in 32 bits");
    let result: Word;
    unsafe {
        asm!(
            "svc #0",
            inlateout("r0") arg1 => result,
            in("r1") arg2,
            in("r2") arg3,
            in("r7") number,
            options(nostack)
        );
    }
    result
}
