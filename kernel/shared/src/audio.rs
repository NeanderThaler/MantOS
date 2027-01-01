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

/// A target playback backend. The shared core owns stream state and PCM rings;
/// the backend owns only device state and hardware access.
pub trait AudioBackend {
    /// Receives a snapshot of all active streams. A handle absent from a later
    /// snapshot has been closed, including by process exit. The callback runs
    /// without the stream-table lock and may call [`consume`] for a listed handle.
    /// It must be bounded and nonblocking. Call [`poll`] from a kernel thread,
    /// not from an interrupt handler; interrupts are restored to their caller's
    /// state around the callback.
    fn poll(&mut self, streams: &[AudioStreamState]) -> Result<(), AudioError>;
}

#[derive(Clone, Copy)]
struct Stream {
    active: bool,
    handle: u64,
    owner: u32,
    service_owned: bool,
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
        service_owned: false,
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
    // Polling takes the backend out of the table so the callback can lock the
    // table again through `consume` or process cleanup.
    backend: Option<&'static mut dyn AudioBackend>,
    polling: bool,
}

impl Audio {
    pub const fn new() -> Self {
        Self {
            streams: [Stream::EMPTY; MAX_STREAMS],
            next_handle: 1,
            backend: None,
            polling: false,
        }
    }

    fn snapshots(&self, output: &mut [AudioStreamState]) -> usize {
        let mut count = 0;
        for stream in self
            .streams
            .iter()
            .filter(|stream| stream.active && !stream.service_owned)
        {
            if count == output.len() {
                break;
            }
            output[count] = stream.snapshot();
            count += 1;
        }
        count
    }

    fn begin_poll(&mut self) -> Result<&'static mut dyn AudioBackend, AudioError> {
        if self.polling {
            return Err(AudioError::Busy);
        }
        let backend = self.backend.take().ok_or(AudioError::DeviceUnavailable)?;
        self.polling = true;
        Ok(backend)
    }

    fn end_poll(&mut self, backend: &'static mut dyn AudioBackend) {
        self.backend = Some(backend);
        self.polling = false;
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

    fn next_handle(&mut self) -> Result<u64, AudioError> {
        if self.streams.iter().any(|stream| stream.handle == self.next_handle) {
            return Err(AudioError::NoMemory);
        }
        let handle = self.next_handle;
        self.next_handle = self.next_handle.checked_add(1).unwrap_or(1);
        Ok(handle)
    }

    fn install<T: Target>(
        &mut self,
        owner: u32,
        handle: u64,
        format: AudioFormat,
        service_owned: bool,
    ) -> Result<(), AudioError> {
        let frame_size = format
            .frame_size()
            .map_err(|_| AudioError::UnsupportedFormat)? as usize;
        let Some(index) = self
            .streams
            .iter()
            .position(|stream| !stream.active && !stream.writing)
        else {
            return Err(AudioError::NoMemory);
        };
        let buffer = T::allocate_block(BUFFER_ORDER).ok_or(AudioError::NoMemory)?;
        self.streams[index] = Stream {
            active: true,
            handle,
            owner,
            service_owned,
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
        Ok(())
    }

    fn allocate<T: Target>(&mut self, owner: u32, format: AudioFormat) -> Result<u64, AudioError> {
        let handle = self.next_handle()?;
        self.install::<T>(owner, handle, format, false)?;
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

    fn release_service_streams<T: Target>(&mut self) {
        for index in 0..MAX_STREAMS {
            if self.streams[index].active && self.streams[index].service_owned {
                self.free::<T>(index);
            }
        }
    }

    #[cfg(test)]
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
        if stream.service_owned {
            return Err(AudioError::InvalidState);
        }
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

    fn begin_service(
        &mut self,
        handle: u64,
        owner: u32,
    ) -> Result<(usize, AudioFormat, usize, usize), AudioError> {
        let index = self.find(handle, owner).ok_or(AudioError::InvalidHandle)?;
        let stream = &mut self.streams[index];
        if !stream.service_owned {
            return Err(AudioError::InvalidHandle);
        }
        if stream.writing {
            return Err(AudioError::Busy);
        }
        stream.writing = true;
        Ok((
            index,
            stream.format,
            stream.frame_size,
            stream.capacity,
        ))
    }

    fn apply_service_state(
        &mut self,
        index: usize,
        state: AudioStreamState,
    ) -> Result<(), AudioError> {
        let stream = &mut self.streams[index];
        if !stream.active
            || !stream.service_owned
            || stream.handle != state.handle
            || stream.format.sample_rate != state.sample_rate
            || stream.format.channels != state.channels
            || stream.format.bits_per_sample != state.bits_per_sample
            || stream.format.channel_order != state.channel_order
        {
            return Err(AudioError::DeviceUnavailable);
        }
        let buffered = (state.buffered_frames as usize)
            .checked_mul(stream.frame_size)
            .ok_or(AudioError::DeviceUnavailable)?;
        if buffered > stream.capacity_bytes() {
            return Err(AudioError::DeviceUnavailable);
        }
        stream.state = state.state;
        stream.len = buffered;
        stream.position = state.position_frames;
        stream.underruns = state.underruns;
        // The kernel accounts rejected service writes, including frames which
        // were never sent because the service ring was full.
        stream.volume = state.volume;
        stream.error = state.error;
        stream.head = 0;
        stream.tail = 0;
        Ok(())
    }

    fn account_service_overruns(&mut self, index: usize, frames: u64) {
        if let Some(stream) = self.streams.get_mut(index) {
            if stream.active && stream.service_owned {
                stream.overruns = stream.overruns.saturating_add(frames);
            }
        }
    }

    /// Copies one device period into `output`, filling missing frames with silence.
    fn consume(&mut self, handle: u64, output: &mut [u8]) -> Result<u64, AudioError> {
        let index = self.find_handle(handle).ok_or(AudioError::InvalidHandle)?;
        let stream = &mut self.streams[index];
        if stream.service_owned {
            return Err(AudioError::InvalidState);
        }
        if stream.writing {
            return Err(AudioError::Busy);
        }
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

/// Registers the one playback backend of a target. Call it once during target
/// initialization, before starting programs.
pub fn register_backend<T: Target>(
    backend: &'static mut dyn AudioBackend,
) -> Result<(), AudioError> {
    locked::<T, _>(|audio| {
        if audio.polling || audio.backend.is_some() {
            return Err(AudioError::Busy);
        }
        audio.backend = Some(backend);
        Ok(())
    })
}

/// Removes the registered backend. The backend must remain alive until this
/// call returns; an active poll rejects it.
pub fn unregister_backend<T: Target>() -> Result<(), AudioError> {
    locked::<T, _>(|audio| {
        if audio.polling {
            return Err(AudioError::Busy);
        }
        audio.backend = None;
        Ok(())
    })
}

/// Whether a playback backend is registered.
pub fn backend_available<T: Target>() -> bool {
    locked::<T, _>(|audio| audio.backend.is_some() || audio.polling)
}

/// Polls the registered backend with a consistent snapshot of the stream table.
/// The backend can call [`consume`] from the callback. A closed handle then
/// returns `InvalidHandle`, so process exit and close-during-write are safe.
pub fn poll<T: Target>() -> Result<(), AudioError> {
    let saved = T::interrupt_save();
    let backend = match unsafe { &mut *audio() }.begin_poll() {
        Ok(backend) => backend,
        Err(error) => {
            T::interrupt_restore(saved);
            return Err(error);
        }
    };
    let mut states = [AudioStreamState::EMPTY; MAX_STREAMS];
    let count = unsafe { &*audio() }.snapshots(&mut states);
    T::interrupt_restore(saved);

    // No table reference is live during the callback. `consume` and process
    // cleanup can therefore lock the table again; a closed handle is rejected.
    let result = backend.poll(&states[..count]);

    locked::<T, _>(|audio| audio.end_poll(backend));
    result
}

#[cfg(test)]
fn reset_backend<T: Target>() {
    locked::<T, _>(|audio| {
        audio.backend = None;
        audio.polling = false;
    });
}

pub fn invalidate_service_streams<T: Target>() {
    locked::<T, _>(|audio| audio.release_service_streams::<T>());
}

pub fn release_process<T: Target>(owner: u32) {
    let service_stopped = crate::messages::service_owner::<T>(
        crate::audio_broker::AUDIO_SERVICE_NAME,
    ) == Some(owner);
    let mut handles = [0u64; MAX_STREAMS];
    let count = locked::<T, _>(|audio| {
        let mut count = 0;
        for stream in audio
            .streams
            .iter()
            .filter(|stream| stream.active && stream.service_owned && stream.owner == owner)
        {
            handles[count] = stream.handle;
            count += 1;
        }
        audio.release_process::<T>(owner);
        if service_stopped {
            audio.release_service_streams::<T>();
        }
        count
    });
    let mut queued = true;
    for index in 0..count {
        let mut close = crate::audio_broker::BrokerRequest::new(AUDIO_CLOSE);
        close.handle = handles[index];
        if crate::audio_broker::BrokerClient::call_async::<T>(&close, owner).is_err() {
            queued = false;
            break;
        }
    }
    if !queued {
        invalidate_service_streams::<T>();
    }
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
                stream.active = false;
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

fn broker_request(request: &AudioRequest, format: AudioFormat) -> crate::audio_broker::BrokerRequest {
    let mut broker = crate::audio_broker::BrokerRequest::new(request.operation);
    broker.handle = request.handle;
    broker.format = format;
    broker.frames = request.frames;
    broker.volume = request.volume;
    broker
}

fn close_service_stream<T: Target>(handle: u64) {
    let mut close = crate::audio_broker::BrokerRequest::new(AUDIO_CLOSE);
    close.handle = handle;
    let _ = crate::audio_broker::BrokerClient::call::<T>(&close, &[], None);
}

fn check_state_output<T: Target>(address: u64) -> Result<(), AudioError> {
    if T::writable(address, core::mem::size_of::<AudioStreamState>()) {
        Ok(())
    } else {
        Err(AudioError::InvalidBuffer)
    }
}

fn copy_state<T: Target>(address: u64, state: &AudioStreamState) -> Result<(), AudioError> {
    if T::copy_to_user(address, record_bytes(state)) {
        Ok(())
    } else {
        Err(AudioError::InvalidBuffer)
    }
}

fn service_open_call<T: Target>(
    request: &AudioRequest,
    format: AudioFormat,
    owner: u32,
) -> Result<u64, AudioError> {
    check_state_output::<T>(request.state)?;
    let handle = locked::<T, _>(|audio| audio.next_handle())?;
    let mut broker = broker_request(request, format);
    broker.handle = handle;
    let response = match crate::audio_broker::BrokerClient::call::<T>(
        &broker,
        &[],
        Some(format),
    ) {
        Ok(response) => response,
        Err(error) => {
            close_service_stream::<T>(handle);
            return Err(error);
        }
    };
    if response.state.state != AUDIO_STATE_READY
        || response.state.buffered_frames != 0
        || response.state.position_frames != 0
    {
        close_service_stream::<T>(handle);
        return Err(AudioError::DeviceUnavailable);
    }
    let installed = locked::<T, _>(|audio| {
        audio.install::<T>(owner, handle, format, true)?;
        let index = audio.find(handle, owner).unwrap();
        audio.apply_service_state(index, response.state)
    });
    if let Err(error) = installed {
        locked::<T, _>(|audio| {
            if let Some(index) = audio.find(handle, owner) {
                audio.free::<T>(index);
            }
        });
        close_service_stream::<T>(handle);
        return Err(error);
    }
    let state = locked::<T, _>(|audio| {
        let index = audio.find(handle, owner).unwrap();
        audio.streams[index].snapshot()
    });
    if let Err(error) = copy_state::<T>(request.state, &state) {
        locked::<T, _>(|audio| {
            if let Some(index) = audio.find(handle, owner) {
                audio.free::<T>(index);
            }
        });
        close_service_stream::<T>(handle);
        return Err(error);
    }
    Ok(0)
}

fn service_configure_call<T: Target>(
    request: &AudioRequest,
    format: AudioFormat,
    owner: u32,
) -> Result<u64, AudioError> {
    check_state_output::<T>(request.state)?;
    let (index, _, _, _) = locked::<T, _>(|audio| audio.begin_service(request.handle, owner))?;
    let result = (|| {
        let next = locked::<T, _>(|audio| {
            let stream = &audio.streams[index];
            if stream.len != 0 {
                return Err(AudioError::Busy);
            }
            transition_buffered(stream.state, AUDIO_CONFIGURE, 0)
        })?;
        let broker = broker_request(request, format);
        let response = crate::audio_broker::BrokerClient::call::<T>(
            &broker,
            &[],
            Some(format),
        )?;
        if response.state.state != next {
            return Err(AudioError::DeviceUnavailable);
        }
        locked::<T, _>(|audio| {
            let stream = &mut audio.streams[index];
            stream.format = format;
            stream.frame_size = format.frame_size()? as usize;
            stream.capacity = BUFFER_BYTES / stream.frame_size;
            audio.apply_service_state(index, response.state)
        })?;
        let state = locked::<T, _>(|audio| audio.streams[index].snapshot());
        copy_state::<T>(request.state, &state)
    })();
    locked::<T, _>(|audio| audio.finish_write::<T>(index, result.map(|_| 0)))
}

fn service_status_call<T: Target>(request: &AudioRequest, owner: u32) -> Result<u64, AudioError> {
    check_state_output::<T>(request.state)?;
    let (index, format, _, _) = locked::<T, _>(|audio| audio.begin_service(request.handle, owner))?;
    let result = (|| {
        let broker = broker_request(request, AudioFormat::EMPTY);
        let response = crate::audio_broker::BrokerClient::call::<T>(
            &broker,
            &[],
            Some(format),
        )?;
        locked::<T, _>(|audio| audio.apply_service_state(index, response.state))?;
        let state = locked::<T, _>(|audio| audio.streams[index].snapshot());
        copy_state::<T>(request.state, &state)
    })();
    locked::<T, _>(|audio| audio.finish_write::<T>(index, result.map(|_| 0)))
}

fn service_write_call<T: Target>(request: &AudioRequest, owner: u32) -> Result<u64, AudioError> {
    let mut index = usize::MAX;
    let mut accepted_total = 0u64;
    let result = (|| {
        let begun = locked::<T, _>(|audio| audio.begin_service(request.handle, owner))?;
        index = begun.0;
        let (_, format, frame_size, _) = begun;
        let requested = usize::try_from(request.frames).map_err(|_| AudioError::InvalidBuffer)?;
        let total_bytes = requested
            .checked_mul(frame_size)
            .ok_or(AudioError::InvalidBuffer)?;
        if requested == 0 {
            let broker = broker_request(request, AudioFormat::EMPTY);
            let response = crate::audio_broker::BrokerClient::call::<T>(&broker, &[], None)?;
            return Ok(response.result as u64);
        }
        let input = T::user_buffer(request.buffer, total_bytes, false)
            .ok_or(AudioError::InvalidBuffer)?;
        let mut chunks = crate::audio_broker::PcmChunks::new(format, request.frames, 0)?;
        loop {
            let free = locked::<T, _>(|audio| {
                let stream = &audio.streams[index];
                stream.capacity - stream.len / stream.frame_size
            });
            let Some(chunk) = chunks.next_with_limit(free as u64)? else {
                if accepted_total == 0 {
                    return Err(AudioError::Busy);
                }
                break;
            };
            let input_offset = usize::try_from(chunk.offset)
                .map_err(|_| AudioError::InvalidBuffer)?
                .checked_mul(frame_size)
                .ok_or(AudioError::InvalidBuffer)?;
            let length = usize::try_from(chunk.length).map_err(|_| AudioError::InvalidBuffer)?;
            let Some(scratch) = T::allocate_block(0) else {
                return Err(AudioError::NoMemory);
            };
            let call_result = (|| {
                unsafe {
                    core::ptr::copy_nonoverlapping(input.as_ptr().add(input_offset), scratch, length);
                }
                let pcm = unsafe { core::slice::from_raw_parts(scratch, length) };
                let mut broker = broker_request(request, AudioFormat::EMPTY);
                broker.frames = chunk.frames;
                broker.offset = 0;
                broker.length = chunk.length;
                broker.validate_buffer(format, pcm)?;
                let response = crate::audio_broker::BrokerClient::call::<T>(&broker, pcm, None)?;
                let accepted = usize::try_from(response.result)
                    .map_err(|_| AudioError::DeviceUnavailable)?;
                if accepted > chunk.frames as usize {
                    return Err(AudioError::DeviceUnavailable);
                }
                locked::<T, _>(|audio| {
                    let stream = &mut audio.streams[index];
                    let buffered = (stream.len / stream.frame_size)
                        .checked_add(accepted)
                        .ok_or(AudioError::DeviceUnavailable)?;
                    stream.len = buffered
                        .checked_mul(frame_size)
                        .ok_or(AudioError::DeviceUnavailable)?;
                    if stream.len > stream.capacity_bytes() {
                        return Err(AudioError::DeviceUnavailable);
                    }
                    Ok(())
                })?;
                Ok(accepted as u64)
            })();
            T::free_block(scratch, 0);
            let accepted = match call_result {
                Ok(accepted) => accepted,
                Err(AudioError::Busy) if accepted_total != 0 => break,
                Err(error) => return Err(error),
            };
            accepted_total = accepted_total
                .checked_add(accepted)
                .ok_or(AudioError::DeviceUnavailable)?;
            if accepted < chunk.frames {
                if accepted_total == 0 {
                    return Err(AudioError::Busy);
                }
                break;
            }
        }
        Ok(accepted_total)
    })();
    if index != usize::MAX
        && (result.is_ok() || matches!(&result, Err(AudioError::Busy)))
    {
        let rejected = request.frames.saturating_sub(accepted_total);
        locked::<T, _>(|audio| audio.account_service_overruns(index, rejected));
    }
    locked::<T, _>(|audio| {
        if index == usize::MAX {
            result
        } else {
            audio.finish_write::<T>(index, result)
        }
    })
}

fn service_lifecycle_call<T: Target>(
    request: &AudioRequest,
    owner: u32,
) -> Result<u64, AudioError> {
    let (index, format, _, _) = locked::<T, _>(|audio| audio.begin_service(request.handle, owner))?;
    let result = (|| {
        let next = locked::<T, _>(|audio| {
            let stream = &audio.streams[index];
            let buffered = (stream.len / stream.frame_size) as u64;
            transition_buffered(stream.state, request.operation, buffered)
        })?;
        let broker = broker_request(request, AudioFormat::EMPTY);
        let response = crate::audio_broker::BrokerClient::call::<T>(
            &broker,
            &[],
            Some(format),
        )?;
        if request.operation == AUDIO_CLOSE {
            return Ok(());
        }
        if response.state == AudioStreamState::EMPTY {
            locked::<T, _>(|audio| {
                let stream = &mut audio.streams[index];
                if request.operation == AUDIO_SET_VOLUME {
                    stream.volume = request.volume;
                } else {
                    stream.state = next;
                    if request.operation == AUDIO_STOP {
                        stream.head = 0;
                        stream.tail = 0;
                        stream.len = 0;
                    }
                }
                Ok(())
            })
        } else {
            if response.state.state != next
                || request.operation == AUDIO_SET_VOLUME
                    && response.state.volume != request.volume
            {
                return Err(AudioError::DeviceUnavailable);
            }
            locked::<T, _>(|audio| audio.apply_service_state(index, response.state))
        }
    })();
    if request.operation == AUDIO_CLOSE && result.is_ok() {
        locked::<T, _>(|audio| audio.free::<T>(index));
    }
    locked::<T, _>(|audio| audio.finish_write::<T>(index, result.map(|_| 0)))
}

fn service_owned_stream<T: Target>(handle: u64, owner: u32) -> Option<bool> {
    locked::<T, _>(|audio| {
        audio
            .find(handle, owner)
            .map(|index| audio.streams[index].service_owned)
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
    let service_available = crate::messages::service_available::<T>(
        crate::audio_broker::AUDIO_SERVICE_NAME,
    );
    let service_capable = T::service_audio_available();
    let use_service = if request.operation == AUDIO_OPEN {
        service_available && service_capable
    } else {
        match service_owned_stream::<T>(request.handle, owner) {
            Some(service_owned) => service_owned,
            None => service_available && service_capable,
        }
    };
    if use_service {
        if !service_available || !T::service_audio_available() {
            return unavailable::<T>(&request);
        }
        crate::runtime::set_busy::<T>();
        let result = match request.operation {
            AUDIO_OPEN => service_open_call::<T>(&request, format.unwrap(), owner),
            AUDIO_CONFIGURE => service_configure_call::<T>(&request, format.unwrap(), owner),
            AUDIO_WRITE => service_write_call::<T>(&request, owner),
            AUDIO_STATUS => service_status_call::<T>(&request, owner),
            _ => service_lifecycle_call::<T>(&request, owner),
        };
        crate::runtime::finish_busy::<T>();
        return match result {
            Ok(value) => value,
            Err(error) => self::error(error),
        };
    }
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
        block_count, interrupts_disabled, reset_processes, set_available, set_current_id,
        set_running, set_startable, user_memory, Machine,
    };
    use crate::switching::Hardware;
    use crate::syscall::{dispatch, SYS_AUDIO};
    use std::boxed::Box;
    use std::vec;
    use std::vec::Vec;
    use std::cell::RefCell;

    struct BrokerMockState {
        requests: Vec<(u32, Vec<u8>)>,
        responses: Vec<Vec<u8>>,
        answer: Vec<u8>,
        timeout: bool,
    }

    std::thread_local! {
        static BROKER_MOCK: RefCell<BrokerMockState> = RefCell::new(BrokerMockState {
            requests: Vec::new(),
            responses: Vec::new(),
            answer: Vec::new(),
            timeout: false,
        });
    }

    fn broker_wait(number: u64) {
        let (caller, request) = crate::messages::request_snapshot_for_test::<Machine>(number);
        BROKER_MOCK.with(|mock| {
            let mut mock = mock.borrow_mut();
            mock.requests.push((caller, request));
            if mock.timeout {
                crate::runtime::tests::set_ticks(u64::MAX);
                return;
            }
            let answer = if mock.responses.is_empty() {
                mock.answer.clone()
            } else {
                mock.responses.remove(0)
            };
            crate::messages::answer_request_for_test::<Machine>(number, &answer);
        });
    }

    struct BrokerMock;

    impl BrokerMock {
        fn new(responses: Vec<Vec<u8>>) {
            BROKER_MOCK.with(|mock| {
                *mock.borrow_mut() = BrokerMockState {
                    requests: Vec::new(),
                    responses,
                    answer: Vec::new(),
                    timeout: false,
                };
            });
            crate::messages::set_test_wait_hook(Some(broker_wait));
        }

        fn uninstall() {
            crate::messages::set_test_wait_hook(None);
        }

        fn requests() -> Vec<(u32, Vec<u8>)> {
            BROKER_MOCK.with(|mock| mock.borrow().requests.clone())
        }

        fn answer(answer: Vec<u8>) {
            BROKER_MOCK.with(|mock| mock.borrow_mut().answer = answer);
        }

        fn timeout() {
            BROKER_MOCK.with(|mock| mock.borrow_mut().timeout = true);
        }
    }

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
        reset_backend::<Machine>();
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
        crate::runtime::tests::set_service_audio_available(true);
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

    fn broker_state(handle: u64, format: AudioFormat, state: u64) -> AudioStreamState {
        AudioStreamState {
            handle,
            state,
            sample_rate: format.sample_rate,
            channels: format.channels,
            bits_per_sample: format.bits_per_sample,
            channel_order: format.channel_order,
            ..AudioStreamState::EMPTY
        }
    }

    fn broker_response_bytes(response: crate::audio_broker::BrokerResponse) -> Vec<u8> {
        crate::audio_broker::response_bytes(&response).to_vec()
    }

    fn register_broker(memory: &mut [u8], pid: u32, index: usize) {
        let mut name = [0u8; 32];
        name[..13].copy_from_slice(b"audio-service");
        memory[..32].copy_from_slice(&name);
        set_running(Some(index), memory);
        set_current_id(pid);
        assert_eq!(crate::messages::module_register_name::<Machine>(name, 0), 0);
        assert_eq!(crate::messages::module_ready::<Machine>(name, pid, 0), 0);
    }

    fn install_service_stream(pid: u32, handle: u64, format: AudioFormat) {
        locked::<Machine, _>(|audio| {
            audio.install::<Machine>(pid, handle, format, true).unwrap();
            let index = audio.find(handle, pid).unwrap();
            audio.streams[index].state = AUDIO_STATE_READY;
        });
    }

    fn decode_broker_request(bytes: &[u8]) -> crate::audio_broker::BrokerRequest {
        assert!(bytes.len() >= crate::audio_broker::BROKER_HEADER_BYTES);
        unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast()) }
    }

    #[derive(Default)]
    struct MockState {
        calls: usize,
        snapshots: Vec<AudioStreamState>,
        consume: bool,
        reenter_poll: bool,
        unregister: bool,
        release: bool,
        close: bool,
        error: Option<AudioError>,
        interrupts_disabled: bool,
    }

    struct MockBackend {
        state: std::rc::Rc<std::cell::RefCell<MockState>>,
    }

    impl MockBackend {
        fn new() -> (Self, std::rc::Rc<std::cell::RefCell<MockState>>) {
            let state = std::rc::Rc::new(std::cell::RefCell::new(MockState::default()));
            (Self { state: state.clone() }, state)
        }
    }

    impl AudioBackend for MockBackend {
        fn poll(&mut self, streams: &[AudioStreamState]) -> Result<(), AudioError> {
            let (consume_pcm, reenter_poll, unregister, release, close, error) = {
                let mut state = self.state.borrow_mut();
                state.calls += 1;
                state.snapshots = streams.to_vec();
                state.interrupts_disabled = interrupts_disabled();
                (
                    state.consume,
                    state.reenter_poll,
                    state.unregister,
                    state.release,
                    state.close,
                    state.error,
                )
            };
            if consume_pcm {
                let mut output = [0x5au8; 8];
                let consumed = consume::<Machine>(streams[0].handle, &mut output)?;
                assert_eq!(consumed, 2);
                assert_eq!(output, [0x5a; 8]);
            }
            if reenter_poll {
                assert_eq!(poll::<Machine>(), Err(AudioError::Busy));
            }
            if unregister {
                assert_eq!(unregister_backend::<Machine>(), Err(AudioError::Busy));
                assert!(backend_available::<Machine>());
            }
            if release {
                release_process::<Machine>(7);
                assert_eq!(
                    consume::<Machine>(streams[0].handle, &mut [0; 8]),
                    Err(AudioError::InvalidHandle)
                );
            }
            if close {
                let table = unsafe { &mut *audio() };
                let index = table.find_handle(streams[0].handle).unwrap();
                table.streams[index].writing = true;
                table.free::<Machine>(index);
                assert!(table.streams[index].close_pending);
                assert_eq!(table.finish_write::<Machine>(index, Ok(0)), Ok(0));
                assert!(!table.streams[index].active);
            }
            match error {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }
    }

    fn register_mock(backend: &'static mut MockBackend) {
        assert_eq!(register_backend::<Machine>(backend), Ok(()));
        assert!(backend_available::<Machine>());
    }

    fn open_running_stream() -> u64 {
        let audio = unsafe { &mut *audio() };
        let handle = audio
            .allocate::<Machine>(7, AudioFormat::stereo_s16(48_000))
            .unwrap();
        let index = audio.find(handle, 7).unwrap();
        audio.streams[index].state = AUDIO_STATE_RUNNING;
        assert_eq!(audio.write(index, &[0x5a; 8]), Ok(2));
        handle
    }

    #[test]
    fn backend_registration_and_unavailable_polling_are_checked() {
        reset_audio();
        assert_eq!(poll::<Machine>(), Err(AudioError::DeviceUnavailable));
        assert!(!backend_available::<Machine>());

        let (backend, state) = MockBackend::new();
        register_mock(Box::leak(Box::new(backend)));
        assert_eq!(poll::<Machine>(), Ok(()));
        assert_eq!(state.borrow().calls, 1);
        assert!(state.borrow().snapshots.is_empty());
        assert!(!state.borrow().interrupts_disabled);

        let (other, _) = MockBackend::new();
        assert_eq!(
            register_backend::<Machine>(Box::leak(Box::new(other))),
            Err(AudioError::Busy)
        );
        assert_eq!(unregister_backend::<Machine>(), Ok(()));
        assert!(!backend_available::<Machine>());
        assert_eq!(poll::<Machine>(), Err(AudioError::DeviceUnavailable));
        reset_audio();
    }

    #[test]
    fn backend_receives_snapshots_and_can_consume_from_callback() {
        reset_audio();
        let handle = open_running_stream();
        let (backend, state) = MockBackend::new();
        state.borrow_mut().consume = true;
        register_mock(Box::leak(Box::new(backend)));
        assert_eq!(poll::<Machine>(), Ok(()));
        let state = state.borrow();
        assert_eq!(state.calls, 1);
        assert_eq!(state.snapshots.len(), 1);
        assert_eq!(state.snapshots[0].handle, handle);
        assert_eq!(state.snapshots[0].state, AUDIO_STATE_RUNNING);
        assert_eq!(state.snapshots[0].buffered_frames, 2);
        assert_eq!(state.snapshots[0].sample_rate, 48_000);
        assert_eq!(state.snapshots[0].channels, 2);
        assert_eq!(state.snapshots[0].bits_per_sample, 16);
        assert_eq!(state.snapshots[0].channel_order, 0x10);
        assert_eq!(state.snapshots[0].volume, AUDIO_VOLUME_UNITY);
        drop(state);
        let table = unsafe { &*audio() };
        let index = table.find_handle(handle).unwrap();
        assert_eq!(table.streams[index].len, 0);
        assert_eq!(table.streams[index].position, 2);
        assert_eq!(table.streams[index].underruns, 0);
        reset_audio();
    }

    #[test]
    fn backend_rejects_reentrant_poll_and_unregistration() {
        reset_audio();
        let (backend, state) = MockBackend::new();
        state.borrow_mut().reenter_poll = true;
        state.borrow_mut().unregister = true;
        register_mock(Box::leak(Box::new(backend)));
        assert_eq!(poll::<Machine>(), Ok(()));
        assert_eq!(state.borrow().calls, 1);
        assert_eq!(unregister_backend::<Machine>(), Ok(()));
        reset_audio();
    }

    #[test]
    fn backend_observes_process_release_and_close_during_write() {
        reset_audio();
        open_running_stream();
        let (backend, state) = MockBackend::new();
        state.borrow_mut().release = true;
        register_mock(Box::leak(Box::new(backend)));
        assert_eq!(poll::<Machine>(), Ok(()));
        assert!(unsafe { &*audio() }
            .streams
            .iter()
            .all(|stream| !stream.active));
        reset_audio();

        let handle = open_running_stream();
        let (backend, state) = MockBackend::new();
        state.borrow_mut().close = true;
        register_mock(Box::leak(Box::new(backend)));
        assert_eq!(poll::<Machine>(), Ok(()));
        assert!(unsafe { &*audio() }
            .streams
            .iter()
            .all(|stream| !stream.active));
        assert_eq!(
            consume::<Machine>(handle, &mut [0; 8]),
            Err(AudioError::InvalidHandle)
        );
        reset_audio();
    }

    #[test]
    fn closed_stream_slot_is_not_reused_until_write_finishes() {
        reset_audio();
        let mut table = Audio::new();
        let handles = (0..MAX_STREAMS)
            .map(|_| {
                table
                    .allocate::<Machine>(7, AudioFormat::stereo_s16(48_000))
                    .unwrap()
            })
            .collect::<Vec<_>>();
        let index = table.find_handle(handles[0]).unwrap();
        table.streams[index].writing = true;
        table.free::<Machine>(index);
        assert!(table.streams[index].close_pending);
        assert_eq!(
            table.allocate::<Machine>(7, AudioFormat::stereo_s16(48_000)),
            Err(AudioError::NoMemory)
        );
        assert_eq!(table.finish_write::<Machine>(index, Ok(0)), Ok(0));
        assert!(!table.streams[index].active);
        let replacement = table
            .allocate::<Machine>(7, AudioFormat::stereo_s16(48_000))
            .unwrap();
        let replacement_index = table.find_handle(replacement).unwrap();
        table.free::<Machine>(replacement_index);
        for index in 0..MAX_STREAMS {
            if table.streams[index].active {
                table.free::<Machine>(index);
            }
        }
        reset_audio();
    }

    #[test]
    fn close_during_write_invalidates_handle_and_defers_buffer_release() {
        reset_audio();
        let before = block_count();
        let handle = open_running_stream();
        assert_eq!(block_count(), before + 1);
        let index = {
            let table = unsafe { &mut *audio() };
            let index = table.find_handle(handle).unwrap();
            table.streams[index].writing = true;
            index
        };
        let mut request = AudioRequest::new(AUDIO_CLOSE);
        request.handle = handle;
        assert_eq!(lifecycle_call::<Machine>(&request, 7), Ok(0));
        let table = unsafe { &mut *audio() };
        assert!(table.find_handle(handle).is_none());
        assert!(table.streams[index].close_pending);
        assert_eq!(block_count(), before + 1);
        assert_eq!(table.finish_write::<Machine>(index, Ok(2)), Ok(2));
        assert_eq!(block_count(), before);
        assert!(!table.streams[index].active);
        reset_audio();
    }

    #[test]
    fn consume_rejects_a_stream_while_its_writer_is_active() {
        reset_audio();
        let handle = open_running_stream();
        let table = unsafe { &mut *audio() };
        let index = table.find_handle(handle).unwrap();
        table.streams[index].writing = true;
        assert_eq!(
            table.consume(handle, &mut [0; 8]),
            Err(AudioError::Busy)
        );
        assert_eq!(table.streams[index].len, 8);
        assert_eq!(table.streams[index].tail, 0);
        table.streams[index].writing = false;
        assert_eq!(table.consume(handle, &mut [0; 8]), Ok(2));
        reset_audio();
    }

    #[test]
    fn backend_callback_can_finish_drain_and_restore_interrupts() {
        reset_audio();
        let handle = open_running_stream();
        locked::<Machine, _>(|table| {
            let index = table.find_handle(handle).unwrap();
            table.streams[index].state =
                transition_buffered(AUDIO_STATE_RUNNING, AUDIO_DRAIN, 2).unwrap();
        });
        let (backend, state) = MockBackend::new();
        state.borrow_mut().consume = true;
        register_mock(Box::leak(Box::new(backend)));
        assert!(!interrupts_disabled());
        assert_eq!(poll::<Machine>(), Ok(()));
        assert!(!interrupts_disabled());
        locked::<Machine, _>(|table| {
            let index = table.find_handle(handle).unwrap();
            table.streams[index].state = AUDIO_STATE_DRAINING;
            table.streams[index].head = 0;
            table.streams[index].tail = 0;
            table.streams[index].len = 8;
        });
        let saved = Machine::interrupt_save();
        assert_eq!(poll::<Machine>(), Ok(()));
        assert!(interrupts_disabled());
        Machine::interrupt_restore(saved);
        locked::<Machine, _>(|table| {
            let index = table.find_handle(handle).unwrap();
            assert_eq!(table.streams[index].state, AUDIO_STATE_READY);
            assert_eq!(table.streams[index].len, 0);
        });
        reset_audio();
    }

    #[test]
    fn backend_error_is_returned_and_registration_is_restored() {
        reset_audio();
        let (backend, state) = MockBackend::new();
        state.borrow_mut().error = Some(AudioError::DeviceUnavailable);
        register_mock(Box::leak(Box::new(backend)));
        assert_eq!(poll::<Machine>(), Err(AudioError::DeviceUnavailable));
        assert!(backend_available::<Machine>());
        assert_eq!(poll::<Machine>(), Err(AudioError::DeviceUnavailable));
        assert_eq!(state.borrow().calls, 2);
        reset_audio();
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

    #[test]
    fn kernel_message_response_uses_kernel_slices() {
        reset_audio();
        let mut memory = vec![0u8; 256];
        let (pid, index) = running_process(&memory);
        register_broker(&mut memory, pid, index);
        BrokerMock::new(Vec::new());
        BrokerMock::answer(b"kernel-response".to_vec());
        let mut output = [0u8; 15];
        assert_eq!(
            crate::messages::call_kernel::<Machine>(
                "audio-service",
                b"request",
                &mut output,
                10,
            ),
            Ok(15)
        );
        assert_eq!(&output, b"kernel-response");
        let requests = BrokerMock::requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, pid);
        assert_eq!(requests[0].1, b"request");
        BrokerMock::uninstall();
        reset_audio();
    }

    #[test]
    fn registered_service_does_not_capture_kernel_streams() {
        reset_audio();
        let format = AudioFormat::stereo_s16(48_000);
        let mut memory = vec![0u8; 1024];
        let (pid, index) = running_process(&memory);
        let mut request = AudioRequest::new(AUDIO_OPEN);
        request.format = 256;
        request.state = 384;
        memory[128..200].copy_from_slice(bytes_of(&request));
        memory[256..288].copy_from_slice(bytes_of(&format));
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, 128, 0, 0), 0);
        let state = &user_memory()[384..488];
        let handle = u64::from_le_bytes(state[..8].try_into().unwrap());

        register_broker(&mut memory, pid, index);
        memory[512..516].copy_from_slice(&[1, 2, 3, 4]);
        let mut request = AudioRequest::new(AUDIO_WRITE);
        request.handle = handle;
        request.buffer = 512;
        request.frames = 1;
        memory[128..200].copy_from_slice(bytes_of(&request));
        set_running(Some(index), &memory);
        set_current_id(pid);
        BrokerMock::new(Vec::new());
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, 128, 0, 0), 1);
        assert!(BrokerMock::requests().is_empty());
        BrokerMock::uninstall();
        reset_audio();
    }

    #[test]
    fn service_configure_updates_format_and_capacity_together() {
        reset_audio();
        let old_format = AudioFormat::stereo_s16(48_000);
        let new_format = AudioFormat::mono_s16(44_100);
        let mut memory = vec![0u8; 2048];
        let (pid, index) = running_process(&memory);
        register_broker(&mut memory, pid, index);
        install_service_stream(pid, 41, old_format);
        memory[512..544].copy_from_slice(bytes_of(&new_format));
        let mut request = AudioRequest::new(AUDIO_CONFIGURE);
        request.handle = 41;
        request.format = 512;
        request.state = 600;
        memory[128..200].copy_from_slice(bytes_of(&request));
        set_running(Some(index), &memory);
        set_current_id(pid);
        BrokerMock::new(vec![broker_response_bytes(
            crate::audio_broker::BrokerResponse::with_state(
                0,
                broker_state(41, new_format, AUDIO_STATE_READY),
            ),
        )]);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, 128, 0, 0), 0);
        let requests = BrokerMock::requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(decode_broker_request(&requests[0].1).format, new_format);
        let audio = unsafe { &*audio() };
        let index = audio.find(41, pid).unwrap();
        let stream = &audio.streams[index];
        assert_eq!(stream.format, new_format);
        assert_eq!(stream.frame_size, 2);
        assert_eq!(stream.capacity, BUFFER_BYTES / 2);
        let state = &user_memory()[600..704];
        assert_eq!(u64::from_le_bytes(state[16..24].try_into().unwrap()), 44_100);
        BrokerMock::uninstall();
        reset_audio();
    }

    #[test]
    fn service_audio_requires_a_checked_consumption_path() {
        reset_audio();
        crate::runtime::tests::set_audio_backend_available(false);
        crate::runtime::tests::set_service_audio_available(false);
        let format = AudioFormat::stereo_s16(48_000);
        let mut memory = vec![0u8; 1024];
        let (pid, index) = running_process(&memory);
        register_broker(&mut memory, pid, index);
        let mut request = AudioRequest::new(AUDIO_OPEN);
        request.format = 256;
        request.state = 384;
        memory[128..200].copy_from_slice(bytes_of(&request));
        memory[256..288].copy_from_slice(bytes_of(&format));
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(
            dispatch::<Machine>(SYS_AUDIO, 128, 0, 0) as i64,
            AudioError::DeviceUnavailable.code()
        );
        assert!(unsafe { &*audio() }.streams.iter().all(|stream| !stream.active));
        reset_audio();
    }

    #[test]
    fn service_open_uses_kernel_handle_and_full_state() {
        reset_audio();
        let format = AudioFormat::stereo_s16(48_000);
        let mut memory = vec![0u8; 1024];
        let (pid, index) = running_process(&memory);
        register_broker(&mut memory, pid, index);
        let mut request = AudioRequest::new(AUDIO_OPEN);
        request.format = 256;
        request.state = 384;
        memory[128..200].copy_from_slice(bytes_of(&request));
        memory[256..288].copy_from_slice(bytes_of(&format));
        set_running(Some(index), &memory);
        set_current_id(pid);
        BrokerMock::new(vec![broker_response_bytes(
            crate::audio_broker::BrokerResponse::with_state(
                0,
                broker_state(1, format, AUDIO_STATE_READY),
            ),
        )]);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, 128, 0, 0), 0);
        let requests = BrokerMock::requests();
        assert_eq!(requests.len(), 1);
        let request = decode_broker_request(&requests[0].1);
        assert_eq!(request.operation, AUDIO_OPEN);
        assert_eq!(request.handle, 1);
        let audio = unsafe { &*audio() };
        let stream = audio.streams.iter().find(|stream| stream.handle == 1).unwrap();
        assert!(stream.service_owned);
        assert_eq!(stream.owner, pid);
        let state = &user_memory()[384..488];
        assert_eq!(u64::from_le_bytes(state[..8].try_into().unwrap()), 1);
        BrokerMock::uninstall();
        reset_audio();
    }

    #[test]
    fn service_open_rejects_a_nonempty_initial_queue() {
        reset_audio();
        let format = AudioFormat::stereo_s16(48_000);
        let mut memory = vec![0u8; 1024];
        let (pid, index) = running_process(&memory);
        register_broker(&mut memory, pid, index);
        let mut request = AudioRequest::new(AUDIO_OPEN);
        request.format = 256;
        request.state = 384;
        memory[128..200].copy_from_slice(bytes_of(&request));
        memory[256..288].copy_from_slice(bytes_of(&format));
        set_running(Some(index), &memory);
        set_current_id(pid);
        let mut initial = broker_state(1, format, AUDIO_STATE_READY);
        initial.buffered_frames = 1;
        BrokerMock::new(vec![broker_response_bytes(
            crate::audio_broker::BrokerResponse::with_state(0, initial),
        )]);
        assert_eq!(
            dispatch::<Machine>(SYS_AUDIO, 128, 0, 0) as i64,
            AudioError::DeviceUnavailable.code()
        );
        assert!(unsafe { &*audio() }.find(1, pid).is_none());
        let requests = BrokerMock::requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(decode_broker_request(&requests[1].1).operation, AUDIO_CLOSE);
        BrokerMock::uninstall();
        reset_audio();
    }

    #[test]
    fn kernel_transport_reports_missing_service_without_touching_output() {
        reset_audio();
        let memory = vec![0u8; 256];
        let (_pid, _index) = running_process(&memory);
        let mut output = [0x5au8; 4];
        assert_eq!(
            crate::messages::call_kernel::<Machine>(
                "audio-service",
                b"request",
                &mut output,
                10,
            ),
            Err(crate::message_abi::Error::NoService)
        );
        assert_eq!(output, [0x5a; 4]);
        reset_audio();
    }

    #[test]
    fn service_write_chunks_accept_empty_states_and_check_offsets() {
        reset_audio();
        let format = AudioFormat::stereo_s16(48_000);
        let mut memory = vec![0u8; 8192];
        let (pid, index) = running_process(&memory);
        register_broker(&mut memory, pid, index);
        install_service_stream(pid, 41, format);
        let pcm_address = 1024u64;
        for (at, byte) in memory[pcm_address as usize..pcm_address as usize + 4004]
            .iter_mut()
            .enumerate()
        {
            *byte = (at % 251) as u8;
        }
        let mut request = AudioRequest::new(AUDIO_WRITE);
        request.handle = 41;
        request.buffer = pcm_address;
        request.frames = 1001;
        memory[128..200].copy_from_slice(bytes_of(&request));
        set_running(Some(index), &memory);
        set_current_id(pid);
        BrokerMock::new(vec![
            broker_response_bytes(crate::audio_broker::BrokerResponse::new(1000)),
            broker_response_bytes(crate::audio_broker::BrokerResponse::new(1)),
        ]);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, 128, 0, 0), 1001);
        let requests = BrokerMock::requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].0, pid);
        assert_eq!(requests[0].1.len(), 4096);
        let first = decode_broker_request(&requests[0].1);
        assert_eq!((first.frames, first.offset, first.length), (1000, 0, 4000));
        assert_eq!(&requests[0].1[96..100], &memory[1024..1028]);
        let second = decode_broker_request(&requests[1].1);
        assert_eq!((second.frames, second.offset, second.length), (1, 0, 4));
        assert_eq!(&requests[1].1[96..100], &memory[5024..5028]);
        let audio = unsafe { &*audio() };
        let stream = audio.streams.iter().find(|stream| stream.handle == 41).unwrap();
        assert_eq!(stream.len, 4004);
        assert!(!stream.writing);
        BrokerMock::uninstall();
        reset_audio();
    }

    #[test]
    fn service_write_accounts_partial_and_full_ring_rejections() {
        reset_audio();
        let format = AudioFormat::stereo_s16(48_000);
        let mut memory = vec![0u8; 8192];
        let (pid, index) = running_process(&memory);
        register_broker(&mut memory, pid, index);
        install_service_stream(pid, 41, format);
        memory[1024..5028].fill(0x5a);
        let mut request = AudioRequest::new(AUDIO_WRITE);
        request.handle = 41;
        request.buffer = 1024;
        request.frames = 1001;
        memory[128..200].copy_from_slice(bytes_of(&request));
        set_running(Some(index), &memory);
        set_current_id(pid);
        BrokerMock::new(vec![
            broker_response_bytes(crate::audio_broker::BrokerResponse::new(256)),
            broker_response_bytes(crate::audio_broker::BrokerResponse::error(AudioError::Busy)),
        ]);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, 128, 0, 0), 256);
        let stream_index = {
            let table = unsafe { &*audio() };
            table.find(41, pid).unwrap()
        };
        assert_eq!(
            unsafe { &*audio() }.streams[stream_index].overruns,
            745
        );

        request.frames = 1;
        memory[128..200].copy_from_slice(bytes_of(&request));
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(
            dispatch::<Machine>(SYS_AUDIO, 128, 0, 0) as i64,
            AudioError::Busy.code()
        );
        assert_eq!(unsafe { &*audio() }.streams[stream_index].overruns, 746);
        assert_eq!(BrokerMock::requests().len(), 2);

        locked::<Machine, _>(|audio| {
            let stream = &mut audio.streams[stream_index];
            stream.len = stream.capacity_bytes();
        });
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(
            dispatch::<Machine>(SYS_AUDIO, 128, 0, 0) as i64,
            AudioError::Busy.code()
        );
        assert_eq!(unsafe { &*audio() }.streams[stream_index].overruns, 747);
        assert_eq!(BrokerMock::requests().len(), 2);

        locked::<Machine, _>(|audio| audio.streams[stream_index].len = 0);
        BrokerMock::uninstall();
        BrokerMock::new(vec![broker_response_bytes(
            crate::audio_broker::BrokerResponse::new(0),
        )]);
        set_running(Some(index), &memory);
        set_current_id(pid);
        assert_eq!(
            dispatch::<Machine>(SYS_AUDIO, 128, 0, 0) as i64,
            AudioError::Busy.code()
        );
        assert_eq!(unsafe { &*audio() }.streams[stream_index].overruns, 748);
        assert_eq!(BrokerMock::requests().len(), 1);
        BrokerMock::uninstall();
        reset_audio();
    }

    #[test]
    fn service_write_rejects_untrusted_counts_and_timeouts() {
        for timeout in [false, true] {
            reset_audio();
            let format = AudioFormat::stereo_s16(48_000);
            let mut memory = vec![0u8; 2048];
            let (pid, index) = running_process(&memory);
            register_broker(&mut memory, pid, index);
            install_service_stream(pid, 41, format);
            memory[512..516].copy_from_slice(&[1, 2, 3, 4]);
            let mut request = AudioRequest::new(AUDIO_WRITE);
            request.handle = 41;
            request.buffer = 512;
            request.frames = 1;
            memory[128..200].copy_from_slice(bytes_of(&request));
            set_running(Some(index), &memory);
            set_current_id(pid);
            if timeout {
                BrokerMock::new(Vec::new());
                BrokerMock::timeout();
            } else {
                BrokerMock::new(vec![broker_response_bytes(
                    crate::audio_broker::BrokerResponse::new(2),
                )]);
            }
            assert_eq!(
                dispatch::<Machine>(SYS_AUDIO, 128, 0, 0) as i64,
                AudioError::DeviceUnavailable.code()
            );
            let audio = unsafe { &*audio() };
            let stream = audio.streams.iter().find(|stream| stream.handle == 41).unwrap();
            assert!(!stream.writing);
            BrokerMock::uninstall();
        }
        reset_audio();
    }

    #[test]
    fn service_close_accepts_an_empty_state() {
        reset_audio();
        let format = AudioFormat::stereo_s16(48_000);
        let mut memory = vec![0u8; 512];
        let (pid, index) = running_process(&memory);
        register_broker(&mut memory, pid, index);
        install_service_stream(pid, 41, format);
        let mut request = AudioRequest::new(AUDIO_CLOSE);
        request.handle = 41;
        memory[128..200].copy_from_slice(bytes_of(&request));
        set_running(Some(index), &memory);
        set_current_id(pid);
        BrokerMock::new(vec![broker_response_bytes(
            crate::audio_broker::BrokerResponse::new(0),
        )]);
        assert_eq!(dispatch::<Machine>(SYS_AUDIO, 128, 0, 0), 0);
        assert!(unsafe { &*audio() }.find(41, pid).is_none());
        assert_eq!(BrokerMock::requests().len(), 1);
        BrokerMock::uninstall();
        reset_audio();
    }

    #[test]
    fn client_exit_queues_a_checked_service_close() {
        reset_audio();
        let format = AudioFormat::stereo_s16(48_000);
        let mut memory = vec![0u8; 2048];
        let (service_pid, index) = running_process(&memory);
        register_broker(&mut memory, service_pid, index);
        install_service_stream(8, 41, format);
        release_process::<Machine>(8);

        let mut name = [0u8; 32];
        name[..13].copy_from_slice(b"audio-service");
        let receive = crate::message_abi::Receive {
            name,
            output: 256,
            capacity: 512,
            timeout: 0,
            info: 512,
        };
        let receive_bytes = bytes_of(&receive);
        memory[128..128 + receive_bytes.len()].copy_from_slice(receive_bytes);
        set_running(Some(index), &memory);
        set_current_id(service_pid);
        let number = crate::messages::receive_service::<Machine>(128);
        assert!(number > 0);
        memory = user_memory();
        let request = decode_broker_request(&memory[256..352]);
        assert_eq!(request.operation, AUDIO_CLOSE);
        assert_eq!(request.handle, 41);
        assert_eq!(u64::from_le_bytes(memory[528..536].try_into().unwrap()), 8);

        let reply = crate::message_abi::Reply {
            name,
            request: number as u64,
            input: 1024,
            length: 128,
            share: 0,
            share_write: 0,
        };
        let reply_bytes = bytes_of(&reply);
        memory[128..128 + reply_bytes.len()].copy_from_slice(reply_bytes);
        let response = broker_response_bytes(crate::audio_broker::BrokerResponse::new(0));
        memory[1024..1152].copy_from_slice(&response);
        set_running(Some(index), &memory);
        set_current_id(service_pid);
        assert_eq!(crate::messages::reply_service::<Machine>(128), 0);
        crate::messages::release_process::<Machine>(service_pid);
        reset_audio();
    }

    #[test]
    fn retiring_service_invalidates_streams_without_process_cleanup() {
        reset_audio();
        let format = AudioFormat::stereo_s16(48_000);
        let mut memory = vec![0u8; 512];
        let (service_pid, index) = running_process(&memory);
        register_broker(&mut memory, service_pid, index);
        install_service_stream(8, 41, format);
        crate::messages::release_process::<Machine>(service_pid);
        assert!(unsafe { &*audio() }.find(41, 8).is_none());
        reset_audio();
    }

    #[test]
    fn service_exit_invalidates_only_service_streams() {
        reset_audio();
        let format = AudioFormat::stereo_s16(48_000);
        let mut memory = vec![0u8; 512];
        let (service_pid, index) = running_process(&memory);
        register_broker(&mut memory, service_pid, index);
        let client_pid = service_pid + 1;
        install_service_stream(client_pid, 41, format);
        locked::<Machine, _>(|audio| {
            audio.install::<Machine>(client_pid, 42, format, false).unwrap();
        });
        release_process::<Machine>(service_pid);
        let audio = unsafe { &*audio() };
        assert!(audio.find(41, client_pid).is_none());
        assert!(audio.find(42, client_pid).is_some());
        crate::messages::release_process::<Machine>(service_pid);
        reset_audio();
    }

    #[test]
    fn service_streams_are_released_but_not_consumed_by_hardware() {
        reset_audio();
        let format = AudioFormat::stereo_s16(48_000);
        install_service_stream(7, 41, format);
        let hardware = locked::<Machine, _>(|audio| audio.allocate::<Machine>(7, format).unwrap());
        let states = locked::<Machine, _>(|audio| {
            let mut states = [AudioStreamState::EMPTY; MAX_STREAMS];
            let count = audio.snapshots(&mut states);
            (count, states)
        });
        assert_eq!(states.0, 1);
        assert_eq!(states.1[0].handle, hardware);
        assert_eq!(
            consume::<Machine>(41, &mut [0; 4]),
            Err(AudioError::InvalidState)
        );
        release_process::<Machine>(7);
        assert!(unsafe { &*audio() }.streams.iter().all(|stream| !stream.active));
        reset_audio();
    }
}
