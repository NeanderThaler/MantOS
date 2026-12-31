//! Fixed-width named-service messages for the kernel audio broker.
//!
//! A request is a 96-byte header followed by PCM bytes for `AUDIO_WRITE`.
//! `offset` selects a frame in that payload and `length` is the selected
//! chunk's byte length. Every response is one 128-byte `BrokerResponse`.

use crate::core::Mixer;
use mantos_sdk::audio_abi::{
    AudioError, AudioFormat, AudioStreamState, AUDIO_CLOSE, AUDIO_CONFIGURE, AUDIO_DRAIN,
    AUDIO_OPEN, AUDIO_PAUSE, AUDIO_RESUME, AUDIO_SET_VOLUME, AUDIO_START, AUDIO_STATUS, AUDIO_STOP,
    AUDIO_WRITE,
};

pub const PROTOCOL_VERSION: u64 = 1;
pub const BROKER_RELEASE_PROCESS: u64 = 12;
pub const MAX_MESSAGE_SIZE: usize = 4096;
pub const BROKER_REQUEST_SIZE: usize = 96;
pub const BROKER_RESPONSE_SIZE: usize = 128;
pub const MAX_PCM_BYTES: usize = MAX_MESSAGE_SIZE - BROKER_REQUEST_SIZE;

#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BrokerRequest {
    pub version: u64,
    pub operation: u64,
    pub handle: u64,
    pub format_sample_rate: u64,
    pub format_channels: u64,
    pub format_bits_per_sample: u64,
    pub format_channel_order: u64,
    pub frames: u64,
    pub offset: u64,
    pub length: u64,
    pub volume: u64,
    pub reserved: u64,
}

impl BrokerRequest {
    #[cfg(test)]
    pub const fn new(operation: u64) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            operation,
            handle: 0,
            format_sample_rate: 0,
            format_channels: 0,
            format_bits_per_sample: 0,
            format_channel_order: 0,
            frames: 0,
            offset: 0,
            length: 0,
            volume: 0,
            reserved: 0,
        }
    }

    pub fn format(&self) -> AudioFormat {
        AudioFormat {
            sample_rate: self.format_sample_rate,
            channels: self.format_channels,
            bits_per_sample: self.format_bits_per_sample,
            channel_order: self.format_channel_order,
        }
    }

    #[cfg(test)]
    pub fn set_format(&mut self, format: AudioFormat) {
        self.format_sample_rate = format.sample_rate;
        self.format_channels = format.channels;
        self.format_bits_per_sample = format.bits_per_sample;
        self.format_channel_order = format.channel_order;
    }

    pub fn decode(input: &[u8]) -> Result<Self, AudioError> {
        if input.len() < BROKER_REQUEST_SIZE {
            return Err(AudioError::InvalidArgument);
        }
        Ok(Self {
            version: read_u64(input, 0),
            operation: read_u64(input, 8),
            handle: read_u64(input, 16),
            format_sample_rate: read_u64(input, 24),
            format_channels: read_u64(input, 32),
            format_bits_per_sample: read_u64(input, 40),
            format_channel_order: read_u64(input, 48),
            frames: read_u64(input, 56),
            offset: read_u64(input, 64),
            length: read_u64(input, 72),
            volume: read_u64(input, 80),
            reserved: read_u64(input, 88),
        })
    }

    #[cfg(test)]
    pub fn encode(&self) -> [u8; BROKER_REQUEST_SIZE] {
        let mut output = [0u8; BROKER_REQUEST_SIZE];
        write_u64(&mut output, 0, self.version);
        write_u64(&mut output, 8, self.operation);
        write_u64(&mut output, 16, self.handle);
        write_u64(&mut output, 24, self.format_sample_rate);
        write_u64(&mut output, 32, self.format_channels);
        write_u64(&mut output, 40, self.format_bits_per_sample);
        write_u64(&mut output, 48, self.format_channel_order);
        write_u64(&mut output, 56, self.frames);
        write_u64(&mut output, 64, self.offset);
        write_u64(&mut output, 72, self.length);
        write_u64(&mut output, 80, self.volume);
        write_u64(&mut output, 88, self.reserved);
        output
    }
}

#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BrokerResponse {
    pub version: u64,
    pub result: i64,
    pub state: AudioStreamState,
    pub reserved: u64,
}

impl BrokerResponse {
    pub const fn empty(result: i64) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            result,
            state: AudioStreamState::EMPTY,
            reserved: 0,
        }
    }

    pub const fn with_state(result: i64, state: AudioStreamState) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            result,
            state,
            reserved: 0,
        }
    }

    pub fn error(error: AudioError) -> Self {
        Self::empty(error.code())
    }

    pub fn encode(&self) -> [u8; BROKER_RESPONSE_SIZE] {
        let mut output = [0u8; BROKER_RESPONSE_SIZE];
        write_u64(&mut output, 0, self.version);
        write_u64(&mut output, 8, self.result as u64);
        write_state(&mut output, 16, self.state);
        write_u64(&mut output, 120, self.reserved);
        output
    }

    #[cfg(test)]
    pub fn decode(input: &[u8]) -> Result<Self, AudioError> {
        if input.len() != BROKER_RESPONSE_SIZE {
            return Err(AudioError::InvalidBuffer);
        }
        let response = Self {
            version: read_u64(input, 0),
            result: read_u64(input, 8) as i64,
            state: read_state(&input[16..120]),
            reserved: read_u64(input, 120),
        };
        if response.version != PROTOCOL_VERSION
            || response.reserved != 0
            || response.state.reserved != 0
        {
            return Err(AudioError::InvalidArgument);
        }
        Ok(response)
    }
}

pub fn dispatch(mixer: &mut Mixer, caller: u32, message: &[u8]) -> BrokerResponse {
    match dispatch_request(mixer, caller, message) {
        Ok(response) => response,
        Err(error) => BrokerResponse::error(error),
    }
}

fn dispatch_request(
    mixer: &mut Mixer,
    caller: u32,
    message: &[u8],
) -> Result<BrokerResponse, AudioError> {
    if message.len() > MAX_MESSAGE_SIZE {
        return Err(AudioError::InvalidBuffer);
    }
    if message.len() < BROKER_REQUEST_SIZE {
        return Err(AudioError::InvalidArgument);
    }
    let request = BrokerRequest::decode(&message[..BROKER_REQUEST_SIZE])?;
    if request.version != PROTOCOL_VERSION || request.reserved != 0 {
        return Err(AudioError::InvalidArgument);
    }
    let payload = &message[BROKER_REQUEST_SIZE..];
    if request.operation != AUDIO_WRITE && !payload.is_empty() {
        return Err(AudioError::InvalidArgument);
    }
    if payload.len() > MAX_PCM_BYTES {
        return Err(AudioError::InvalidBuffer);
    }
    let format = request.format();
    let no_format = format == AudioFormat::EMPTY;
    let no_aux =
        request.frames == 0 && request.offset == 0 && request.length == 0 && request.volume == 0;

    match request.operation {
        AUDIO_OPEN => {
            if request.handle == 0 || !no_aux {
                return Err(AudioError::InvalidArgument);
            }
            mixer.open(caller, request.handle, format)?;
            Ok(BrokerResponse::with_state(
                0,
                mixer.status(caller, request.handle)?,
            ))
        }
        AUDIO_CONFIGURE => {
            if !no_aux {
                return Err(AudioError::InvalidArgument);
            }
            mixer.configure(caller, request.handle, format)?;
            Ok(BrokerResponse::with_state(
                0,
                mixer.status(caller, request.handle)?,
            ))
        }
        AUDIO_WRITE => {
            if !no_format || request.volume != 0 {
                return Err(AudioError::InvalidArgument);
            }
            if request.length > MAX_PCM_BYTES as u64 {
                return Err(AudioError::InvalidBuffer);
            }
            let written = mixer.write_chunk(
                caller,
                request.handle,
                payload,
                request.offset,
                request.length,
                request.frames,
            )?;
            Ok(BrokerResponse::empty(written as i64))
        }
        AUDIO_START | AUDIO_PAUSE | AUDIO_RESUME | AUDIO_DRAIN | AUDIO_STOP | AUDIO_CLOSE => {
            if !no_format || !no_aux {
                return Err(AudioError::InvalidArgument);
            }
            mixer.lifecycle(caller, request.handle, request.operation)?;
            Ok(BrokerResponse::empty(0))
        }
        AUDIO_STATUS => {
            if !no_format || !no_aux {
                return Err(AudioError::InvalidArgument);
            }
            Ok(BrokerResponse::with_state(
                0,
                mixer.status(caller, request.handle)?,
            ))
        }
        AUDIO_SET_VOLUME => {
            if !no_format || request.frames != 0 || request.offset != 0 || request.length != 0 {
                return Err(AudioError::InvalidArgument);
            }
            mixer.set_volume(caller, request.handle, request.volume)?;
            Ok(BrokerResponse::empty(0))
        }
        BROKER_RELEASE_PROCESS => {
            if request.handle != 0 || !no_format || !no_aux {
                return Err(AudioError::InvalidArgument);
            }
            mixer.release_owner(caller);
            Ok(BrokerResponse::empty(0))
        }
        _ => Err(AudioError::InvalidArgument),
    }
}

#[cfg(test)]
fn read_state(input: &[u8]) -> AudioStreamState {
    AudioStreamState {
        handle: read_u64(input, 0),
        state: read_u64(input, 8),
        sample_rate: read_u64(input, 16),
        channels: read_u64(input, 24),
        bits_per_sample: read_u64(input, 32),
        channel_order: read_u64(input, 40),
        buffered_frames: read_u64(input, 48),
        position_frames: read_u64(input, 56),
        underruns: read_u64(input, 64),
        overruns: read_u64(input, 72),
        volume: read_u64(input, 80),
        error: read_u64(input, 88),
        reserved: read_u64(input, 96),
    }
}

fn write_state(output: &mut [u8], offset: usize, state: AudioStreamState) {
    let values = [
        state.handle,
        state.state,
        state.sample_rate,
        state.channels,
        state.bits_per_sample,
        state.channel_order,
        state.buffered_frames,
        state.position_frames,
        state.underruns,
        state.overruns,
        state.volume,
        state.error,
        state.reserved,
    ];
    for (index, value) in values.iter().enumerate() {
        write_u64(output, offset + index * 8, *value);
    }
}

fn read_u64(input: &[u8], offset: usize) -> u64 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&input[offset..offset + 8]);
    u64::from_le_bytes(bytes)
}

fn write_u64(output: &mut [u8], offset: usize, value: u64) {
    output[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

const _: () = {
    assert!(core::mem::size_of::<BrokerRequest>() == BROKER_REQUEST_SIZE);
    assert!(core::mem::offset_of!(BrokerRequest, operation) == 8);
    assert!(core::mem::offset_of!(BrokerRequest, format_sample_rate) == 24);
    assert!(core::mem::offset_of!(BrokerRequest, frames) == 56);
    assert!(core::mem::offset_of!(BrokerRequest, offset) == 64);
    assert!(core::mem::offset_of!(BrokerRequest, length) == 72);
    assert!(core::mem::offset_of!(BrokerRequest, volume) == 80);
    assert!(core::mem::offset_of!(BrokerRequest, reserved) == 88);
    assert!(core::mem::size_of::<BrokerResponse>() == BROKER_RESPONSE_SIZE);
    assert!(core::mem::offset_of!(BrokerResponse, result) == 8);
    assert!(core::mem::offset_of!(BrokerResponse, state) == 16);
    assert!(core::mem::offset_of!(BrokerResponse, reserved) == 120);
    assert!(core::mem::size_of::<AudioStreamState>() == 104);
};

#[cfg(test)]
mod tests {
    use super::*;
    use mantos_sdk::audio_abi::{
        AUDIO_STATE_DRAINING, AUDIO_STATE_PAUSED, AUDIO_STATE_READY, AUDIO_STATE_RUNNING,
        AUDIO_STATE_STOPPED, AUDIO_VOLUME_UNITY,
    };
    use std::vec;
    use std::vec::Vec;

    fn message(request: &BrokerRequest, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&request.encode());
        bytes.extend_from_slice(payload);
        bytes
    }

    fn open(mixer: &mut Mixer, caller: u32, handle: u64) -> BrokerResponse {
        let mut request = BrokerRequest::new(AUDIO_OPEN);
        request.handle = handle;
        request.set_format(AudioFormat::mono_s16(48_000));
        let response = dispatch(mixer, caller, &message(&request, &[]));
        assert_eq!(response.result, 0);
        assert_eq!(response.state.handle, handle);
        assert_eq!(response.state.state, AUDIO_STATE_READY);
        response
    }

    fn assert_empty(response: &BrokerResponse) {
        assert_eq!(response.state, AudioStreamState::EMPTY);
    }

    #[test]
    fn records_round_trip_with_stable_offsets() {
        let mut request = BrokerRequest::new(AUDIO_WRITE);
        request.handle = 0x0102_0304_0506_0708;
        request.set_format(AudioFormat::stereo_s16(48_000));
        request.frames = 17;
        request.offset = 19;
        request.length = 23;
        request.volume = 29;
        request.reserved = 31;
        assert_eq!(BrokerRequest::decode(&request.encode()), Ok(request));

        let state = AudioStreamState {
            handle: 9,
            state: AUDIO_STATE_RUNNING,
            sample_rate: 48_000,
            channels: 2,
            bits_per_sample: 16,
            channel_order: 0x10,
            buffered_frames: 4,
            position_frames: 5,
            underruns: 6,
            overruns: 7,
            volume: AUDIO_VOLUME_UNITY,
            error: 0,
            reserved: 0,
        };
        let response = BrokerResponse::with_state(0, state);
        let bytes = response.encode();
        assert_eq!(bytes.len(), BROKER_RESPONSE_SIZE);
        assert_eq!(BrokerResponse::decode(&bytes), Ok(response));
        assert_eq!(core::mem::size_of::<BrokerRequest>(), 96);
        assert_eq!(core::mem::size_of::<BrokerResponse>(), 128);
        assert_eq!(core::mem::size_of::<AudioStreamState>(), 104);
    }

    #[test]
    fn open_uses_kernel_handle_and_write_checks_owner_and_chunks() {
        let mut mixer = Mixer::new();
        open(&mut mixer, 7, 41);
        let mut request = BrokerRequest::new(AUDIO_WRITE);
        request.handle = 41;
        request.offset = 1;
        request.length = 4;
        request.frames = 2;
        let payload = [0xaa, 0xbb, 1, 2, 3, 4];
        let response = dispatch(&mut mixer, 7, &message(&request, &payload));
        assert_eq!(response.result, 2);
        assert_empty(&response);
        assert_eq!(mixer.status(7, 41).unwrap().buffered_frames, 2);

        let foreign = dispatch(&mut mixer, 8, &message(&request, &payload));
        assert_eq!(foreign.result, AudioError::InvalidHandle.code());
        assert_empty(&foreign);
        assert_eq!(mixer.status(7, 41).unwrap().buffered_frames, 2);

        let mut wrong_frames = request;
        wrong_frames.frames = 1;
        let response = dispatch(&mut mixer, 7, &message(&wrong_frames, &payload));
        assert_eq!(response.result, AudioError::InvalidBuffer.code());
        assert_empty(&response);

        let mut wrong_bounds = request;
        wrong_bounds.offset = 5;
        let response = dispatch(&mut mixer, 7, &message(&wrong_bounds, &payload));
        assert_eq!(response.result, AudioError::InvalidBuffer.code());
        assert_eq!(mixer.status(7, 41).unwrap().buffered_frames, 2);

        mixer.lifecycle(7, 41, AUDIO_START).unwrap();
        let mut output = [0i16; 2];
        assert_eq!(mixer.consume_s16(41, &mut output), Ok(2));
        assert_eq!(output, [0x0201, 0x0403]);
    }

    #[test]
    fn maximum_pcm_payload_is_bounded() {
        let mut mixer = Mixer::new();
        let format = AudioFormat {
            sample_rate: 48_000,
            channels: 1,
            bits_per_sample: 8,
            channel_order: 0,
        };
        mixer.open(7, 3, format).unwrap();
        let mut request = BrokerRequest::new(AUDIO_WRITE);
        request.handle = 3;
        request.frames = 4000;
        request.length = 4000;
        let response = dispatch(&mut mixer, 7, &message(&request, &vec![0u8; 4000]));
        assert_eq!(response.result, 256);
        assert_empty(&response);
        assert_eq!(mixer.status(7, 3).unwrap().overruns, 3744);

        request.length = 4001;
        let response = dispatch(&mut mixer, 7, &message(&request, &vec![0u8; 4000]));
        assert_eq!(response.result, AudioError::InvalidBuffer.code());
        assert_empty(&response);
    }

    #[test]
    fn malformed_messages_formats_and_full_rings_are_deterministic() {
        let mut mixer = Mixer::new();
        open(&mut mixer, 7, 1);
        let mut request = BrokerRequest::new(AUDIO_WRITE);
        request.handle = 1;
        request.frames = 256;
        request.length = 512;
        let response = dispatch(&mut mixer, 7, &message(&request, &[0u8; 512]));
        assert_eq!(response.result, 256);
        assert_empty(&response);

        request.frames = 1;
        request.length = 2;
        let response = dispatch(&mut mixer, 7, &message(&request, &[0u8; 2]));
        assert_eq!(response.result, AudioError::Busy.code());
        assert_empty(&response);
        assert_eq!(mixer.status(7, 1).unwrap().overruns, 1);

        let mut bad_version = BrokerRequest::new(AUDIO_STATUS);
        bad_version.handle = 1;
        bad_version.version += 1;
        let response = dispatch(&mut mixer, 7, &message(&bad_version, &[]));
        assert_eq!(response.result, AudioError::InvalidArgument.code());
        assert_empty(&response);

        let response = dispatch(&mut mixer, 7, &[0u8; BROKER_REQUEST_SIZE - 1]);
        assert_eq!(response.result, AudioError::InvalidArgument.code());
        let response = dispatch(&mut mixer, 7, &vec![0u8; MAX_MESSAGE_SIZE + 1]);
        assert_eq!(response.result, AudioError::InvalidBuffer.code());

        let mut invalid = BrokerRequest::new(AUDIO_OPEN);
        invalid.handle = 2;
        invalid.set_format(AudioFormat {
            sample_rate: 0,
            ..AudioFormat::mono_s16(48_000)
        });
        let response = dispatch(&mut mixer, 7, &message(&invalid, &[]));
        assert_eq!(response.result, AudioError::UnsupportedFormat.code());
        assert_empty(&response);
    }

    #[test]
    fn status_configure_volume_and_lifecycle_use_the_fixed_response() {
        let mut mixer = Mixer::new();
        open(&mut mixer, 7, 7);
        let mut status = BrokerRequest::new(AUDIO_STATUS);
        status.handle = 7;
        let response = dispatch(&mut mixer, 7, &message(&status, &[]));
        assert_eq!(response.result, 0);
        assert_eq!(response.state.handle, 7);
        assert_eq!(
            BrokerResponse::decode(&response.encode())
                .unwrap()
                .state
                .handle,
            7
        );

        let mut volume = BrokerRequest::new(AUDIO_SET_VOLUME);
        volume.handle = 7;
        volume.volume = AUDIO_VOLUME_UNITY / 2;
        let response = dispatch(&mut mixer, 7, &message(&volume, &[]));
        assert_eq!(response.result, 0);
        assert_empty(&response);
        assert_eq!(mixer.status(7, 7).unwrap().volume, AUDIO_VOLUME_UNITY / 2);

        let mut write = BrokerRequest::new(AUDIO_WRITE);
        write.handle = 7;
        write.frames = 1;
        write.length = 2;
        assert_eq!(dispatch(&mut mixer, 7, &message(&write, &[1, 2])).result, 1);

        let mut start = BrokerRequest::new(AUDIO_START);
        start.handle = 7;
        assert_empty(&dispatch(&mut mixer, 7, &message(&start, &[])));
        assert_eq!(mixer.status(7, 7).unwrap().state, AUDIO_STATE_RUNNING);
        let mut pause = BrokerRequest::new(AUDIO_PAUSE);
        pause.handle = 7;
        dispatch(&mut mixer, 7, &message(&pause, &[]));
        assert_eq!(mixer.status(7, 7).unwrap().state, AUDIO_STATE_PAUSED);
        let mut resume = BrokerRequest::new(AUDIO_RESUME);
        resume.handle = 7;
        dispatch(&mut mixer, 7, &message(&resume, &[]));
        assert_eq!(mixer.status(7, 7).unwrap().state, AUDIO_STATE_RUNNING);
        let mut drain = BrokerRequest::new(AUDIO_DRAIN);
        drain.handle = 7;
        dispatch(&mut mixer, 7, &message(&drain, &[]));
        assert_eq!(mixer.status(7, 7).unwrap().state, AUDIO_STATE_DRAINING);
        let mut stop = BrokerRequest::new(AUDIO_STOP);
        stop.handle = 7;
        dispatch(&mut mixer, 7, &message(&stop, &[]));
        assert_eq!(mixer.status(7, 7).unwrap().state, AUDIO_STATE_STOPPED);

        let mut configure = BrokerRequest::new(AUDIO_CONFIGURE);
        configure.handle = 7;
        configure.set_format(AudioFormat::mono_s16(44_100));
        let response = dispatch(&mut mixer, 7, &message(&configure, &[]));
        assert_eq!(response.result, 0);
        assert_eq!(response.state.sample_rate, 44_100);
        assert_eq!(response.state.state, AUDIO_STATE_READY);

        let mut close = BrokerRequest::new(AUDIO_CLOSE);
        close.handle = 7;
        let response = dispatch(&mut mixer, 7, &message(&close, &[]));
        assert_eq!(response.result, 0);
        assert_empty(&response);
        assert_eq!(mixer.status(7, 7), Err(AudioError::InvalidHandle));
    }

    #[test]
    fn release_process_removes_only_the_trusted_callers_streams() {
        let mut mixer = Mixer::new();
        open(&mut mixer, 7, 1);
        open(&mut mixer, 8, 2);
        let request = BrokerRequest::new(BROKER_RELEASE_PROCESS);
        let response = dispatch(&mut mixer, 7, &message(&request, &[]));
        assert_eq!(response.result, 0);
        assert_empty(&response);
        assert_eq!(mixer.status(7, 1), Err(AudioError::InvalidHandle));
        assert!(mixer.status(8, 2).is_ok());
        assert_eq!(mixer.active_streams(), 1);
    }
}
