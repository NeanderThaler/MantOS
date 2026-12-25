//! Application-facing wrappers for the versioned audio contract.

pub use crate::audio_abi::*;
use crate::target::{pointer, signed_result, syscall1};
use crate::SYS_AUDIO;

pub fn call(request: &AudioRequest) -> Result<i64, AudioError> {
    result(signed_result(syscall1(SYS_AUDIO, pointer(request))))
}

fn unit(request: &AudioRequest) -> Result<(), AudioError> {
    let value = call(request)?;
    if value == 0 {
        Ok(())
    } else {
        Err(AudioError::InvalidState)
    }
}

pub fn open(format: &AudioFormat) -> Result<u64, AudioError> {
    let mut state = AudioStreamState::EMPTY;
    let mut request = AudioRequest::new(AUDIO_OPEN);
    request.format = pointer(format) as u64;
    request.state = pointer(&mut state) as u64;
    unit(&request)?;
    if state.handle == 0 {
        return Err(AudioError::InvalidHandle);
    }
    Ok(state.handle)
}

pub fn configure(handle: u64, format: &AudioFormat) -> Result<(), AudioError> {
    let mut state = AudioStreamState::EMPTY;
    let mut request = AudioRequest::new(AUDIO_CONFIGURE);
    request.handle = handle;
    request.format = pointer(format) as u64;
    request.state = pointer(&mut state) as u64;
    unit(&request)
}

pub fn write(handle: u64, buffer: &[u8], frames: u64) -> Result<u64, AudioError> {
    let mut request = AudioRequest::new(AUDIO_WRITE);
    request.handle = handle;
    request.buffer = buffer.as_ptr() as u64;
    request.frames = frames;
    let written = call(&request)? as u64;
    if written > frames {
        Err(AudioError::InvalidState)
    } else {
        Ok(written)
    }
}

fn lifecycle(handle: u64, operation: u64) -> Result<(), AudioError> {
    let mut request = AudioRequest::new(operation);
    request.handle = handle;
    unit(&request)
}

pub fn start(handle: u64) -> Result<(), AudioError> {
    lifecycle(handle, AUDIO_START)
}

pub fn pause(handle: u64) -> Result<(), AudioError> {
    lifecycle(handle, AUDIO_PAUSE)
}

pub fn resume(handle: u64) -> Result<(), AudioError> {
    lifecycle(handle, AUDIO_RESUME)
}

pub fn drain(handle: u64) -> Result<(), AudioError> {
    lifecycle(handle, AUDIO_DRAIN)
}

pub fn stop(handle: u64) -> Result<(), AudioError> {
    lifecycle(handle, AUDIO_STOP)
}

pub fn close(handle: u64) -> Result<(), AudioError> {
    lifecycle(handle, AUDIO_CLOSE)
}

pub fn status(handle: u64) -> Result<AudioStreamState, AudioError> {
    let mut state = AudioStreamState::EMPTY;
    let mut request = AudioRequest::new(AUDIO_STATUS);
    request.handle = handle;
    request.state = pointer(&mut state) as u64;
    unit(&request)?;
    if state.handle != handle {
        return Err(AudioError::InvalidHandle);
    }
    Ok(state)
}

pub fn set_volume(handle: u64, volume: u64) -> Result<(), AudioError> {
    let mut request = AudioRequest::new(AUDIO_SET_VOLUME);
    request.handle = handle;
    request.volume = volume;
    unit(&request)
}
