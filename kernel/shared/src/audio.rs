//! Syscall entry for the versioned audio contract.
//!
//! Device backends are deliberately separate. Until one is registered, a
//! valid request returns `AudioError::DeviceUnavailable` after the request and any supplied
//! format or state records have been checked.

use crate::audio_abi::{
    AudioError, AudioFormat, AudioRequest, AudioStreamState, AUDIO_CONFIGURE,
    AUDIO_OPEN, AUDIO_STATUS,
};
use crate::runtime::Target;

fn bytes<T>(value: &mut T) -> &mut [u8] {
    unsafe {
        core::slice::from_raw_parts_mut(
            (value as *mut T).cast::<u8>(),
            core::mem::size_of::<T>(),
        )
    }
}

fn error(error: AudioError) -> u64 {
    error.code() as u64
}

pub fn call<T: Target>(address: u64) -> u64 {
    let mut request = AudioRequest::new(0);
    if address == 0 || !T::copy_from_user(address, bytes(&mut request)) {
        return error(AudioError::InvalidBuffer);
    }
    if let Err(error) = request.validate() {
        return self::error(error);
    }
    if request.operation == AUDIO_OPEN || request.operation == AUDIO_CONFIGURE {
        let mut format = AudioFormat::EMPTY;
        if !T::copy_from_user(request.format, bytes(&mut format)) {
            return error(AudioError::InvalidBuffer);
        }
        if format.validate().is_err() {
            return error(AudioError::UnsupportedFormat);
        }
    }
    if matches!(request.operation, AUDIO_OPEN | AUDIO_CONFIGURE | AUDIO_STATUS) {
        let mut state = AudioStreamState::EMPTY;
        state.handle = request.handle;
        state.state = crate::audio_abi::AUDIO_STATE_ERROR;
        state.error = AudioError::DeviceUnavailable.code() as u64;
        if !T::copy_to_user(request.state, bytes(&mut state)) {
            return error(AudioError::InvalidBuffer);
        }
    }
    error(AudioError::DeviceUnavailable)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::audio_abi::{AUDIO_OPEN, AUDIO_WRITE};
    use crate::runtime::tests::{set_running, user_memory, Machine};
    use crate::syscall::{dispatch, SYS_AUDIO};

    fn bytes_of<T>(value: &T) -> &[u8] {
        unsafe {
            core::slice::from_raw_parts(
                (value as *const T).cast::<u8>(),
                core::mem::size_of::<T>(),
            )
        }
    }

    #[test]
    fn syscall_validates_input_and_reports_unavailable_device() {
        set_running(None, &[]);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, 0, 0, 0) as i64,
            AudioError::InvalidBuffer.code());

        let format = AudioFormat::stereo_s16(48_000);
        let state = AudioStreamState::EMPTY;
        let request_address = 1u64;
        let format_address = request_address + core::mem::size_of::<AudioRequest>() as u64;
        let state_address = format_address + core::mem::size_of::<AudioFormat>() as u64;
        let mut request = AudioRequest::new(AUDIO_OPEN);
        request.format = format_address;
        request.state = state_address;
        let mut memory = std::vec![0u8; 1];
        memory.extend_from_slice(bytes_of(&request));
        memory.extend_from_slice(bytes_of(&format));
        memory.extend_from_slice(bytes_of(&state));
        set_running(None, &memory);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0) as i64,
            AudioError::DeviceUnavailable.code());
        let memory = user_memory();
        let state = &memory[state_address as usize..state_address as usize + core::mem::size_of::<AudioStreamState>()];
        assert_eq!(u64::from_le_bytes(state[8..16].try_into().unwrap()),
            crate::audio_abi::AUDIO_STATE_ERROR);
        assert_eq!(i64::from_le_bytes(state[88..96].try_into().unwrap()),
            AudioError::DeviceUnavailable.code());
    }

    #[test]
    fn write_rejects_excess_frames() {
        let request_address = 1u64;
        let mut request = AudioRequest::new(AUDIO_WRITE);
        request.handle = 1;
        request.buffer = request_address + core::mem::size_of::<AudioRequest>() as u64;
        request.frames = crate::audio_abi::AUDIO_MAX_BUFFER_FRAMES + 1;
        let mut memory = std::vec![0u8; 1];
        memory.extend_from_slice(bytes_of(&request));
        memory.push(0);
        set_running(None, &memory);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0) as i64,
            AudioError::InvalidBuffer.code());
    }
}
