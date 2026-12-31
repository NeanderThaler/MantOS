//! Fixed-width audio-service messages and kernel-side validation.
//!
//! The kernel obtains the caller PID from message metadata and never accepts
//! an owner field or a user pointer in these records. The kernel assigns stream
//! handles before `AUDIO_OPEN`; the service echoes that handle in its response.

use crate::audio_abi::{
    AudioError, AudioFormat, AudioStreamState, AUDIO_CLOSE, AUDIO_CONFIGURE, AUDIO_DRAIN,
    AUDIO_MAX_BUFFER_FRAMES, AUDIO_MAX_CHANNELS, AUDIO_OPEN, AUDIO_PAUSE, AUDIO_RESUME,
    AUDIO_SET_VOLUME, AUDIO_START, AUDIO_STATE_DRAINING, AUDIO_STATE_ERROR, AUDIO_STATE_PAUSED,
    AUDIO_STATE_READY, AUDIO_STATE_RUNNING, AUDIO_STATE_STOPPED, AUDIO_STATUS, AUDIO_STOP,
    AUDIO_VOLUME_UNITY, AUDIO_WRITE,
};
use crate::message_abi::{Error as MessageError, MessageInfo, MAX_PAYLOAD};
use crate::runtime::Target;

#[cfg(test)]
extern crate std;

pub const AUDIO_BROKER_VERSION: u64 = 1;
pub const AUDIO_SERVICE_NAME: &str = "audio-service";

pub fn is_audio_service(name: &[u8; 32]) -> bool {
    let bytes = AUDIO_SERVICE_NAME.as_bytes();
    name[..bytes.len()] == *bytes && name[bytes.len()..].iter().all(|byte| *byte == 0)
}

/// Finite named-service wait in scheduler ticks.
pub const AUDIO_SERVICE_TIMEOUT: u64 = 1000;
/// Internal operation used by kernel process teardown, not a syscall number.
pub const BROKER_RELEASE_PROCESS: u64 = 12;
pub const BROKER_MAX_FRAME_BYTES: u64 = AUDIO_MAX_CHANNELS * 4;

/// One fixed-width request header, followed by at most `length` PCM bytes.
/// `offset` is a frame offset within the current syscall's PCM buffer.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BrokerRequest {
    pub version: u64,
    pub operation: u64,
    pub handle: u64,
    pub format: AudioFormat,
    pub frames: u64,
    pub offset: u64,
    pub length: u64,
    pub volume: u64,
    pub reserved: u64,
}

impl BrokerRequest {
    pub const fn new(operation: u64) -> Self {
        Self {
            version: AUDIO_BROKER_VERSION,
            operation,
            handle: 0,
            format: AudioFormat::EMPTY,
            frames: 0,
            offset: 0,
            length: 0,
            volume: 0,
            reserved: 0,
        }
    }

    fn no_pcm(&self) -> bool {
        self.frames == 0 && self.offset == 0 && self.length == 0
    }

    fn empty_except_handle(&self) -> bool {
        self.format == AudioFormat::EMPTY && self.no_pcm() && self.volume == 0
    }

    fn validate_write_shape(&self) -> Result<(), AudioError> {
        let payload = (MAX_PAYLOAD - BROKER_HEADER_BYTES) as u64;
        if self.frames > AUDIO_MAX_BUFFER_FRAMES
            || self.offset > AUDIO_MAX_BUFFER_FRAMES
            || self.frames > AUDIO_MAX_BUFFER_FRAMES - self.offset
            || self.length > payload
            || (self.frames == 0) != (self.length == 0)
        {
            return Err(AudioError::InvalidBuffer);
        }
        Ok(())
    }

    /// Validates fields which do not need the stream's format.
    pub fn validate(&self) -> Result<(), AudioError> {
        if self.version != AUDIO_BROKER_VERSION || self.reserved != 0 {
            return Err(AudioError::InvalidArgument);
        }
        match self.operation {
            AUDIO_OPEN => {
                if self.handle == 0
                    || self.format == AudioFormat::EMPTY
                    || !self.no_pcm()
                    || self.volume != 0
                {
                    return Err(AudioError::InvalidArgument);
                }
                self.format.validate()
            }
            AUDIO_CONFIGURE => {
                if self.handle == 0
                    || self.format == AudioFormat::EMPTY
                    || !self.no_pcm()
                    || self.volume != 0
                {
                    return Err(AudioError::InvalidArgument);
                }
                self.format.validate()
            }
            AUDIO_WRITE => {
                if self.handle == 0 || self.format != AudioFormat::EMPTY || self.volume != 0 {
                    return Err(AudioError::InvalidArgument);
                }
                self.validate_write_shape()
            }
            AUDIO_START | AUDIO_PAUSE | AUDIO_RESUME | AUDIO_DRAIN | AUDIO_STOP | AUDIO_CLOSE
            | AUDIO_STATUS => {
                if self.handle == 0 || !self.empty_except_handle() {
                    return Err(AudioError::InvalidArgument);
                }
                Ok(())
            }
            AUDIO_SET_VOLUME => {
                if self.handle == 0
                    || self.format != AudioFormat::EMPTY
                    || !self.no_pcm()
                    || self.volume > AUDIO_VOLUME_UNITY
                {
                    return Err(AudioError::InvalidArgument);
                }
                Ok(())
            }
            BROKER_RELEASE_PROCESS => {
                if self.handle != 0
                    || self.format != AudioFormat::EMPTY
                    || !self.no_pcm()
                    || self.volume != 0
                {
                    return Err(AudioError::InvalidArgument);
                }
                Ok(())
            }
            _ => Err(AudioError::InvalidArgument),
        }
    }

    /// Checks a PCM slice against the trusted format of the owned stream.
    pub fn validate_buffer(&self, format: AudioFormat, buffer: &[u8]) -> Result<(), AudioError> {
        if self.operation != AUDIO_WRITE {
            return if buffer.is_empty() {
                Ok(())
            } else {
                Err(AudioError::InvalidBuffer)
            };
        }
        self.validate()?;
        let actual = u64::try_from(buffer.len()).map_err(|_| AudioError::InvalidBuffer)?;
        let expected = self
            .frames
            .checked_mul(format.frame_size()?)
            .ok_or(AudioError::InvalidBuffer)?;
        if actual != self.length
            || actual != expected
            || actual > (MAX_PAYLOAD - BROKER_HEADER_BYTES) as u64
            || self.frames > max_chunk_frames(format)?
        {
            return Err(AudioError::InvalidBuffer);
        }
        Ok(())
    }
}

/// The kernel's trusted metadata for one stream. It is never sent as an owner
/// field; the service receives the PID from its message metadata instead.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BrokerStream {
    pub handle: u64,
    pub owner: u32,
    pub format: AudioFormat,
}

/// Derives the trusted caller PID from named-service message metadata.
pub fn caller_pid(info: &MessageInfo) -> Result<u32, AudioError> {
    let caller = u32::try_from(info.caller).map_err(|_| AudioError::InvalidHandle)?;
    if caller == 0 {
        return Err(AudioError::InvalidHandle);
    }
    Ok(caller)
}

/// Maps transport failures to the existing audio error without panicking.
pub fn transport_error(error: MessageError) -> AudioError {
    match error {
        MessageError::NoService | MessageError::Ended | MessageError::Timeout => {
            AudioError::DeviceUnavailable
        }
        MessageError::NoMemory => AudioError::NoMemory,
        MessageError::Busy => AudioError::Busy,
        MessageError::InvalidHandle => AudioError::InvalidHandle,
        MessageError::InvalidArgument | MessageError::NameTaken => AudioError::InvalidArgument,
        MessageError::TooLong => AudioError::DeviceUnavailable,
    }
}

/// Validates a message using only the caller PID from its trusted metadata.
pub fn validate_message_access(
    info: &MessageInfo,
    request: &BrokerRequest,
    stream: Option<BrokerStream>,
    pcm: &[u8],
) -> Result<(), AudioError> {
    validate_access(caller_pid(info)?, request, stream, pcm)
}

/// Validates one operation before any message is sent.
///
/// `stream` is any kernel record with `request.handle`, including one owned by
/// another process. Thus `AUDIO_OPEN` cannot allocate a colliding handle.
/// For `BROKER_RELEASE_PROCESS` it is ignored: the PID comes only from the
/// kernel-supplied message metadata.
pub fn validate_access(
    caller: u32,
    request: &BrokerRequest,
    stream: Option<BrokerStream>,
    pcm: &[u8],
) -> Result<(), AudioError> {
    if caller == 0 {
        return Err(AudioError::InvalidHandle);
    }
    request.validate()?;
    match request.operation {
        AUDIO_OPEN => {
            if stream.is_some() {
                return Err(AudioError::Busy);
            }
            request.validate_buffer(AudioFormat::EMPTY, pcm)
        }
        BROKER_RELEASE_PROCESS => request.validate_buffer(AudioFormat::EMPTY, pcm),
        _ => {
            let stream = stream.ok_or(AudioError::InvalidHandle)?;
            if stream.handle != request.handle || stream.owner != caller {
                return Err(AudioError::InvalidHandle);
            }
            if request.operation == AUDIO_WRITE {
                request.validate_buffer(stream.format, pcm)
            } else {
                request.validate_buffer(AudioFormat::EMPTY, pcm)
            }
        }
    }
}

/// The fixed-width response record. A successful open/configure/status call
/// returns a state; writes return an accepted frame count in `result`.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BrokerResponse {
    pub version: u64,
    pub result: i64,
    pub state: AudioStreamState,
    pub reserved: u64,
}

impl BrokerResponse {
    pub const fn new(result: i64) -> Self {
        Self {
            version: AUDIO_BROKER_VERSION,
            result,
            state: AudioStreamState::EMPTY,
            reserved: 0,
        }
    }

    pub const fn with_state(result: i64, state: AudioStreamState) -> Self {
        Self {
            version: AUDIO_BROKER_VERSION,
            result,
            state,
            reserved: 0,
        }
    }

    pub fn error(error: AudioError) -> Self {
        Self::new(error.code())
    }

    /// Validates a service response against the request and, for status, the
    /// trusted stream format. Malformed service data is `DeviceUnavailable`.
    pub fn validate(
        &self,
        request: &BrokerRequest,
        expected_format: Option<AudioFormat>,
    ) -> Result<(), AudioError> {
        request.validate()?;
        if self.version != AUDIO_BROKER_VERSION || self.reserved != 0 || self.state.reserved != 0 {
            return Err(AudioError::DeviceUnavailable);
        }
        if self.result < 0 {
            if AudioError::from_code(self.result).is_none() || self.state != AudioStreamState::EMPTY
            {
                return Err(AudioError::DeviceUnavailable);
            }
            return Ok(());
        }
        if request.operation == AUDIO_WRITE {
            if self.state != AudioStreamState::EMPTY || self.result > request.frames as i64 {
                return Err(AudioError::DeviceUnavailable);
            }
            return Ok(());
        }
        if matches!(request.operation, AUDIO_CLOSE | BROKER_RELEASE_PROCESS) {
            if self.result != 0 || self.state != AudioStreamState::EMPTY {
                return Err(AudioError::DeviceUnavailable);
            }
            return Ok(());
        }
        if self.result != 0 {
            return Err(AudioError::DeviceUnavailable);
        }
        if self.state == AudioStreamState::EMPTY
            && !matches!(
                request.operation,
                AUDIO_OPEN | AUDIO_CONFIGURE | AUDIO_STATUS
            )
        {
            return Ok(());
        }
        let Some(expected) = expected_format else {
            return Err(AudioError::DeviceUnavailable);
        };
        if !valid_response_state(&self.state)
            || self.state.handle != request.handle
            || response_format(&self.state) != expected
            || matches!(request.operation, AUDIO_OPEN | AUDIO_CONFIGURE)
                && expected != request.format
        {
            return Err(AudioError::DeviceUnavailable);
        }
        Ok(())
    }
}

/// Synchronous kernel client for the named audio service. No user address is
/// placed in either wire record; PCM is copied into a bounded kernel packet.
pub struct BrokerClient;

impl BrokerClient {
    pub fn call<T: Target>(
        request: &BrokerRequest,
        pcm: &[u8],
        expected_format: Option<AudioFormat>,
    ) -> Result<BrokerResponse, AudioError> {
        request.validate()?;
        if request.operation == AUDIO_WRITE {
            if pcm.len() != request.length as usize || pcm.len() > MAX_PAYLOAD - BROKER_HEADER_BYTES
            {
                return Err(AudioError::InvalidBuffer);
            }
        } else if !pcm.is_empty() {
            return Err(AudioError::InvalidBuffer);
        }

        let mut packet = [0u8; MAX_PAYLOAD];
        let header = request_bytes(request);
        packet[..header.len()].copy_from_slice(header);
        packet[header.len()..header.len() + pcm.len()].copy_from_slice(pcm);
        let mut answer = [0u8; BROKER_RESPONSE_BYTES];
        let length = crate::messages::call_kernel::<T>(
            AUDIO_SERVICE_NAME,
            &packet[..header.len() + pcm.len()],
            &mut answer,
            AUDIO_SERVICE_TIMEOUT,
        )
        .map_err(transport_error)?;
        if length != BROKER_RESPONSE_BYTES {
            return Err(AudioError::DeviceUnavailable);
        }
        let response =
            unsafe { core::ptr::read_unaligned(answer.as_ptr().cast::<BrokerResponse>()) };
        response.validate(request, expected_format)?;
        if response.result < 0 {
            return Err(
                AudioError::from_code(response.result).unwrap_or(AudioError::DeviceUnavailable)
            );
        }
        Ok(response)
    }

    /// Queues a close without making process teardown wait for the service.
    pub fn call_async<T: Target>(request: &BrokerRequest, owner: u32) -> Result<(), AudioError> {
        if request.operation != AUDIO_CLOSE {
            return Err(AudioError::InvalidArgument);
        }
        request.validate()?;
        crate::messages::enqueue_async::<T>(
            AUDIO_SERVICE_NAME,
            owner,
            request_bytes(request),
        )
        .map_err(transport_error)
    }
}

fn response_format(state: &AudioStreamState) -> AudioFormat {
    AudioFormat {
        sample_rate: state.sample_rate,
        channels: state.channels,
        bits_per_sample: state.bits_per_sample,
        channel_order: state.channel_order,
    }
}

fn valid_response_state(state: &AudioStreamState) -> bool {
    if state.handle == 0
        || state.buffered_frames > AUDIO_MAX_BUFFER_FRAMES
        || state.volume > AUDIO_VOLUME_UNITY
        || !matches!(
            state.state,
            AUDIO_STATE_READY
                | AUDIO_STATE_RUNNING
                | AUDIO_STATE_PAUSED
                | AUDIO_STATE_DRAINING
                | AUDIO_STATE_STOPPED
                | AUDIO_STATE_ERROR
        )
        || response_format(state).validate().is_err()
    {
        return false;
    }
    state.error == 0 || AudioError::from_code(state.error as i64).is_some()
}

pub const BROKER_HEADER_BYTES: usize = core::mem::size_of::<BrokerRequest>();
pub const BROKER_RESPONSE_BYTES: usize = core::mem::size_of::<BrokerResponse>();

/// Maximum number of whole frames which fit in one message payload.
pub fn max_chunk_frames(format: AudioFormat) -> Result<u64, AudioError> {
    let frame_size = format.frame_size()?;
    if frame_size == 0 || frame_size > BROKER_MAX_FRAME_BYTES {
        return Err(AudioError::InvalidBuffer);
    }
    let frames =
        ((MAX_PAYLOAD - BROKER_HEADER_BYTES) as u64 / frame_size).min(AUDIO_MAX_BUFFER_FRAMES);
    if frames == 0 {
        return Err(AudioError::InvalidBuffer);
    }
    Ok(frames)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PcmChunk {
    pub frames: u64,
    pub offset: u64,
    pub length: u64,
}

/// Splits one bounded syscall write into whole-frame message chunks.
pub struct PcmChunks {
    remaining: u64,
    offset: u64,
    frame_size: u64,
    max_frames: u64,
}

impl PcmChunks {
    pub fn new(format: AudioFormat, frames: u64, offset: u64) -> Result<Self, AudioError> {
        if frames > AUDIO_MAX_BUFFER_FRAMES
            || offset > AUDIO_MAX_BUFFER_FRAMES
            || frames > AUDIO_MAX_BUFFER_FRAMES - offset
        {
            return Err(AudioError::InvalidBuffer);
        }
        Ok(Self {
            remaining: frames,
            offset,
            frame_size: format.frame_size()?,
            max_frames: max_chunk_frames(format)?,
        })
    }

    pub fn next(&mut self) -> Result<Option<PcmChunk>, AudioError> {
        self.next_with_limit(u64::MAX)
    }

    /// Returns the next chunk, optionally limited by free ring capacity.
    pub fn next_with_limit(&mut self, limit: u64) -> Result<Option<PcmChunk>, AudioError> {
        if self.remaining == 0 || limit == 0 {
            return Ok(None);
        }
        let frames = self.remaining.min(self.max_frames).min(limit);
        let length = frames
            .checked_mul(self.frame_size)
            .ok_or(AudioError::InvalidBuffer)?;
        if length > (MAX_PAYLOAD - BROKER_HEADER_BYTES) as u64 {
            return Err(AudioError::InvalidBuffer);
        }
        let chunk = PcmChunk {
            frames,
            offset: self.offset,
            length,
        };
        self.offset = self
            .offset
            .checked_add(frames)
            .ok_or(AudioError::InvalidBuffer)?;
        self.remaining -= frames;
        Ok(Some(chunk))
    }
}

fn bytes<T>(value: &T) -> &[u8] {
    unsafe { core::slice::from_raw_parts((value as *const T).cast::<u8>(), size_of::<T>()) }
}

/// Byte view for the named-service transport; no user address is retained.
pub fn request_bytes(request: &BrokerRequest) -> &[u8] {
    bytes(request)
}

/// Byte view for the named-service transport; no user address is retained.
pub fn response_bytes(response: &BrokerResponse) -> &[u8] {
    bytes(response)
}

const _: () = {
    assert!(BROKER_HEADER_BYTES == 96);
    assert!(BROKER_RESPONSE_BYTES == 128);
    assert!(core::mem::offset_of!(BrokerRequest, format) == 24);
    assert!(core::mem::offset_of!(BrokerRequest, frames) == 56);
    assert!(core::mem::offset_of!(BrokerRequest, offset) == 64);
    assert!(core::mem::offset_of!(BrokerRequest, length) == 72);
    assert!(core::mem::offset_of!(BrokerRequest, reserved) == 88);
    assert!(core::mem::offset_of!(BrokerResponse, state) == 16);
    assert!(core::mem::offset_of!(BrokerResponse, reserved) == 120);
    assert!(BROKER_HEADER_BYTES < MAX_PAYLOAD);
};

#[cfg(test)]
mod tests {
    use super::*;

    fn format() -> AudioFormat {
        AudioFormat::stereo_s16(48_000)
    }

    fn stream() -> BrokerStream {
        BrokerStream {
            handle: 7,
            owner: 42,
            format: format(),
        }
    }

    fn request(operation: u64) -> BrokerRequest {
        let mut request = BrokerRequest::new(operation);
        if operation != AUDIO_OPEN && operation != BROKER_RELEASE_PROCESS {
            request.handle = 7;
        } else if operation == AUDIO_OPEN {
            request.handle = 7;
            request.format = format();
        }
        request
    }

    fn write(frames: u64, offset: u64, length: u64) -> BrokerRequest {
        let mut request = request(AUDIO_WRITE);
        request.frames = frames;
        request.offset = offset;
        request.length = length;
        request
    }

    fn state(handle: u64, format: AudioFormat) -> AudioStreamState {
        AudioStreamState {
            handle,
            state: AUDIO_STATE_READY,
            sample_rate: format.sample_rate,
            channels: format.channels,
            bits_per_sample: format.bits_per_sample,
            channel_order: format.channel_order,
            ..AudioStreamState::EMPTY
        }
    }

    #[test]
    fn records_have_a_stable_fixed_width_layout() {
        assert_eq!(BROKER_HEADER_BYTES, 96);
        assert_eq!(BROKER_RESPONSE_BYTES, 128);
        assert_eq!(request_bytes(&request(AUDIO_START)).len(), 96);
        assert_eq!(response_bytes(&BrokerResponse::new(0)).len(), 128);
        assert_eq!(MAX_PAYLOAD - BROKER_HEADER_BYTES, 4000);
    }

    #[test]
    fn request_validation_rejects_bad_versions_fields_and_operations() {
        let mut open = request(AUDIO_OPEN);
        assert_eq!(open.validate(), Ok(()));
        open.version += 1;
        assert_eq!(open.validate(), Err(AudioError::InvalidArgument));
        open = request(AUDIO_OPEN);
        open.reserved = 1;
        assert_eq!(open.validate(), Err(AudioError::InvalidArgument));
        assert_eq!(
            BrokerRequest::new(99).validate(),
            Err(AudioError::InvalidArgument)
        );
        let mut start = request(AUDIO_START);
        start.frames = 1;
        assert_eq!(start.validate(), Err(AudioError::InvalidArgument));
        let mut release = request(BROKER_RELEASE_PROCESS);
        release.handle = 7;
        assert_eq!(release.validate(), Err(AudioError::InvalidArgument));
    }

    #[test]
    fn access_is_bound_to_the_kernel_pid_and_handle() {
        let status = request(AUDIO_STATUS);
        assert_eq!(validate_access(42, &status, Some(stream()), &[]), Ok(()));
        assert_eq!(
            validate_access(43, &status, Some(stream()), &[]),
            Err(AudioError::InvalidHandle)
        );
        assert_eq!(
            validate_access(42, &status, None, &[]),
            Err(AudioError::InvalidHandle)
        );
        assert_eq!(
            validate_access(0, &status, Some(stream()), &[]),
            Err(AudioError::InvalidHandle)
        );
        let mut other = status;
        other.handle = 8;
        assert_eq!(
            validate_access(42, &other, Some(stream()), &[]),
            Err(AudioError::InvalidHandle)
        );
        assert_eq!(
            validate_access(42, &request(AUDIO_OPEN), Some(stream()), &[]),
            Err(AudioError::Busy)
        );
        assert_eq!(
            validate_access(
                42,
                &request(AUDIO_OPEN),
                Some(BrokerStream {
                    owner: 43,
                    ..stream()
                }),
                &[],
            ),
            Err(AudioError::Busy)
        );
        assert_eq!(
            validate_access(42, &request(BROKER_RELEASE_PROCESS), None, &[]),
            Ok(())
        );
    }

    #[test]
    fn caller_identity_comes_from_message_metadata() {
        let mut info = MessageInfo::default();
        info.caller = 42;
        let status = request(AUDIO_STATUS);
        assert_eq!(
            validate_message_access(&info, &status, Some(stream()), &[]),
            Ok(())
        );
        info.caller = 43;
        assert_eq!(
            validate_message_access(&info, &status, Some(stream()), &[]),
            Err(AudioError::InvalidHandle)
        );
        info.caller = 0;
        assert_eq!(caller_pid(&info), Err(AudioError::InvalidHandle));
        info.caller = (1_u64 << 32) | 42;
        assert_eq!(caller_pid(&info), Err(AudioError::InvalidHandle));
        info.caller = u64::from(u32::MAX) + 1;
        assert_eq!(caller_pid(&info), Err(AudioError::InvalidHandle));
    }

    #[test]
    fn pcm_validation_checks_lengths_frames_and_chunk_limits() {
        let owned = stream();
        let good = write(2, 3, 8);
        assert_eq!(
            validate_access(42, &good, Some(owned), &[1, 2, 3, 4, 5, 6, 7, 8]),
            Ok(())
        );
        assert_eq!(
            validate_access(42, &good, Some(owned), &[0; 7]),
            Err(AudioError::InvalidBuffer)
        );
        let partial_frame = write(1, 0, 3);
        assert_eq!(
            validate_access(42, &partial_frame, Some(owned), &[0; 3]),
            Err(AudioError::InvalidBuffer)
        );
        let too_many = write(max_chunk_frames(format()).unwrap() + 1, 0, 4000);
        assert_eq!(
            too_many.validate_buffer(format(), &[0; 4000]),
            Err(AudioError::InvalidBuffer)
        );
        let overflowing = write(1, AUDIO_MAX_BUFFER_FRAMES, 4);
        assert_eq!(overflowing.validate(), Err(AudioError::InvalidBuffer));
        let overflowing = write(u64::MAX, 0, 4);
        assert_eq!(overflowing.validate(), Err(AudioError::InvalidBuffer));
        let empty = write(0, AUDIO_MAX_BUFFER_FRAMES, 0);
        assert_eq!(empty.validate(), Ok(()));
        assert_eq!(empty.validate_buffer(format(), &[]), Ok(()));
    }

    #[test]
    fn chunk_planner_uses_whole_frames_and_bounded_offsets() {
        let wide = AudioFormat {
            sample_rate: 48_000,
            channels: 8,
            bits_per_sample: 32,
            channel_order: 0x7654_3210,
        };
        let mut chunks = PcmChunks::new(wide, 126, 5).unwrap();
        assert_eq!(
            chunks.next().unwrap(),
            Some(PcmChunk {
                frames: 125,
                offset: 5,
                length: 4000,
            })
        );
        assert_eq!(
            chunks.next().unwrap(),
            Some(PcmChunk {
                frames: 1,
                offset: 130,
                length: 32,
            })
        );
        assert_eq!(chunks.next().unwrap(), None);

        let mut chunks = PcmChunks::new(format(), 2500, 10).unwrap();
        let first = chunks.next().unwrap().unwrap();
        assert_eq!((first.frames, first.offset, first.length), (1000, 10, 4000));
        let second = chunks.next().unwrap().unwrap();
        assert_eq!(
            (second.frames, second.offset, second.length),
            (1000, 1010, 4000)
        );
        let third = chunks.next().unwrap().unwrap();
        assert_eq!(
            (third.frames, third.offset, third.length),
            (500, 2010, 2000)
        );
        assert_eq!(chunks.next().unwrap(), None);
    }

    #[test]
    fn chunk_planner_rejects_overflow_and_invalid_formats() {
        assert_eq!(
            PcmChunks::new(AudioFormat::EMPTY, 1, 0).err(),
            Some(AudioError::UnsupportedFormat)
        );
        assert_eq!(
            PcmChunks::new(format(), u64::MAX, 0).err(),
            Some(AudioError::InvalidBuffer)
        );
        assert_eq!(
            PcmChunks::new(format(), 1, u64::MAX).err(),
            Some(AudioError::InvalidBuffer)
        );
        assert_eq!(
            PcmChunks::new(format(), 1, AUDIO_MAX_BUFFER_FRAMES).err(),
            Some(AudioError::InvalidBuffer)
        );
        let mut empty = PcmChunks::new(format(), 0, 0).unwrap();
        assert_eq!(empty.next().unwrap(), None);
    }

    #[test]
    fn transport_errors_use_existing_audio_errors() {
        assert_eq!(
            transport_error(MessageError::NoService),
            AudioError::DeviceUnavailable
        );
        assert_eq!(
            transport_error(MessageError::Ended),
            AudioError::DeviceUnavailable
        );
        assert_eq!(
            transport_error(MessageError::Timeout),
            AudioError::DeviceUnavailable
        );
        assert_eq!(
            transport_error(MessageError::NoMemory),
            AudioError::NoMemory
        );
        assert_eq!(transport_error(MessageError::Busy), AudioError::Busy);
        assert_eq!(
            transport_error(MessageError::InvalidHandle),
            AudioError::InvalidHandle
        );
        assert_eq!(
            transport_error(MessageError::InvalidArgument),
            AudioError::InvalidArgument
        );
    }

    #[test]
    fn responses_cannot_spoof_handles_formats_or_counts() {
        let open = request(AUDIO_OPEN);
        let good = BrokerResponse::with_state(0, state(7, format()));
        assert_eq!(good.validate(&open, Some(format())), Ok(()));
        let mut wrong = good;
        wrong.state.handle = 8;
        assert_eq!(
            wrong.validate(&open, Some(format())),
            Err(AudioError::DeviceUnavailable)
        );
        let mut wrong = good;
        wrong.state.sample_rate = 1;
        assert_eq!(
            wrong.validate(&open, Some(format())),
            Err(AudioError::DeviceUnavailable)
        );
        let mut malformed = good;
        malformed.reserved = 1;
        assert_eq!(
            malformed.validate(&open, Some(format())),
            Err(AudioError::DeviceUnavailable)
        );

        let write = write(2, 0, 8);
        assert_eq!(BrokerResponse::new(2).validate(&write, None), Ok(()));
        assert_eq!(
            BrokerResponse::new(3).validate(&write, None),
            Err(AudioError::DeviceUnavailable)
        );
        assert_eq!(
            BrokerResponse::with_state(2, state(7, format())).validate(&write, None),
            Err(AudioError::DeviceUnavailable)
        );
        let close = request(AUDIO_CLOSE);
        assert_eq!(BrokerResponse::new(0).validate(&close, None), Ok(()));
        assert_eq!(
            BrokerResponse::with_state(0, state(7, format())).validate(&close, None),
            Err(AudioError::DeviceUnavailable)
        );
        assert_eq!(
            BrokerResponse::new(-99).validate(&write, None),
            Err(AudioError::DeviceUnavailable)
        );
        assert_eq!(
            BrokerResponse::error(AudioError::DeviceUnavailable).validate(&write, None),
            Ok(())
        );

        let status = request(AUDIO_STATUS);
        assert_eq!(good.validate(&status, Some(format())), Ok(()));
        assert_eq!(
            good.validate(&status, Some(AudioFormat::mono_s16(48_000))),
            Err(AudioError::DeviceUnavailable)
        );
    }
}
