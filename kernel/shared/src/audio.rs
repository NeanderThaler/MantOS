//! Hardware-independent audio streams and their syscall entry.
//!
//! Stream records and bounded PCM rings live in kernel memory. Device backends
//! consume queued frames separately; this module never accesses hardware.

use crate::audio_abi::{
    device_period, transition_buffered, AudioError, AudioFormat, AudioRequest, AudioStreamState,
    AUDIO_CLOSE, AUDIO_CONFIGURE, AUDIO_MAX_BUFFER_FRAMES, AUDIO_OPEN, AUDIO_SET_VOLUME,
    AUDIO_STATE_CLOSED, AUDIO_STATE_DRAINING, AUDIO_STATE_ERROR, AUDIO_STATE_PAUSED,
    AUDIO_STATE_READY, AUDIO_STATE_RUNNING, AUDIO_STATE_STOPPED, AUDIO_STATUS, AUDIO_STOP,
    AUDIO_VOLUME_UNITY,
    AUDIO_WRITE,
};
use crate::pages::PAGE_SIZE;
use crate::runtime::Target;

#[cfg(test)]
extern crate std;

const MAX_STREAMS: usize = 64;
const BUFFER_ORDER: usize = 3;
const BUFFER_BYTES: usize = PAGE_SIZE as usize * (1 << BUFFER_ORDER);

#[derive(Clone, Copy)]
struct Stream {
    active: bool,
    handle: u64,
    owner: u32,
    format: AudioFormat,
    frame_size: usize,
    state: u64,
    volume: u64,
    position: u64,
    underruns: u64,
    overruns: u64,
    error: u64,
    buffer: *mut u8,
    order: usize,
    capacity: usize,
    head: usize,
    tail: usize,
    len: usize,
    writing: bool,
    close_pending: bool,
}

impl Stream {
    const EMPTY: Self = Self {
        active: false,
        handle: 0,
        owner: 0,
        format: AudioFormat::EMPTY,
        frame_size: 0,
        state: AUDIO_STATE_CLOSED,
        volume: AUDIO_VOLUME_UNITY,
        position: 0,
        underruns: 0,
        overruns: 0,
        error: 0,
        buffer: core::ptr::null_mut(),
        order: 0,
        capacity: 0,
        head: 0,
        tail: 0,
        len: 0,
        writing: false,
        close_pending: false,
    };

    fn snapshot(&self) -> AudioStreamState {
        AudioStreamState {
            handle: self.handle,
            state: self.state,
            sample_rate: self.format.sample_rate,
            channels: self.format.channels,
            bits_per_sample: self.format.bits_per_sample,
            channel_order: self.format.channel_order,
            buffered_frames: (self.len / self.frame_size) as u64,
            position_frames: self.position,
            underruns: self.underruns,
            overruns: self.overruns,
            volume: self.volume,
            error: self.error,
            reserved: 0,
        }
    }

    fn capacity_bytes(&self) -> usize {
        self.capacity * self.frame_size
    }
}

pub struct Audio {
    streams: [Stream; MAX_STREAMS],
    next_handle: u64,
}

impl Audio {
    pub const fn new() -> Self {
        Self {
            streams: [Stream::EMPTY; MAX_STREAMS],
            next_handle: 1,
        }
    }

    fn find(&self, handle: u64, owner: u32) -> Option<usize> {
        self.streams
            .iter()
            .position(|stream| stream.active && stream.handle == handle && stream.owner == owner)
    }

    fn find_handle(&self, handle: u64) -> Option<usize> {
        self.streams
            .iter()
            .position(|stream| stream.active && stream.handle == handle)
    }

    fn allocate<T: Target>(&mut self, owner: u32, format: AudioFormat) -> Result<u64, AudioError> {
        let frame_size = format
            .frame_size()
            .map_err(|_| AudioError::UnsupportedFormat)? as usize;
        let Some(index) = self.streams.iter().position(|stream| !stream.active) else {
            return Err(AudioError::NoMemory);
        };
        let buffer = T::allocate_block(BUFFER_ORDER).ok_or(AudioError::NoMemory)?;
        let handle = self.next_handle;
        self.next_handle = self.next_handle.checked_add(1).unwrap_or(1);
        self.streams[index] = Stream {
            active: true,
            handle,
            owner,
            format,
            frame_size,
            state: AUDIO_STATE_READY,
            volume: AUDIO_VOLUME_UNITY,
            position: 0,
            underruns: 0,
            overruns: 0,
            error: 0,
            buffer,
            order: BUFFER_ORDER,
            capacity: BUFFER_BYTES / frame_size,
            head: 0,
            tail: 0,
            len: 0,
            writing: false,
            close_pending: false,
        };
        Ok(handle)
    }

    fn free<T: Target>(&mut self, index: usize) {
        let stream = self.streams[index];
        if stream.writing {
            self.streams[index].active = false;
            self.streams[index].close_pending = true;
            return;
        }
        self.streams[index] = Stream::EMPTY;
        if !stream.buffer.is_null() {
            T::free_block(stream.buffer, stream.order);
        }
    }

    pub fn release_process<T: Target>(&mut self, owner: u32) {
        while let Some(index) = self
            .streams
            .iter()
            .position(|stream| stream.active && stream.owner == owner)
        {
            self.free::<T>(index);
        }
    }

    fn write(&mut self, index: usize, input: &[u8]) -> Result<u64, AudioError> {
        let (requested, accepted, frame_size) = {
            let stream = &self.streams[index];
            if !stream.active {
                return Err(AudioError::InvalidHandle);
            }
            if !matches!(
                stream.state,
                AUDIO_STATE_READY | AUDIO_STATE_RUNNING | AUDIO_STATE_PAUSED
            ) {
                return Err(AudioError::InvalidState);
            }
            if input.len() % stream.frame_size != 0 {
                return Err(AudioError::InvalidBuffer);
            }
            let requested = input.len() / stream.frame_size;
            let free = stream.capacity - stream.len / stream.frame_size;
            (requested, requested.min(free), stream.frame_size)
        };
        self.write_prefix(index, &input[..accepted * frame_size], requested)
    }

    fn write_prefix(
        &mut self,
        index: usize,
        input: &[u8],
        requested: usize,
    ) -> Result<u64, AudioError> {
        let stream = &mut self.streams[index];
        if !stream.active {
            return Err(AudioError::InvalidHandle);
        }
        if !matches!(
            stream.state,
            AUDIO_STATE_READY | AUDIO_STATE_RUNNING | AUDIO_STATE_PAUSED
        ) {
            return Err(AudioError::InvalidState);
        }
        if input.len() % stream.frame_size != 0 {
            return Err(AudioError::InvalidBuffer);
        }
        let free = stream.capacity - stream.len / stream.frame_size;
        let accepted = input.len() / stream.frame_size;
        if accepted > requested || accepted > free {
            return Err(AudioError::InvalidBuffer);
        }
        stream.overruns = stream
            .overruns
            .saturating_add((requested - accepted) as u64);
        if requested == 0 {
            return Ok(0);
        }
        if accepted == 0 {
            return Err(AudioError::Busy);
        }
        let bytes = accepted * stream.frame_size;
        let capacity = stream.capacity_bytes();
        let mut copied = 0;
        while copied < bytes {
            let offset = stream.head;
            let count = (bytes - copied)
                .min(capacity - offset)
                .min(PAGE_SIZE as usize - offset % PAGE_SIZE as usize);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    input.as_ptr().add(copied),
                    stream.buffer.add(offset),
                    count,
                );
            }
            stream.head = (offset + count) % capacity;
            copied += count;
        }
        stream.len += bytes;
        Ok(accepted as u64)
    }

    fn begin_write(
        &mut self,
        handle: u64,
        owner: u32,
    ) -> Result<(usize, usize, usize), AudioError> {
        let index = self.find(handle, owner).ok_or(AudioError::InvalidHandle)?;
        let stream = &mut self.streams[index];
        if stream.writing {
            return Err(AudioError::Busy);
        }
        if !matches!(
            stream.state,
            AUDIO_STATE_READY | AUDIO_STATE_RUNNING | AUDIO_STATE_PAUSED
        ) {
            return Err(AudioError::InvalidState);
        }
        stream.writing = true;
        Ok((
            index,
            stream.frame_size,
            stream.capacity - stream.len / stream.frame_size,
        ))
    }

    fn finish_write<T: Target>(
        &mut self,
        index: usize,
        result: Result<u64, AudioError>,
    ) -> Result<u64, AudioError> {
        let stream = &mut self.streams[index];
        stream.writing = false;
        if stream.close_pending {
            let buffer = stream.buffer;
            let order = stream.order;
            *stream = Stream::EMPTY;
            T::free_block(buffer, order);
        }
        result
    }

    /// Copies one device period into `output`, filling missing frames with silence.
    fn consume(&mut self, handle: u64, output: &mut [u8]) -> Result<u64, AudioError> {
        let index = self.find_handle(handle).ok_or(AudioError::InvalidHandle)?;
        let stream = &mut self.streams[index];
        if stream.state != AUDIO_STATE_RUNNING && stream.state != AUDIO_STATE_DRAINING {
            return Err(AudioError::InvalidState);
        }
        if output.len() % stream.frame_size != 0 {
            return Err(AudioError::InvalidBuffer);
        }
        let requested = output.len() / stream.frame_size;
        if requested as u64 > AUDIO_MAX_BUFFER_FRAMES {
            return Err(AudioError::InvalidBuffer);
        }
        let available = stream.len / stream.frame_size;
        let consumed = requested.min(available);
        let bytes = consumed * stream.frame_size;
        let capacity = stream.capacity_bytes();
        let mut copied = 0;
        while copied < bytes {
            let offset = stream.tail;
            let count = (bytes - copied)
                .min(capacity - offset)
                .min(PAGE_SIZE as usize - offset % PAGE_SIZE as usize);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    stream.buffer.add(offset),
                    output.as_mut_ptr().add(copied),
                    count,
                );
            }
            stream.tail = (offset + count) % capacity;
            copied += count;
        }
        output[bytes..].fill(0);
        let mut buffered = available as u64;
        let mut position = stream.position;
        let mut underruns = stream.underruns;
        let next = device_period(
            stream.state,
            &mut buffered,
            &mut position,
            &mut underruns,
            requested as u64,
        )?;
        stream.len = buffered as usize * stream.frame_size;
        stream.position = position;
        stream.underruns = underruns;
        stream.state = next;
        Ok(consumed as u64)
    }
}

#[cfg(not(test))]
static mut AUDIO: Audio = Audio::new();

#[cfg(test)]
std::thread_local! {
    static AUDIO: *mut Audio = std::boxed::Box::into_raw(std::boxed::Box::new(Audio::new()));
}

fn audio() -> *mut Audio {
    #[cfg(not(test))]
    {
        core::ptr::addr_of_mut!(AUDIO)
    }
    #[cfg(test)]
    {
        AUDIO.with(|audio| *audio)
    }
}

fn locked<T: Target, R>(operation: impl FnOnce(&mut Audio) -> R) -> R {
    let saved = T::interrupt_save();
    let result = operation(unsafe { &mut *audio() });
    T::interrupt_restore(saved);
    result
}

pub fn release_process<T: Target>(owner: u32) {
    locked::<T, _>(|audio| audio.release_process::<T>(owner));
}

/// Consumes one period for a kernel audio backend. Missing frames are silence.
/// The backend owns the handle and must not close it while consuming.
pub fn consume<T: Target>(handle: u64, output: &mut [u8]) -> Result<u64, AudioError> {
    locked::<T, _>(|audio| audio.consume(handle, output))
}

fn bytes<T>(value: &mut T) -> &mut [u8] {
    unsafe {
        core::slice::from_raw_parts_mut((value as *mut T).cast::<u8>(), core::mem::size_of::<T>())
    }
}

fn record_bytes<T>(value: &T) -> &[u8] {
    unsafe {
        core::slice::from_raw_parts((value as *const T).cast::<u8>(), core::mem::size_of::<T>())
    }
}

fn state_output<T: Target>(address: u64) -> Result<crate::runtime::UserBuffer<T>, AudioError> {
    T::user_buffer(address, core::mem::size_of::<AudioStreamState>(), true)
        .ok_or(AudioError::InvalidBuffer)
}

fn store_state(output: &mut [u8], state: AudioStreamState) {
    output.copy_from_slice(record_bytes(&state));
}

fn error(error: AudioError) -> u64 {
    error.code() as u64
}

fn read_format<T: Target>(address: u64) -> Result<AudioFormat, AudioError> {
    let mut format = AudioFormat::EMPTY;
    if !T::copy_from_user(address, bytes(&mut format)) {
        return Err(AudioError::InvalidBuffer);
    }
    format.validate()?;
    Ok(format)
}

fn open_call<T: Target>(
    request: &AudioRequest,
    format: AudioFormat,
    owner: u32,
) -> Result<u64, AudioError> {
    let mut output = state_output::<T>(request.state)?;
    locked::<T, _>(|audio| {
        let handle = audio.allocate::<T>(owner, format)?;
        let index = audio.find(handle, owner).unwrap();
        store_state(&mut output, audio.streams[index].snapshot());
        Ok(0)
    })
}

fn configure_call<T: Target>(
    request: &AudioRequest,
    format: AudioFormat,
    owner: u32,
) -> Result<u64, AudioError> {
    let mut output = state_output::<T>(request.state)?;
    locked::<T, _>(|audio| -> Result<u64, AudioError> {
        let index = audio
            .find(request.handle, owner)
            .ok_or(AudioError::InvalidHandle)?;
        let stream = &mut audio.streams[index];
        if stream.writing || stream.len != 0 {
            return Err(AudioError::Busy);
        }
        stream.state = transition_buffered(stream.state, AUDIO_CONFIGURE, 0)?;
        stream.format = format;
        stream.frame_size = format.frame_size()? as usize;
        stream.capacity = BUFFER_BYTES / stream.frame_size;
        stream.head = 0;
        stream.tail = 0;
        store_state(&mut output, stream.snapshot());
        Ok(0)
    })
}

fn status_call<T: Target>(request: &AudioRequest, owner: u32) -> Result<u64, AudioError> {
    let mut output = state_output::<T>(request.state)?;
    locked::<T, _>(|audio| {
        let index = audio
            .find(request.handle, owner)
            .ok_or(AudioError::InvalidHandle)?;
        store_state(&mut output, audio.streams[index].snapshot());
        Ok(0)
    })
}

fn write_call<T: Target>(request: &AudioRequest, owner: u32) -> Result<u64, AudioError> {
    crate::runtime::set_busy::<T>();
    let result = match locked::<T, _>(|audio| audio.begin_write(request.handle, owner)) {
        Ok((index, frame_size, free_frames)) => {
            let write = (|| {
                let requested =
                    usize::try_from(request.frames).map_err(|_| AudioError::InvalidBuffer)?;
                let total_bytes = requested
                    .checked_mul(frame_size)
                    .ok_or(AudioError::InvalidBuffer)?;
                if requested == 0 {
                    return locked::<T, _>(|audio| audio.write_prefix(index, &[], 0));
                }
                let Some(input) = T::user_buffer(request.buffer, total_bytes, false) else {
                    return Err(AudioError::InvalidBuffer);
                };
                let accepted = requested.min(free_frames);
                let accepted_bytes = accepted * frame_size;
                if accepted_bytes == 0 {
                    return locked::<T, _>(|audio| audio.write_prefix(index, &[], requested));
                }
                let Some(scratch) = T::allocate_block(BUFFER_ORDER) else {
                    return Err(AudioError::NoMemory);
                };
                unsafe {
                    core::ptr::copy_nonoverlapping(input.as_ptr(), scratch, accepted_bytes);
                }
                let result = locked::<T, _>(|audio| {
                    audio.write_prefix(
                        index,
                        unsafe { core::slice::from_raw_parts(scratch, accepted_bytes) },
                        requested,
                    )
                });
                T::free_block(scratch, BUFFER_ORDER);
                result
            })();
            locked::<T, _>(|audio| audio.finish_write::<T>(index, write))
        }
        Err(error) => Err(error),
    };
    crate::runtime::finish_busy::<T>();
    result
}

fn lifecycle_call<T: Target>(request: &AudioRequest, owner: u32) -> Result<u64, AudioError> {
    locked::<T, _>(|audio| {
        let index = audio
            .find(request.handle, owner)
            .ok_or(AudioError::InvalidHandle)?;
        let stream = &mut audio.streams[index];
        if stream.writing {
            if request.operation == AUDIO_CLOSE {
                stream.close_pending = true;
                return Ok(0);
            }
            return Err(AudioError::Busy);
        }
        if request.operation == AUDIO_CLOSE {
            audio.free::<T>(index);
            return Ok(0);
        }
        let buffered = (stream.len / stream.frame_size) as u64;
        let next = transition_buffered(stream.state, request.operation, buffered)?;
        match request.operation {
            AUDIO_STOP => {
                stream.state = AUDIO_STATE_STOPPED;
                stream.head = 0;
                stream.tail = 0;
                stream.len = 0;
            }
            AUDIO_SET_VOLUME => stream.volume = request.volume,
            _ => stream.state = next,
        }
        Ok(0)
    })
}

fn unavailable<T: Target>(request: &AudioRequest) -> u64 {
    if matches!(request.operation, AUDIO_OPEN | AUDIO_CONFIGURE | AUDIO_STATUS) {
        let state = AudioStreamState {
            handle: request.handle,
            state: AUDIO_STATE_ERROR,
            error: AudioError::DeviceUnavailable.code() as u64,
            ..AudioStreamState::EMPTY
        };
        if !T::copy_to_user(request.state, record_bytes(&state)) {
            return error(AudioError::InvalidBuffer);
        }
    }
    error(AudioError::DeviceUnavailable)
}

pub fn call<T: Target>(address: u64) -> u64 {
    let mut request = AudioRequest::new(0);
    if address == 0 || !T::copy_from_user(address, bytes(&mut request)) {
        return error(AudioError::InvalidBuffer);
    }
    if let Err(error) = request.validate() {
        return self::error(error);
    }
    if T::current_process().is_none() {
        return error(AudioError::InvalidHandle);
    }
    let owner = T::current_id();
    let format = if matches!(request.operation, AUDIO_OPEN | AUDIO_CONFIGURE) {
        match read_format::<T>(request.format) {
            Ok(format) => Some(format),
            Err(error) => return self::error(error),
        }
    } else {
        None
    };
    if !T::audio_backend_available() {
        return unavailable::<T>(&request);
    }
    let result = match request.operation {
        AUDIO_OPEN => open_call::<T>(&request, format.unwrap(), owner),
        AUDIO_CONFIGURE => configure_call::<T>(&request, format.unwrap(), owner),
        AUDIO_WRITE => write_call::<T>(&request, owner),
        AUDIO_STATUS => status_call::<T>(&request, owner),
        _ => lifecycle_call::<T>(&request, owner),
    };
    match result {
        Ok(value) => value,
        Err(error) => self::error(error),
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::audio_abi::{
        AUDIO_CONFIGURE, AUDIO_DRAIN, AUDIO_OPEN, AUDIO_START, AUDIO_STATUS, AUDIO_WRITE,
    };
    use crate::runtime;
    use crate::runtime::tests::{
        block_count, reset_processes, set_available, set_current_id, set_running, set_startable,
        user_memory, Machine,
    };
    use crate::syscall::{dispatch, SYS_AUDIO};
    use std::vec;
    use std::vec::Vec;

    fn bytes_of<T>(value: &T) -> &[u8] {
        unsafe {
            core::slice::from_raw_parts((value as *const T).cast::<u8>(), core::mem::size_of::<T>())
        }
    }

    fn wide_format() -> AudioFormat {
        AudioFormat {
            sample_rate: 48_000,
            channels: 8,
            bits_per_sample: 32,
            channel_order: 0x7654_3210,
        }
    }

    fn reset_audio() {
        reset_processes();
        let audio = unsafe { &mut *audio() };
        for index in 0..MAX_STREAMS {
            if audio.streams[index].active {
                audio.free::<Machine>(index);
            }
        }
        *audio = Audio::new();
        set_available(usize::MAX);
        set_startable(true);
        crate::runtime::tests::set_audio_backend_available(true);
    }

    fn running_process(memory: &[u8]) -> (u32, usize) {
        reset_processes();
        set_available(usize::MAX);
        set_startable(true);
        let pid = crate::runtime::start::<Machine>("/bin/good", &[]).unwrap();
        let index = runtime::locked::<Machine, _>(|table| table.find(pid).unwrap());
        set_running(Some(index), memory);
        set_current_id(pid);
        (pid, index)
    }

    #[test]
    fn syscall_validates_input() {
        reset_audio();
        set_running(None, &[]);
        assert_eq!(
            dispatch::<Machine>(SYS_AUDIO, 0, 0, 0) as i64,
            AudioError::InvalidBuffer.code()
        );
        let mut request = AudioRequest::new(AUDIO_WRITE);
        request.handle = 1;
        request.buffer = 73;
        request.frames = AUDIO_MAX_BUFFER_FRAMES + 1;
        let mut memory = vec![0u8; 1];
        memory.extend_from_slice(bytes_of(&request));
        set_running(None, &memory);
        assert_eq!(
            dispatch::<Machine>(SYS_AUDIO, 1, 0, 0) as i64,
            AudioError::InvalidBuffer.code()
        );
    }

    #[test]
    fn syscall_without_backend_reports_unavailable_without_opening_a_stream() {
        reset_audio();
        crate::runtime::tests::set_audio_backend_available(false);
        let mut memory = vec![0u8; 512];
        let (pid, index) = running_process(&memory);
        let request_address = 1u64;
        let format_address = 73u64;
        let state_address = 105u64;
        let mut request = AudioRequest::new(AUDIO_OPEN);
        request.format = format_address;
        request.state = state_address;
        memory[1..73].copy_from_slice(bytes_of(&request));
        memory[73..105].copy_from_slice(bytes_of(&AudioFormat::stereo_s16(48_000)));
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(
            dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0) as i64,
            AudioError::DeviceUnavailable.code()
        );
        let state = &user_memory()[state_address as usize..state_address as usize + 104];
        assert_eq!(u64::from_le_bytes(state[8..16].try_into().unwrap()), AUDIO_STATE_ERROR);
        assert_eq!(
            i64::from_le_bytes(state[88..96].try_into().unwrap()),
            AudioError::DeviceUnavailable.code()
        );
        assert!(unsafe { &*audio() }.streams.iter().all(|stream| !stream.active));
        reset_audio();
    }

    #[test]
    fn syscall_write_cleans_up_after_invalid_buffers_and_allocation_failure() {
        reset_audio();
        let mut memory = vec![0u8; 512];
        let (pid, index) = running_process(&memory);
        let request_address = 1u64;
        let format_address = 73u64;
        let state_address = 105u64;
        let mut request = AudioRequest::new(AUDIO_OPEN);
        request.format = format_address;
        request.state = state_address;
        memory[1..73].copy_from_slice(bytes_of(&request));
        memory[73..105].copy_from_slice(bytes_of(&AudioFormat::stereo_s16(48_000)));
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0), 0);
        let opened = user_memory();
        let handle = u64::from_le_bytes(
            opened[state_address as usize..state_address as usize + 8]
                .try_into()
                .unwrap(),
        );

        let mut request = AudioRequest::new(AUDIO_WRITE);
        request.handle = handle;
        request.buffer = 600;
        request.frames = 1;
        memory[1..73].copy_from_slice(bytes_of(&request));
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(
            dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0) as i64,
            AudioError::InvalidBuffer.code()
        );

        request.buffer = 256;
        memory[1..73].copy_from_slice(bytes_of(&request));
        memory[256..260].copy_from_slice(&[1, 2, 3, 4]);
        set_running(Some(index), &memory);
        set_current_id(pid);
        set_available(0);
        assert_eq!(
            dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0) as i64,
            AudioError::NoMemory.code()
        );

        set_available(usize::MAX);
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0), 1);

        request.buffer = 0;
        request.frames = 0;
        memory[1..73].copy_from_slice(bytes_of(&request));
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0), 0);
        let audio = unsafe { &*audio() };
        let stream = audio
            .streams
            .iter()
            .find(|stream| stream.handle == handle)
            .unwrap();
        assert!(!stream.writing);
        assert_eq!(stream.len / stream.frame_size, 1);
        reset_audio();
    }

    #[test]
    fn configure_with_invalid_status_output_does_not_change_stream() {
        reset_audio();
        let mut memory = vec![0u8; 512];
        let (pid, index) = running_process(&memory);
        let request_address = 1u64;
        let format_address = 73u64;
        let state_address = 105u64;
        let mut request = AudioRequest::new(AUDIO_OPEN);
        request.format = format_address;
        request.state = state_address;
        memory[1..73].copy_from_slice(bytes_of(&request));
        memory[73..105].copy_from_slice(bytes_of(&AudioFormat::stereo_s16(48_000)));
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0), 0);
        let opened = user_memory();
        let handle = u64::from_le_bytes(
            opened[state_address as usize..state_address as usize + 8]
                .try_into()
                .unwrap(),
        );

        let mut request = AudioRequest::new(AUDIO_CONFIGURE);
        request.handle = handle;
        request.format = format_address;
        request.state = 600;
        memory[1..73].copy_from_slice(bytes_of(&request));
        memory[73..105].copy_from_slice(bytes_of(&AudioFormat::mono_s16(44_100)));
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(
            dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0) as i64,
            AudioError::InvalidBuffer.code()
        );

        let mut request = AudioRequest::new(AUDIO_STATUS);
        request.handle = handle;
        request.state = state_address;
        memory[1..73].copy_from_slice(bytes_of(&request));
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0), 0);
        let state = &user_memory()[state_address as usize..state_address as usize + 104];
        assert_eq!(u64::from_le_bytes(state[24..32].try_into().unwrap()), 2);
        reset_audio();
    }

    #[test]
    fn ring_preserves_order_across_wrap_and_page_boundaries() {
        reset_audio();
        let mut audio = Audio::new();
        let handle = audio.allocate::<Machine>(7, wide_format()).unwrap();
        let index = audio.find(handle, 7).unwrap();
        let capacity = audio.streams[index].capacity;
        let frame_size = audio.streams[index].frame_size;
        let first: Vec<u8> = (0..capacity * frame_size)
            .map(|at| (at % 251) as u8)
            .collect();
        assert_eq!(audio.write(index, &first), Ok(capacity as u64));
        let consumed = capacity - 24;
        let mut output = vec![0; consumed * frame_size];
        assert_eq!(
            audio.consume(handle, &mut output),
            Err(AudioError::InvalidState)
        );
        audio.streams[index].state = AUDIO_STATE_RUNNING;
        assert_eq!(audio.consume(handle, &mut output), Ok(consumed as u64));
        assert_eq!(output, first[..consumed * frame_size]);
        let second: Vec<u8> = (0..consumed * frame_size)
            .map(|at| (at % 241) as u8)
            .collect();
        assert_eq!(audio.write(index, &second), Ok(consumed as u64));
        let mut output = vec![0; capacity * frame_size];
        assert_eq!(audio.consume(handle, &mut output), Ok(capacity as u64));
        let expected = [&first[consumed * frame_size..], &second].concat();
        assert_eq!(output, expected);
        audio.free::<Machine>(index);
    }

    #[test]
    fn bounded_writes_and_device_periods_report_overruns_and_underruns() {
        reset_audio();
        let mut audio = Audio::new();
        let handle = audio.allocate::<Machine>(7, wide_format()).unwrap();
        let index = audio.find(handle, 7).unwrap();
        let capacity = audio.streams[index].capacity;
        let frame_size = audio.streams[index].frame_size;
        let input = vec![0x5a; (capacity + 3) * frame_size];
        assert_eq!(audio.write(index, &input), Ok(capacity as u64));
        assert_eq!(audio.streams[index].overruns, 3);
        assert_eq!(audio.write(index, &[0; 4]), Err(AudioError::InvalidBuffer));
        assert_eq!(audio.streams[index].overruns, 3);
        assert_eq!(
            audio.write(index, &vec![0; frame_size]),
            Err(AudioError::Busy)
        );
        assert_eq!(audio.streams[index].overruns, 4);
        audio.streams[index].state = AUDIO_STATE_RUNNING;
        let mut output = vec![0; 4 * frame_size];
        assert_eq!(audio.consume(handle, &mut output), Ok(4));
        assert_eq!(audio.streams[index].underruns, 0);
        audio.streams[index].len = 0;
        audio.streams[index].head = 0;
        audio.streams[index].tail = 0;
        assert_eq!(audio.consume(handle, &mut output), Ok(0));
        assert!(output.iter().all(|byte| *byte == 0));
        assert_eq!(audio.streams[index].underruns, 1);
        let input = vec![0x11; 2 * frame_size];
        assert_eq!(audio.write(index, &input), Ok(2));
        assert_eq!(audio.consume(handle, &mut output), Ok(2));
        assert_eq!(&output[..2 * frame_size], &input);
        assert!(output[2 * frame_size..].iter().all(|byte| *byte == 0));
        assert_eq!(audio.streams[index].underruns, 2);
        audio.free::<Machine>(index);
    }

    #[test]
    fn drain_finishes_only_after_the_queue_is_consumed() {
        reset_audio();
        let mut audio = Audio::new();
        let handle = audio.allocate::<Machine>(7, wide_format()).unwrap();
        let index = audio.find(handle, 7).unwrap();
        let frame_size = audio.streams[index].frame_size;
        audio.streams[index].state = AUDIO_STATE_RUNNING;
        let input = vec![0x22; 2 * frame_size];
        assert_eq!(audio.write(index, &input), Ok(2));
        audio.streams[index].state =
            transition_buffered(audio.streams[index].state, AUDIO_DRAIN, 2).unwrap();
        assert_eq!(audio.streams[index].state, AUDIO_STATE_DRAINING);
        let mut output = vec![0; 2 * frame_size];
        assert_eq!(audio.consume(handle, &mut output), Ok(2));
        assert_eq!(audio.streams[index].state, AUDIO_STATE_READY);
        assert_eq!(audio.streams[index].underruns, 0);
        audio.free::<Machine>(index);
    }

    #[test]
    fn ownership_allocation_failure_and_process_release_are_checked() {
        reset_audio();
        let before = block_count();
        let mut audio = Audio::new();
        let handle = audio.allocate::<Machine>(7, wide_format()).unwrap();
        assert!(audio.find(handle, 8).is_none());
        assert_eq!(block_count(), before + 1);
        audio.release_process::<Machine>(7);
        assert!(audio.find(handle, 7).is_none());
        assert_eq!(block_count(), before);
        set_available(0);
        assert_eq!(
            audio.allocate::<Machine>(7, wide_format()),
            Err(AudioError::NoMemory)
        );
        assert_eq!(block_count(), before);
        set_available(usize::MAX);
    }

    #[test]
    fn syscall_stream_is_released_when_its_process_is_killed() {
        reset_audio();
        let format = AudioFormat::stereo_s16(48_000);
        let mut memory = vec![0u8; 512];
        let request_address = 1u64;
        let format_address = 73u64;
        let state_address = 105u64;
        let mut request = AudioRequest::new(AUDIO_OPEN);
        request.format = format_address;
        request.state = state_address;
        memory[1..73].copy_from_slice(bytes_of(&request));
        memory[73..105].copy_from_slice(bytes_of(&format));
        let (pid, index) = running_process(&memory);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0), 0);
        let state = &user_memory()[state_address as usize..state_address as usize + 104];
        let handle = u64::from_le_bytes(state[..8].try_into().unwrap());
        assert_ne!(handle, 0);
        let before = block_count();
        let pcm_address = 256u64;
        let pcm = [0x33u8; 8];
        memory[pcm_address as usize..pcm_address as usize + pcm.len()].copy_from_slice(&pcm);
        let mut request = AudioRequest::new(AUDIO_WRITE);
        request.handle = handle;
        request.buffer = pcm_address;
        request.frames = 2;
        memory[1..73].copy_from_slice(bytes_of(&request));
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0), 2);
        let mut request = AudioRequest::new(AUDIO_START);
        request.handle = handle;
        memory[1..73].copy_from_slice(bytes_of(&request));
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, request_address, 0, 0), 0);
        set_running(None, &[]);
        assert_eq!(crate::runtime::kill::<Machine>(pid), Ok(()));
        assert_eq!(block_count(), before - 1);
        reset_audio();
    }
}
