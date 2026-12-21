use core::arch::asm;

use super::Word;

#[inline]
pub(crate) fn syscall1(number: u64, arg1: Word) -> Word {
    let arg1 = arg1 as u64;
    let result: u64;
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") number => result,
            in("rdi") arg1
        );
    }
    result as Word
}

#[inline]
pub(crate) fn syscall2(number: u64, arg1: Word, arg2: Word) -> Word {
    let arg1 = arg1 as u64;
    let arg2 = arg2 as u64;
    let result: u64;
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") number => result,
            in("rdi") arg1,
            in("rsi") arg2
        );
    }
    result as Word
}

#[inline]
pub(crate) fn syscall3(number: u64, arg1: Word, arg2: Word, arg3: Word) -> Word {
    let arg1 = arg1 as u64;
    let arg2 = arg2 as u64;
    let arg3 = arg3 as u64;
    let result: u64;
    unsafe {
        asm!(
            "int 0x80",
            inlateout("rax") number => result,
            in("rdi") arg1,
            in("rsi") arg2,
            in("rdx") arg3
        );
    }
    result as Word
}
