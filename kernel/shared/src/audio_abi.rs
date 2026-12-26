//! Hardware-independent audio records and rules shared by the kernel and SDK.
//!
//! Every field is a `u64`. This keeps the records identical on ARMv6 and
//! x86-64 instead of exposing target-sized pointers or `usize` values.

pub const AUDIO_ABI_VERSION: u64 = 1;
pub const AUDIO_MAX_CHANNELS: u64 = 8;
pub const AUDIO_MAX_SAMPLE_RATE: u64 = 384_000;
pub const AUDIO_MAX_BUFFER_FRAMES: u64 = 65_536;
pub const AUDIO_VOLUME_UNITY: u64 = 65_536;

pub const AUDIO_OPEN: u64 = 1;
pub const AUDIO_CONFIGURE: u64 = 2;
pub const AUDIO_WRITE: u64 = 3;
pub const AUDIO_START: u64 = 4;
pub const AUDIO_PAUSE: u64 = 5;
pub const AUDIO_RESUME: u64 = 6;
pub const AUDIO_DRAIN: u64 = 7;
pub const AUDIO_STOP: u64 = 8;
pub const AUDIO_CLOSE: u64 = 9;
pub const AUDIO_STATUS: u64 = 10;
pub const AUDIO_SET_VOLUME: u64 = 11;

pub const AUDIO_STATE_CLOSED: u64 = 0;
pub const AUDIO_STATE_READY: u64 = 1;
pub const AUDIO_STATE_RUNNING: u64 = 2;
pub const AUDIO_STATE_PAUSED: u64 = 3;
pub const AUDIO_STATE_DRAINING: u64 = 4;
pub const AUDIO_STATE_STOPPED: u64 = 5;
pub const AUDIO_STATE_ERROR: u64 = 6;

pub const AUDIO_CHANNEL_LEFT: u64 = 0;
pub const AUDIO_CHANNEL_RIGHT: u64 = 1;
pub const AUDIO_CHANNEL_CENTER: u64 = 2;
pub const AUDIO_CHANNEL_LFE: u64 = 3;
pub const AUDIO_CHANNEL_SURROUND_LEFT: u64 = 4;
pub const AUDIO_CHANNEL_SURROUND_RIGHT: u64 = 5;
pub const AUDIO_CHANNEL_SIDE_LEFT: u64 = 6;
pub const AUDIO_CHANNEL_SIDE_RIGHT: u64 = 7;

#[repr(i64)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AudioError {
    InvalidArgument = -1,
    InvalidBuffer = -2,
    UnsupportedFormat = -3,
    InvalidHandle = -4,
    Busy = -5,
    DeviceUnavailable = -6,
    InvalidState = -7,
    NoMemory = -8,
}

impl AudioError {
    pub fn code(self) -> i64 {
        self as i64
    }

    pub fn from_code(code: i64) -> Option<Self> {
        match code {
            -1 => Some(Self::InvalidArgument),
            -2 => Some(Self::InvalidBuffer),
            -3 => Some(Self::UnsupportedFormat),
            -4 => Some(Self::InvalidHandle),
            -5 => Some(Self::Busy),
            -6 => Some(Self::DeviceUnavailable),
            -7 => Some(Self::InvalidState),
            -8 => Some(Self::NoMemory),
            _ => None,
        }
    }
}

pub fn result(value: i64) -> Result<i64, AudioError> {
    if value >= 0 {
        return Ok(value);
    }
    Err(AudioError::from_code(value).unwrap_or(AudioError::InvalidArgument))
}

/// One versioned request. Unused fields must be zero.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioRequest {
    pub version: u64,
    pub operation: u64,
    pub handle: u64,
    pub format: u64,
    pub buffer: u64,
    pub frames: u64,
    pub volume: u64,
    pub state: u64,
    pub reserved: u64,
}

impl AudioRequest {
    pub const fn new(operation: u64) -> Self {
        Self {
            version: AUDIO_ABI_VERSION,
            operation,
            handle: 0,
            format: 0,
            buffer: 0,
            frames: 0,
            volume: 0,
            state: 0,
            reserved: 0,
        }
    }

    pub fn validate(&self) -> Result<(), AudioError> {
        if self.version != AUDIO_ABI_VERSION || self.reserved != 0 {
            return Err(AudioError::InvalidArgument);
        }
        match self.operation {
            AUDIO_OPEN => {
                if self.handle == 0
                    && self.format != 0
                    && self.buffer == 0
                    && self.frames == 0
                    && self.volume == 0
                    && self.state != 0
                {
                    Ok(())
                } else {
                    Err(AudioError::InvalidArgument)
                }
            }
            AUDIO_CONFIGURE => {
                if self.handle != 0
                    && self.format != 0
                    && self.buffer == 0
                    && self.frames == 0
                    && self.volume == 0
                    && self.state != 0
                {
                    Ok(())
                } else {
                    Err(AudioError::InvalidArgument)
                }
            }
            AUDIO_WRITE => {
                if self.handle == 0 || self.format != 0 || self.volume != 0 || self.state != 0 {
                    return Err(AudioError::InvalidArgument);
                }
                if self.frames > AUDIO_MAX_BUFFER_FRAMES || (self.frames != 0 && self.buffer == 0) {
                    Err(AudioError::InvalidBuffer)
                } else {
                    Ok(())
                }
            }
            AUDIO_START | AUDIO_PAUSE | AUDIO_RESUME | AUDIO_DRAIN | AUDIO_STOP | AUDIO_CLOSE => {
                if self.handle != 0
                    && self.format == 0
                    && self.buffer == 0
                    && self.frames == 0
                    && self.volume == 0
                    && self.state == 0
                {
                    Ok(())
                } else {
                    Err(AudioError::InvalidArgument)
                }
            }
            AUDIO_STATUS => {
                if self.handle != 0
                    && self.format == 0
                    && self.buffer == 0
                    && self.frames == 0
                    && self.volume == 0
                    && self.state != 0
                {
                    Ok(())
                } else if self.state == 0 {
                    Err(AudioError::InvalidBuffer)
                } else {
                    Err(AudioError::InvalidArgument)
                }
            }
            AUDIO_SET_VOLUME => {
                if self.handle != 0
                    && self.format == 0
                    && self.buffer == 0
                    && self.frames == 0
                    && self.volume <= AUDIO_VOLUME_UNITY
                    && self.state == 0
                {
                    Ok(())
                } else {
                    Err(AudioError::InvalidArgument)
                }
            }
            _ => Err(AudioError::InvalidArgument),
        }
    }
}

/// Signed little-endian PCM format. Channel order uses four bits per channel,
/// starting at the least significant nibble; unused nibbles must be zero.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioFormat {
    pub sample_rate: u64,
    pub channels: u64,
    pub bits_per_sample: u64,
    pub channel_order: u64,
}

impl AudioFormat {
    pub const EMPTY: Self = Self {
        sample_rate: 0,
        channels: 0,
        bits_per_sample: 0,
        channel_order: 0,
    };

    pub const fn stereo_s16(sample_rate: u64) -> Self {
        Self {
            sample_rate,
            channels: 2,
            bits_per_sample: 16,
            channel_order: 0x10,
        }
    }

    pub const fn mono_s16(sample_rate: u64) -> Self {
        Self {
            sample_rate,
            channels: 1,
            bits_per_sample: 16,
            channel_order: AUDIO_CHANNEL_LEFT,
        }
    }

    pub fn validate(&self) -> Result<(), AudioError> {
        if self.sample_rate == 0
            || self.sample_rate > AUDIO_MAX_SAMPLE_RATE
            || self.channels == 0
            || self.channels > AUDIO_MAX_CHANNELS
            || !matches!(self.bits_per_sample, 8 | 16 | 24 | 32)
        {
            return Err(AudioError::UnsupportedFormat);
        }
        let channels = self.channels as usize;
        let used_bits = (channels * 4) as u32;
        if self.channel_order >> used_bits != 0 {
            return Err(AudioError::UnsupportedFormat);
        }
        let mut seen = 0u32;
        for index in 0..channels {
            let channel = ((self.channel_order >> (index * 4)) & 0xf) as u32;
            if channel > AUDIO_CHANNEL_SIDE_RIGHT as u32 || seen & (1u32 << channel) != 0 {
                return Err(AudioError::UnsupportedFormat);
            }
            seen |= 1u32 << channel;
        }
        Ok(())
    }

    pub fn frame_size(&self) -> Result<u64, AudioError> {
        self.validate()?;
        Ok(self.channels * (self.bits_per_sample / 8))
    }

    pub fn channel(&self, index: usize) -> Option<u64> {
        if index >= self.channels as usize {
            return None;
        }
        Some((self.channel_order >> (index * 4)) & 0xf)
    }
}

/// Snapshot of a stream. `position_frames` is consumed by the backend;
/// `buffered_frames` is the number of frames still queued.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioStreamState {
    pub handle: u64,
    pub state: u64,
    pub sample_rate: u64,
    pub channels: u64,
    pub bits_per_sample: u64,
    pub channel_order: u64,
    pub buffered_frames: u64,
    pub position_frames: u64,
    pub underruns: u64,
    pub overruns: u64,
    pub volume: u64,
    pub error: u64,
    pub reserved: u64,
}

impl AudioStreamState {
    pub const EMPTY: Self = Self {
        handle: 0,
        state: AUDIO_STATE_CLOSED,
        sample_rate: 0,
        channels: 0,
        bits_per_sample: 0,
        channel_order: 0,
        buffered_frames: 0,
        position_frames: 0,
        underruns: 0,
        overruns: 0,
        volume: AUDIO_VOLUME_UNITY,
        error: 0,
        reserved: 0,
    };
}

/// Description of one mixing operation. The actual mixer is implemented by the
/// hardware-independent playback core, not by a device driver.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioMix {
    pub format: AudioFormat,
    pub volume: u64,
    pub reserved: u64,
}

/// Timing description for a buffer or a stream position.
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AudioTiming {
    pub sample_rate: u64,
    pub frames: u64,
    pub start_us: u64,
    pub duration_us: u64,
}

const _: () = {
    assert!(core::mem::size_of::<AudioRequest>() == 72);
    assert!(core::mem::offset_of!(AudioRequest, operation) == 8);
    assert!(core::mem::offset_of!(AudioRequest, state) == 56);
    assert!(core::mem::size_of::<AudioFormat>() == 32);
    assert!(core::mem::offset_of!(AudioFormat, channel_order) == 24);
    assert!(core::mem::size_of::<AudioStreamState>() == 104);
    assert!(core::mem::offset_of!(AudioStreamState, buffered_frames) == 48);
    assert!(core::mem::offset_of!(AudioStreamState, error) == 88);
    assert!(core::mem::offset_of!(AudioStreamState, reserved) == 96);
    assert!(core::mem::size_of::<AudioMix>() == 48);
    assert!(core::mem::offset_of!(AudioMix, volume) == 32);
    assert!(core::mem::size_of::<AudioTiming>() == 32);
    assert!(core::mem::offset_of!(AudioTiming, duration_us) == 24);
};

fn sample_width(bits: u64) -> Result<usize, AudioError> {
    match bits {
        8 => Ok(1),
        16 => Ok(2),
        24 => Ok(3),
        32 => Ok(4),
        _ => Err(AudioError::UnsupportedFormat),
    }
}

/// Decodes one signed little-endian PCM sample.
pub fn decode_sample(bytes: &[u8], bits: u64) -> Result<i32, AudioError> {
    let width = sample_width(bits)?;
    if bytes.len() != width {
        return Err(AudioError::InvalidBuffer);
    }
    let mut raw = 0u32;
    for (index, byte) in bytes.iter().enumerate() {
        raw |= u32::from(*byte) << (index * 8);
    }
    let shift = 32 - bits as u32;
    Ok(((raw << shift) as i32) >> shift)
}

/// Encodes one signed little-endian PCM sample, rejecting values outside its
/// signed range.
pub fn encode_sample(sample: i32, bits: u64, output: &mut [u8]) -> Result<(), AudioError> {
    let width = sample_width(bits)?;
    if output.len() != width {
        return Err(AudioError::InvalidBuffer);
    }
    let bits = bits as u32;
    if bits < 32 {
        let minimum = -(1i64 << (bits - 1));
        let maximum = (1i64 << (bits - 1)) - 1;
        if i64::from(sample) < minimum || i64::from(sample) > maximum {
            return Err(AudioError::InvalidArgument);
        }
    }
    let mask = if bits == 32 {
        u32::MAX
    } else {
        (1u32 << bits) - 1
    };
    let raw = (sample as u32) & mask;
    for (index, byte) in output.iter_mut().enumerate() {
        *byte = (raw >> (index * 8)) as u8;
    }
    Ok(())
}

/// Scales signed 16-bit PCM samples in place with signed 64-bit intermediate
/// arithmetic and signed 16-bit saturation. Volume has 16 fractional bits, with
/// unity at 65,536.
pub fn scale_i16(pcm: &mut [u8], volume: u64) -> Result<(), AudioError> {
    if pcm.len() % 2 != 0 {
        return Err(AudioError::InvalidBuffer);
    }
    if volume > AUDIO_VOLUME_UNITY {
        return Err(AudioError::InvalidArgument);
    }
    for sample in pcm.chunks_exact_mut(2) {
        let value = i16::from_le_bytes([sample[0], sample[1]]);
        let scaled = (i64::from(value) * volume as i64) / AUDIO_VOLUME_UNITY as i64;
        let scaled = scaled.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
        sample.copy_from_slice(&scaled.to_le_bytes());
    }
    Ok(())
}

/// Adds a volume-scaled input stream to an output stream with signed 16-bit
/// saturation. Lengths must match and volume has 16 fractional bits, with unity
/// at 65,536.
pub fn mix_i16_into(output: &mut [i16], input: &[i16], volume: u64) -> Result<(), AudioError> {
    if output.len() != input.len() {
        return Err(AudioError::InvalidBuffer);
    }
    if volume > AUDIO_VOLUME_UNITY {
        return Err(AudioError::InvalidArgument);
    }
    for (output, input) in output.iter_mut().zip(input) {
        let scaled = (i64::from(*input) * volume as i64) / AUDIO_VOLUME_UNITY as i64;
        let mixed = i64::from(*output) + scaled;
        *output = if mixed > i64::from(i16::MAX) {
            i16::MAX
        } else if mixed < i64::from(i16::MIN) {
            i16::MIN
        } else {
            mixed as i16
        };
    }
    Ok(())
}

/// Pure lifecycle rules shared by the stream table and its tests.
pub fn transition(state: u64, operation: u64) -> Result<u64, AudioError> {
    transition_buffered(state, operation, 0)
}

/// `buffered` is the number of queued frames. Draining is complete only when
/// the backend has consumed that queue; an empty queue completes immediately.
pub fn transition_buffered(state: u64, operation: u64, buffered: u64) -> Result<u64, AudioError> {
    match (state, operation) {
        (AUDIO_STATE_CLOSED, AUDIO_OPEN) => Ok(AUDIO_STATE_READY),
        (AUDIO_STATE_READY, AUDIO_CONFIGURE) | (AUDIO_STATE_STOPPED, AUDIO_CONFIGURE) => {
            Ok(AUDIO_STATE_READY)
        }
        (AUDIO_STATE_READY, AUDIO_START) | (AUDIO_STATE_STOPPED, AUDIO_START) => {
            Ok(AUDIO_STATE_RUNNING)
        }
        (AUDIO_STATE_RUNNING, AUDIO_PAUSE) => Ok(AUDIO_STATE_PAUSED),
        (AUDIO_STATE_PAUSED, AUDIO_RESUME) => Ok(AUDIO_STATE_RUNNING),
        (AUDIO_STATE_RUNNING, AUDIO_DRAIN) | (AUDIO_STATE_PAUSED, AUDIO_DRAIN) => {
            Ok(if buffered == 0 {
                AUDIO_STATE_READY
            } else {
                AUDIO_STATE_DRAINING
            })
        }
        (AUDIO_STATE_READY, AUDIO_STOP)
        | (AUDIO_STATE_RUNNING, AUDIO_STOP)
        | (AUDIO_STATE_PAUSED, AUDIO_STOP)
        | (AUDIO_STATE_DRAINING, AUDIO_STOP) => Ok(AUDIO_STATE_STOPPED),
        (state, AUDIO_WRITE)
            if matches!(
                state,
                AUDIO_STATE_READY | AUDIO_STATE_RUNNING | AUDIO_STATE_PAUSED
            ) =>
        {
            Ok(state)
        }
        (state, AUDIO_SET_VOLUME) | (state, AUDIO_STATUS) if state != AUDIO_STATE_CLOSED => {
            Ok(state)
        }
        (state, AUDIO_CLOSE) if state != AUDIO_STATE_CLOSED => Ok(AUDIO_STATE_CLOSED),
        _ => Err(AudioError::InvalidState),
    }
}

/// The deterministic result of one device period. The backend supplies the
/// period length; this function only changes the hardware-independent queue.
pub fn device_period(
    state: u64,
    buffered: &mut u64,
    position: &mut u64,
    underruns: &mut u64,
    period_frames: u64,
) -> Result<u64, AudioError> {
    if state != AUDIO_STATE_RUNNING && state != AUDIO_STATE_DRAINING {
        return Err(AudioError::InvalidState);
    }
    let consumed = period_frames.min(*buffered);
    *buffered -= consumed;
    *position = position.saturating_add(consumed);
    if consumed < period_frames {
        *underruns = underruns.saturating_add(1);
    }
    if state == AUDIO_STATE_DRAINING && *buffered == 0 {
        Ok(AUDIO_STATE_READY)
    } else {
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_have_stable_layout() {
        assert_eq!(core::mem::size_of::<AudioRequest>(), 72);
        assert_eq!(core::mem::size_of::<AudioFormat>(), 32);
        assert_eq!(core::mem::size_of::<AudioStreamState>(), 104);
        assert_eq!(core::mem::size_of::<AudioMix>(), 48);
        assert_eq!(core::mem::size_of::<AudioTiming>(), 32);
        assert_eq!(core::mem::offset_of!(AudioRequest, state), 56);
        assert_eq!(core::mem::offset_of!(AudioStreamState, error), 88);
        assert_eq!(core::mem::offset_of!(AudioStreamState, reserved), 96);
    }

    #[test]
    fn format_validation_checks_channels_and_order() {
        let stereo = AudioFormat::stereo_s16(48_000);
        assert_eq!(stereo.frame_size(), Ok(4));
        assert_eq!(stereo.channel(0), Some(AUDIO_CHANNEL_LEFT));
        assert_eq!(stereo.channel(1), Some(AUDIO_CHANNEL_RIGHT));
        assert_eq!(stereo.channel(2), None);

        let mut invalid = stereo;
        invalid.channels = 0;
        assert_eq!(invalid.validate(), Err(AudioError::UnsupportedFormat));
        invalid = stereo;
        invalid.bits_per_sample = 12;
        assert_eq!(invalid.validate(), Err(AudioError::UnsupportedFormat));
        invalid = stereo;
        invalid.channel_order = 0;
        assert_eq!(invalid.validate(), Err(AudioError::UnsupportedFormat));
        invalid = stereo;
        invalid.channel_order = 1u64 << 63;
        assert_eq!(invalid.validate(), Err(AudioError::UnsupportedFormat));
    }

    #[test]
    fn pcm_conversion_round_trips_and_sign_extends() {
        for bits in [8, 16, 24, 32] {
            let width = sample_width(bits).unwrap();
            let maximum = if bits == 32 {
                i32::MAX
            } else {
                (1i32 << (bits - 1)) - 1
            };
            let minimum = if bits == 32 {
                i32::MIN
            } else {
                -(1i32 << (bits - 1))
            };
            for sample in [minimum, -1, 0, 1, maximum] {
                let mut bytes = [0u8; 4];
                encode_sample(sample, bits, &mut bytes[..width]).unwrap();
                assert_eq!(decode_sample(&bytes[..width], bits), Ok(sample));
            }
        }
        let mut bytes = [0u8; 2];
        assert_eq!(
            encode_sample(128, 8, &mut bytes[..1]),
            Err(AudioError::InvalidArgument)
        );
        assert_eq!(decode_sample(&bytes, 16), Ok(0));
        assert_eq!(
            decode_sample(&bytes[..1], 16),
            Err(AudioError::InvalidBuffer)
        );
    }

    #[test]
    fn scaling_pcm_bytes_handles_volume_limits_and_saturation() {
        let mut pcm = [0x00, 0x80, 0xff, 0x7f, 0xd6, 0xff];
        scale_i16(&mut pcm, AUDIO_VOLUME_UNITY / 2).unwrap();
        assert_eq!(pcm, [0x00, 0xc0, 0xff, 0x3f, 0xeb, 0xff]);

        scale_i16(&mut pcm, 0).unwrap();
        assert_eq!(pcm, [0; 6]);
        assert_eq!(
            scale_i16(&mut pcm, AUDIO_VOLUME_UNITY + 1),
            Err(AudioError::InvalidArgument)
        );
        assert_eq!(
            scale_i16(&mut [0], AUDIO_VOLUME_UNITY),
            Err(AudioError::InvalidBuffer)
        );
    }

    #[test]
    fn mixing_scales_and_saturates() {
        let mut output = [0i16, 30_000, -30_000];
        let input = [32_767i16, 32_767, -32_767];
        mix_i16_into(&mut output, &input, AUDIO_VOLUME_UNITY).unwrap();
        assert_eq!(output, [32_767, i16::MAX, i16::MIN]);

        let mut output = [1_000i16];
        mix_i16_into(&mut output, &[2_000], AUDIO_VOLUME_UNITY / 2).unwrap();
        assert_eq!(output, [2_000]);
        assert_eq!(
            mix_i16_into(&mut output, &[], AUDIO_VOLUME_UNITY),
            Err(AudioError::InvalidBuffer)
        );
        assert_eq!(
            mix_i16_into(&mut output, &[0], AUDIO_VOLUME_UNITY + 1),
            Err(AudioError::InvalidArgument)
        );
    }

    #[test]
    fn lifecycle_rejects_invalid_transitions() {
        assert_eq!(
            transition_buffered(AUDIO_STATE_CLOSED, AUDIO_START, 0),
            Err(AudioError::InvalidState)
        );
        let mut state = transition(AUDIO_STATE_CLOSED, AUDIO_OPEN).unwrap();
        state = transition(state, AUDIO_START).unwrap();
        state = transition(state, AUDIO_PAUSE).unwrap();
        state = transition(state, AUDIO_RESUME).unwrap();
        state = transition_buffered(state, AUDIO_DRAIN, 4).unwrap();
        assert_eq!(state, AUDIO_STATE_DRAINING);
        state = transition(state, AUDIO_STOP).unwrap();
        state = transition(state, AUDIO_CLOSE).unwrap();
        assert_eq!(state, AUDIO_STATE_CLOSED);
        assert_eq!(
            transition(AUDIO_STATE_READY, AUDIO_PAUSE),
            Err(AudioError::InvalidState)
        );
        assert_eq!(
            transition_buffered(AUDIO_STATE_READY, AUDIO_DRAIN, 0),
            Err(AudioError::InvalidState)
        );
        assert_eq!(
            transition_buffered(AUDIO_STATE_RUNNING, AUDIO_DRAIN, 0),
            Ok(AUDIO_STATE_READY)
        );
    }

    #[test]
    fn device_period_consumes_frames_and_counts_underruns_once() {
        let (mut buffered, mut position, mut underruns) = (3, 10, 0);
        assert_eq!(
            device_period(
                AUDIO_STATE_RUNNING,
                &mut buffered,
                &mut position,
                &mut underruns,
                2
            ),
            Ok(AUDIO_STATE_RUNNING)
        );
        assert_eq!((buffered, position, underruns), (1, 12, 0));
        assert_eq!(
            device_period(
                AUDIO_STATE_RUNNING,
                &mut buffered,
                &mut position,
                &mut underruns,
                2
            ),
            Ok(AUDIO_STATE_RUNNING)
        );
        assert_eq!((buffered, position, underruns), (0, 13, 1));
        assert_eq!(
            device_period(
                AUDIO_STATE_RUNNING,
                &mut buffered,
                &mut position,
                &mut underruns,
                2
            ),
            Ok(AUDIO_STATE_RUNNING)
        );
        assert_eq!((buffered, position, underruns), (0, 13, 2));
        assert_eq!(
            device_period(
                AUDIO_STATE_PAUSED,
                &mut buffered,
                &mut position,
                &mut underruns,
                2
            ),
            Err(AudioError::InvalidState)
        );

        let (mut buffered, mut position, mut underruns) = (2, 0, 0);
        assert_eq!(
            device_period(
                AUDIO_STATE_DRAINING,
                &mut buffered,
                &mut position,
                &mut underruns,
                2
            ),
            Ok(AUDIO_STATE_READY)
        );
        assert_eq!((buffered, position, underruns), (0, 2, 0));
    }

    #[test]
    fn errors_are_only_negative_results() {
        assert_eq!(result(0), Ok(0));
        assert_eq!(result(42), Ok(42));
        assert_eq!(result(-6), Err(AudioError::DeviceUnavailable));
        assert_eq!(result(-99), Err(AudioError::InvalidArgument));
    }

    #[test]
    fn requests_reject_invalid_fields() {
        let mut request = AudioRequest::new(AUDIO_OPEN);
        request.format = 1;
        request.state = 1;
        assert_eq!(request.validate(), Ok(()));
        request.version += 1;
        assert_eq!(request.validate(), Err(AudioError::InvalidArgument));

        let mut request = AudioRequest::new(AUDIO_WRITE);
        request.handle = 1;
        request.buffer = 1;
        request.frames = AUDIO_MAX_BUFFER_FRAMES + 1;
        assert_eq!(request.validate(), Err(AudioError::InvalidBuffer));

        let mut request = AudioRequest::new(AUDIO_SET_VOLUME);
        request.handle = 1;
        request.volume = AUDIO_VOLUME_UNITY + 1;
        assert_eq!(request.validate(), Err(AudioError::InvalidArgument));
        assert_eq!(
            AudioRequest::new(99).validate(),
            Err(AudioError::InvalidArgument)
        );
    }
}
