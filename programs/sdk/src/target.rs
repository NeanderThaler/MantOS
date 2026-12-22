pub(crate) type Word = usize;

pub(crate) const ZERO: Word = 0;
const WORD_BITS: u32 = usize::BITS;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WordError {
    InvalidWidth,
    Overflow,
}

const fn mask<const BITS: u32>() -> u64 {
    if BITS == 0 {
        0
    } else if BITS >= 64 {
        u64::MAX
    } else {
        (1u64 << BITS) - 1
    }
}

pub(crate) const fn encode_unsigned<const BITS: u32>(value: u64) -> Result<u64, WordError> {
    if BITS == 0 || BITS > 64 {
        return Err(WordError::InvalidWidth);
    }
    let mask = mask::<BITS>();
    if value > mask {
        Err(WordError::Overflow)
    } else {
        Ok(value)
    }
}

pub(crate) const fn encode_signed<const BITS: u32>(value: i64) -> Result<u64, WordError> {
    if BITS == 0 || BITS > 64 {
        return Err(WordError::InvalidWidth);
    }
    let mask = mask::<BITS>();
    let (minimum, maximum) = if BITS == 64 {
        (i64::MIN, i64::MAX)
    } else {
        let sign_bit = 1i64 << (BITS - 1);
        (-sign_bit, sign_bit - 1)
    };
    if value < minimum || value > maximum {
        Err(WordError::Overflow)
    } else {
        Ok((value as u64) & mask)
    }
}

pub(crate) const fn decode_unsigned<const BITS: u32>(value: u64) -> Result<u64, WordError> {
    encode_unsigned::<BITS>(value)
}

#[cfg(any(target_arch = "arm", test))]
pub(crate) const fn encode_syscall_number(number: u64) -> Option<u32> {
    match encode_unsigned::<32>(number) {
        Ok(number) => Some(number as u32),
        Err(_) => None,
    }
}

pub(crate) const fn decode_signed<const BITS: u32>(value: u64) -> Result<i64, WordError> {
    if BITS == 0 || BITS > 64 {
        return Err(WordError::InvalidWidth);
    }
    let mask = mask::<BITS>();
    let unsigned = match decode_unsigned::<BITS>(value) {
        Ok(value) => value,
        Err(error) => return Err(error),
    };
    let sign_bit = if BITS == 64 {
        1u64 << 63
    } else {
        1u64 << (BITS - 1)
    };
    if unsigned & sign_bit == 0 {
        Ok(unsigned as i64)
    } else {
        Ok((unsigned | !mask) as i64)
    }
}

pub(crate) fn from_u64(value: u64) -> Option<Word> {
    match encode_unsigned::<WORD_BITS>(value) {
        Ok(word) => Some(word as Word),
        Err(_) => None,
    }
}

pub(crate) fn from_u32(value: u32) -> Word {
    value as Word
}

pub(crate) fn from_u16(value: u16) -> Word {
    value as Word
}

pub(crate) fn from_u8(value: u8) -> Word {
    value as Word
}

pub(crate) fn from_bool(value: bool) -> Word {
    from_u8(u8::from(value))
}

pub(crate) fn from_i32(value: i32) -> Word {
    match encode_signed::<WORD_BITS>(i64::from(value)) {
        Ok(word) => word as Word,
        Err(_) => unreachable!("i32 always fits in a supported target word"),
    }
}

pub(crate) fn from_usize(value: usize) -> Word {
    value
}

pub(crate) fn pointer<T>(pointer: *const T) -> Word {
    pointer as usize
}

pub(crate) fn mut_pointer<T>(pointer: *mut T) -> Word {
    pointer as usize
}

pub(crate) fn signed_result(value: Word) -> i64 {
    match decode_signed::<WORD_BITS>(value as u64) {
        Ok(result) => result,
        Err(_) => -1,
    }
}

pub(crate) fn unsigned_result(value: Word) -> Option<u64> {
    match decode_unsigned::<WORD_BITS>(value as u64) {
        Ok(result) => Some(result),
        Err(_) => None,
    }
}

pub(crate) fn u32_result(value: Word) -> u32 {
    value as u32
}

pub(crate) fn u8_result(value: Word) -> u8 {
    value as u8
}

pub(crate) fn length_result(value: Word) -> Option<usize> {
    let result = signed_result(value);
    if result < 0 {
        None
    } else {
        usize::try_from(result as u64).ok()
    }
}

pub(crate) fn result_equals(value: Word, expected: u64) -> bool {
    unsigned_result(value) == Some(expected)
}

pub(crate) fn is_minus_one(value: Word) -> bool {
    signed_result(value) == -1
}

#[cfg(target_arch = "arm")]
#[path = "target_arm.rs"]
mod arm;

#[cfg(target_arch = "arm")]
pub(crate) use arm::{syscall1, syscall2, syscall3};

#[cfg(target_arch = "x86_64")]
#[path = "target_x86_64.rs"]
mod x86_64;

#[cfg(target_arch = "x86_64")]
pub(crate) use x86_64::{syscall1, syscall2, syscall3};
