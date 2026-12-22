#[allow(dead_code)]
#[path = "../src/target.rs"]
mod target;

#[cfg(test)]
mod tests {
    use super::target::*;

    #[test]
    fn unsigned_encoding_checks_word_width_boundaries() {
        assert_eq!(encode_unsigned::<32>(0), Ok(0));
        assert_eq!(
            encode_unsigned::<32>(u64::from(u32::MAX)),
            Ok(u64::from(u32::MAX))
        );
        assert_eq!(encode_unsigned::<32>(1u64 << 32), Err(WordError::Overflow));
        assert_eq!(encode_unsigned::<64>(u64::MAX), Ok(u64::MAX));
        assert_eq!(encode_unsigned::<0>(0), Err(WordError::InvalidWidth));
        assert_eq!(encode_unsigned::<65>(0), Err(WordError::InvalidWidth));
    }

    #[test]
    fn signed_encoding_and_decoding_preserve_sign_at_width_boundaries() {
        assert_eq!(encode_signed::<32>(-1), Ok(0xffff_ffff));
        assert_eq!(decode_signed::<32>(0xffff_ffff), Ok(-1));
        assert_eq!(encode_signed::<32>(i64::from(i32::MIN)), Ok(0x8000_0000));
        assert_eq!(decode_signed::<32>(0x8000_0000), Ok(i64::from(i32::MIN)));
        assert_eq!(
            encode_signed::<32>(i64::from(i32::MAX) + 1),
            Err(WordError::Overflow)
        );
        assert_eq!(encode_signed::<64>(-1), Ok(u64::MAX));
        assert_eq!(decode_signed::<64>(u64::MAX), Ok(-1));
        assert_eq!(decode_signed::<32>(1u64 << 32), Err(WordError::Overflow));
    }

    #[test]
    fn arm_syscall_numbers_are_narrowed_without_silent_truncation() {
        assert_eq!(encode_syscall_number(0), Some(0));
        assert_eq!(encode_syscall_number(u64::from(u32::MAX)), Some(u32::MAX));
        assert_eq!(encode_syscall_number(1u64 << 32), None);
        assert_eq!(encode_syscall_number(u64::MAX), None);
    }

    #[test]
    fn native_u64_conversion_checks_the_actual_word_width() {
        if usize::BITS == 32 {
            assert_eq!(from_u64(u64::from(u32::MAX)), Some(u32::MAX as usize));
            assert_eq!(from_u64(1u64 << 32), None);
        } else {
            assert_eq!(from_u64(u64::MAX), Some(usize::MAX));
        }
    }

    #[test]
    fn pointer_conversion_preserves_null_and_full_width_addresses() {
        assert_eq!(pointer(core::ptr::null::<u8>()), ZERO);

        let address = usize::MAX;
        assert_eq!(pointer(address as *const u8), address);

        let mut byte = 0u8;
        let pointer = &mut byte as *mut u8;
        assert_eq!(mut_pointer(pointer) as usize, pointer as usize);
    }

    #[test]
    fn result_decoding_distinguishes_signed_errors_from_unsigned_lengths() {
        assert_eq!(decode_signed::<32>(u64::from(u32::MAX)), Ok(-1));
        assert_eq!(
            decode_unsigned::<32>(u64::from(u32::MAX)),
            Ok(u64::from(u32::MAX))
        );
        assert_eq!(decode_signed::<32>(0x7fff_ffff), Ok(i64::from(i32::MAX)));
        assert_eq!(decode_unsigned::<32>(0x8000_0000), Ok(0x8000_0000));
    }
}
