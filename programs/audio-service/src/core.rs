//! Allocation-free user-space stream and mixer state.
//!
//! The device broker, not a stream client, calls the consumption methods.
//! Client operations take the owner supplied by the service boundary.

use mantos_sdk::audio_abi::{
    decode_sample, device_period, mix_i16_into, transition_buffered, AudioError, AudioFormat,
    AudioStreamState, AUDIO_CLOSE, AUDIO_CONFIGURE, AUDIO_DRAIN, AUDIO_MAX_BUFFER_FRAMES,
    AUDIO_MAX_CHANNELS, AUDIO_PAUSE, AUDIO_RESUME, AUDIO_SET_VOLUME, AUDIO_START,
    AUDIO_STATE_CLOSED, AUDIO_STATE_DRAINING, AUDIO_STATE_READY, AUDIO_STATE_RUNNING,
    AUDIO_STATE_STOPPED, AUDIO_STOP, AUDIO_VOLUME_UNITY, AUDIO_WRITE,
};

pub const MAX_STREAMS: usize = 8;
pub const STREAM_FRAMES: usize = 256;
pub const MAX_CHANNELS: usize = AUDIO_MAX_CHANNELS as usize;
pub const MAX_FRAME_BYTES: usize = 32;
pub const STREAM_BYTES: usize = STREAM_FRAMES * MAX_FRAME_BYTES;
pub const MAX_PERIOD_FRAMES: usize = STREAM_FRAMES;
pub const MAX_PERIOD_SAMPLES: usize = MAX_PERIOD_FRAMES * MAX_CHANNELS;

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
    buffer: [u8; STREAM_BYTES],
    head: usize,
    tail: usize,
    len_frames: usize,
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
        buffer: [0; STREAM_BYTES],
        head: 0,
        tail: 0,
        len_frames: 0,
    };

    fn snapshot(&self) -> AudioStreamState {
        AudioStreamState {
            handle: self.handle,
            state: self.state,
            sample_rate: self.format.sample_rate,
            channels: self.format.channels,
            bits_per_sample: self.format.bits_per_sample,
            channel_order: self.format.channel_order,
            buffered_frames: self.len_frames as u64,
            position_frames: self.position,
            underruns: self.underruns,
            overruns: self.overruns,
            volume: self.volume,
            error: self.error,
            reserved: 0,
        }
    }
}

pub struct Mixer {
    streams: [Stream; MAX_STREAMS],
}

impl Mixer {
    pub const fn new() -> Self {
        Self {
            streams: [Stream::EMPTY; MAX_STREAMS],
        }
    }

    pub fn active_streams(&self) -> usize {
        self.streams.iter().filter(|stream| stream.active).count()
    }

    fn find(&self, owner: u32, handle: u64) -> Option<usize> {
        self.streams
            .iter()
            .position(|stream| stream.active && stream.owner == owner && stream.handle == handle)
    }

    fn find_handle(&self, handle: u64) -> Option<usize> {
        self.streams
            .iter()
            .position(|stream| stream.active && stream.handle == handle)
    }

    pub fn open(&mut self, owner: u32, handle: u64, format: AudioFormat) -> Result<(), AudioError> {
        self.open_inner(owner, handle, format)
    }

    fn open_inner(
        &mut self,
        owner: u32,
        handle: u64,
        format: AudioFormat,
    ) -> Result<(), AudioError> {
        if handle == 0
            || self
                .streams
                .iter()
                .any(|stream| stream.active && stream.handle == handle)
        {
            return Err(AudioError::InvalidHandle);
        }
        let frame_size = format
            .frame_size()
            .map_err(|_| AudioError::UnsupportedFormat)? as usize;
        let index = self
            .streams
            .iter()
            .position(|stream| !stream.active)
            .ok_or(AudioError::NoMemory)?;
        let mut stream = Stream::EMPTY;
        stream.active = true;
        stream.handle = handle;
        stream.owner = owner;
        stream.format = format;
        stream.frame_size = frame_size;
        stream.state = AUDIO_STATE_READY;
        self.streams[index] = stream;
        Ok(())
    }

    /// Accepts whole frames without waiting. A full ring reports `Busy` after
    /// counting the rejected frames as overruns; a partial write returns the
    /// accepted frame count and counts the remainder.
    pub fn write(&mut self, owner: u32, handle: u64, input: &[u8]) -> Result<u64, AudioError> {
        let length = u64::try_from(input.len()).map_err(|_| AudioError::InvalidBuffer)?;
        self.write_inner(owner, handle, input, 0, length, None)
    }

    pub fn write_chunk(
        &mut self,
        owner: u32,
        handle: u64,
        input: &[u8],
        offset: u64,
        length: u64,
        frames: u64,
    ) -> Result<u64, AudioError> {
        self.write_inner(owner, handle, input, offset, length, Some(frames))
    }

    fn write_inner(
        &mut self,
        owner: u32,
        handle: u64,
        input: &[u8],
        offset: u64,
        length: u64,
        expected_frames: Option<u64>,
    ) -> Result<u64, AudioError> {
        let index = self.find(owner, handle).ok_or(AudioError::InvalidHandle)?;
        let stream = &mut self.streams[index];
        transition_buffered(stream.state, AUDIO_WRITE, stream.len_frames as u64)?;
        let frame_size = u64::try_from(stream.frame_size).map_err(|_| AudioError::InvalidBuffer)?;
        let requested = match expected_frames {
            Some(frames) => frames,
            None => {
                if input.len() % stream.frame_size != 0 {
                    return Err(AudioError::InvalidBuffer);
                }
                let frames = input.len() / stream.frame_size;
                u64::try_from(frames).map_err(|_| AudioError::InvalidBuffer)?
            }
        };
        if expected_frames.is_some()
            && requested
                .checked_mul(frame_size)
                .ok_or(AudioError::InvalidBuffer)?
                != length
        {
            return Err(AudioError::InvalidBuffer);
        }
        let byte_offset = offset
            .checked_mul(frame_size)
            .ok_or(AudioError::InvalidBuffer)?;
        let end = byte_offset
            .checked_add(length)
            .ok_or(AudioError::InvalidBuffer)?;
        if end > input.len() as u64 {
            return Err(AudioError::InvalidBuffer);
        }
        let start = usize::try_from(byte_offset).map_err(|_| AudioError::InvalidBuffer)?;
        let length_usize = usize::try_from(length).map_err(|_| AudioError::InvalidBuffer)?;
        let end = start
            .checked_add(length_usize)
            .ok_or(AudioError::InvalidBuffer)?;
        let input = &input[start..end];
        if requested > AUDIO_MAX_BUFFER_FRAMES {
            return Err(AudioError::InvalidBuffer);
        }
        let free = STREAM_FRAMES
            .checked_sub(stream.len_frames)
            .ok_or(AudioError::InvalidState)?;
        let requested_usize = usize::try_from(requested).map_err(|_| AudioError::InvalidBuffer)?;
        let accepted = requested_usize.min(free);
        stream.overruns = stream.overruns.saturating_add(requested - accepted as u64);
        if requested == 0 {
            return Ok(0);
        }
        if accepted == 0 {
            return Err(AudioError::Busy);
        }
        let bytes = accepted
            .checked_mul(stream.frame_size)
            .ok_or(AudioError::InvalidBuffer)?;
        let capacity_bytes = STREAM_FRAMES
            .checked_mul(stream.frame_size)
            .ok_or(AudioError::InvalidBuffer)?;
        let mut copied = 0;
        while copied < bytes {
            let count = (bytes - copied).min(capacity_bytes - stream.head);
            stream.buffer[stream.head..stream.head + count]
                .copy_from_slice(&input[copied..copied + count]);
            stream.head = (stream.head + count) % capacity_bytes;
            copied += count;
        }
        stream.len_frames += accepted;
        Ok(accepted as u64)
    }

    pub fn configure(
        &mut self,
        owner: u32,
        handle: u64,
        format: AudioFormat,
    ) -> Result<(), AudioError> {
        let frame_size = format
            .frame_size()
            .map_err(|_| AudioError::UnsupportedFormat)? as usize;
        let index = self.find(owner, handle).ok_or(AudioError::InvalidHandle)?;
        let stream = &mut self.streams[index];
        if stream.len_frames != 0 {
            return Err(AudioError::Busy);
        }
        let next = transition_buffered(stream.state, AUDIO_CONFIGURE, 0)?;
        stream.state = next;
        stream.format = format;
        stream.frame_size = frame_size;
        stream.head = 0;
        stream.tail = 0;
        Ok(())
    }

    pub fn lifecycle(&mut self, owner: u32, handle: u64, operation: u64) -> Result<(), AudioError> {
        if operation == AUDIO_CLOSE {
            return self.close(owner, handle);
        }
        if !matches!(
            operation,
            AUDIO_START | AUDIO_PAUSE | AUDIO_RESUME | AUDIO_DRAIN | AUDIO_STOP
        ) {
            return Err(AudioError::InvalidArgument);
        }
        let index = self.find(owner, handle).ok_or(AudioError::InvalidHandle)?;
        let stream = &mut self.streams[index];
        let next = transition_buffered(stream.state, operation, stream.len_frames as u64)?;
        if operation == AUDIO_STOP {
            stream.state = AUDIO_STATE_STOPPED;
            stream.head = 0;
            stream.tail = 0;
            stream.len_frames = 0;
        } else {
            stream.state = next;
        }
        Ok(())
    }

    fn close(&mut self, owner: u32, handle: u64) -> Result<(), AudioError> {
        let index = self.find(owner, handle).ok_or(AudioError::InvalidHandle)?;
        let stream = &self.streams[index];
        transition_buffered(stream.state, AUDIO_CLOSE, stream.len_frames as u64)?;
        self.streams[index] = Stream::EMPTY;
        Ok(())
    }

    pub fn set_volume(&mut self, owner: u32, handle: u64, volume: u64) -> Result<(), AudioError> {
        if volume > AUDIO_VOLUME_UNITY {
            return Err(AudioError::InvalidArgument);
        }
        let index = self.find(owner, handle).ok_or(AudioError::InvalidHandle)?;
        let stream = &mut self.streams[index];
        transition_buffered(stream.state, AUDIO_SET_VOLUME, stream.len_frames as u64)?;
        stream.volume = volume;
        Ok(())
    }

    pub fn status(&self, owner: u32, handle: u64) -> Result<AudioStreamState, AudioError> {
        let index = self.find(owner, handle).ok_or(AudioError::InvalidHandle)?;
        Ok(self.streams[index].snapshot())
    }

    pub fn release_owner(&mut self, owner: u32) {
        for stream in &mut self.streams {
            if stream.active && stream.owner == owner {
                *stream = Stream::EMPTY;
            }
        }
    }

    pub fn shutdown(&mut self) {
        for stream in &mut self.streams {
            *stream = Stream::EMPTY;
        }
    }

    /// Converts one device period to signed 16-bit PCM. Missing frames remain
    /// zero, and the shared device-period rule records underruns and drain state.
    pub fn consume_s16(&mut self, handle: u64, output: &mut [i16]) -> Result<u64, AudioError> {
        let index = self.find_handle(handle).ok_or(AudioError::InvalidHandle)?;
        let (format, frame_size, state) = {
            let stream = &self.streams[index];
            (stream.format, stream.frame_size, stream.state)
        };
        if state != AUDIO_STATE_RUNNING && state != AUDIO_STATE_DRAINING {
            return Err(AudioError::InvalidState);
        }
        let channels = format.channels as usize;
        if channels == 0 || channels > MAX_CHANNELS || output.len() % channels != 0 {
            return Err(AudioError::InvalidBuffer);
        }
        let period_frames = output.len() / channels;
        let period_u64 = u64::try_from(period_frames).map_err(|_| AudioError::InvalidBuffer)?;
        if period_frames > MAX_PERIOD_FRAMES || period_u64 > AUDIO_MAX_BUFFER_FRAMES {
            return Err(AudioError::InvalidBuffer);
        }
        let width = (format.bits_per_sample / 8) as usize;
        let capacity_bytes = STREAM_FRAMES
            .checked_mul(frame_size)
            .ok_or(AudioError::InvalidBuffer)?;
        let stream = &mut self.streams[index];
        let available = stream.len_frames;
        let consumed = period_frames.min(available);
        let mut buffered = available as u64;
        let mut position = stream.position;
        let mut underruns = stream.underruns;
        let next = device_period(
            state,
            &mut buffered,
            &mut position,
            &mut underruns,
            period_u64,
        )?;
        let remaining = usize::try_from(buffered).map_err(|_| AudioError::InvalidState)?;

        output.fill(0);
        let mut tail = stream.tail;
        let mut frame = [0u8; MAX_FRAME_BYTES];
        for frame_index in 0..consumed {
            let first = (capacity_bytes - tail).min(frame_size);
            frame[..first].copy_from_slice(&stream.buffer[tail..tail + first]);
            if first < frame_size {
                frame[first..frame_size].copy_from_slice(&stream.buffer[..frame_size - first]);
            }
            for channel in 0..channels {
                let start = channel * width;
                let sample = decode_sample(&frame[start..start + width], format.bits_per_sample)?;
                output[frame_index * channels + channel] = to_s16(sample, format.bits_per_sample);
            }
            tail = (tail + frame_size) % capacity_bytes;
        }
        stream.tail = tail;
        stream.len_frames = remaining;
        stream.position = position;
        stream.underruns = underruns;
        stream.state = next;
        Ok(consumed as u64)
    }

    /// Mixes one period into signed 16-bit output. Playing streams must have
    /// the same sample rate and channel layout; bit depth may differ. The
    /// output uses that channel order. No resampling is implied by this method.
    pub fn mix_period(
        &mut self,
        output: &mut [i16],
        period_frames: usize,
        channels: usize,
    ) -> Result<(), AudioError> {
        if channels == 0 || channels > MAX_CHANNELS {
            return Err(AudioError::InvalidArgument);
        }
        if period_frames > MAX_PERIOD_FRAMES {
            return Err(AudioError::InvalidBuffer);
        }
        let period_u64 = u64::try_from(period_frames).map_err(|_| AudioError::InvalidBuffer)?;
        if period_u64 > AUDIO_MAX_BUFFER_FRAMES {
            return Err(AudioError::InvalidBuffer);
        }
        let expected = period_frames
            .checked_mul(channels)
            .ok_or(AudioError::InvalidBuffer)?;
        if output.len() != expected {
            return Err(AudioError::InvalidBuffer);
        }

        let mut mix_format = AudioFormat::EMPTY;
        let mut playing = false;
        for stream in self.streams.iter().filter(|stream| {
            stream.active
                && (stream.state == AUDIO_STATE_RUNNING || stream.state == AUDIO_STATE_DRAINING)
        }) {
            stream.format.validate()?;
            if stream.format.channels as usize != channels {
                return Err(AudioError::UnsupportedFormat);
            }
            if playing
                && (stream.format.sample_rate != mix_format.sample_rate
                    || stream.format.channel_order != mix_format.channel_order)
            {
                return Err(AudioError::UnsupportedFormat);
            }
            if !playing {
                mix_format = stream.format;
                playing = true;
            }
        }

        output.fill(0);
        if !playing {
            return Ok(());
        }
        let mut scratch = [0i16; MAX_PERIOD_SAMPLES];
        for index in 0..MAX_STREAMS {
            let (handle, state, volume) = {
                let stream = &self.streams[index];
                (stream.handle, stream.state, stream.volume)
            };
            if state == AUDIO_STATE_RUNNING || state == AUDIO_STATE_DRAINING {
                self.consume_s16(handle, &mut scratch[..expected])?;
                mix_i16_into(output, &scratch[..expected], volume)?;
            }
        }
        Ok(())
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn to_s16(sample: i32, bits: u64) -> i16 {
    let shift = if bits < 16 { 16 - bits } else { bits - 16 };
    let scaled = if bits < 16 {
        i64::from(sample) << shift
    } else {
        i64::from(sample) >> shift
    };
    if scaled > i64::from(i16::MAX) {
        i16::MAX
    } else if scaled < i64::from(i16::MIN) {
        i16::MIN
    } else {
        scaled as i16
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mantos_sdk::audio_abi::encode_sample;

    fn encode16(samples: &[i16], output: &mut [u8]) {
        for (index, sample) in samples.iter().enumerate() {
            encode_sample(
                i32::from(*sample),
                16,
                &mut output[index * 2..index * 2 + 2],
            )
            .unwrap();
        }
    }

    fn open(mixer: &mut Mixer, owner: u32, handle: u64, format: AudioFormat) -> u64 {
        mixer.open(owner, handle, format).unwrap();
        handle
    }

    #[test]
    fn ring_bounds_partial_writes_and_overruns() {
        let mut mixer = Mixer::new();
        let handle = open(&mut mixer, 7, 1, AudioFormat::mono_s16(48_000));
        let input = [0x5au8; (STREAM_FRAMES + 17) * 2];
        assert_eq!(mixer.write(7, handle, &input), Ok(STREAM_FRAMES as u64));
        let state = mixer.status(7, handle).unwrap();
        assert_eq!(state.buffered_frames, STREAM_FRAMES as u64);
        assert_eq!(state.overruns, 17);
        assert_eq!(mixer.write(7, handle, &[0; 2]), Err(AudioError::Busy));
        assert_eq!(mixer.status(7, handle).unwrap().overruns, 18);
        assert_eq!(
            mixer.write(7, handle, &[0; 3]),
            Err(AudioError::InvalidBuffer)
        );
    }

    #[test]
    fn format_and_stream_limits_are_enforced() {
        let mut mixer = Mixer::new();
        let invalid = AudioFormat {
            sample_rate: 0,
            ..AudioFormat::stereo_s16(48_000)
        };
        assert_eq!(
            mixer.open(7, 1, invalid),
            Err(AudioError::UnsupportedFormat)
        );
        assert_eq!(
            mixer.open(7, 0, AudioFormat::stereo_s16(48_000)),
            Err(AudioError::InvalidHandle)
        );
        let mut handles = [0u64; MAX_STREAMS];
        for (index, handle) in handles.iter_mut().enumerate() {
            *handle = open(
                &mut mixer,
                7,
                index as u64 + 1,
                AudioFormat::stereo_s16(48_000),
            );
        }
        assert_eq!(
            mixer.open(8, 1, AudioFormat::stereo_s16(48_000)),
            Err(AudioError::InvalidHandle)
        );
        assert_eq!(
            mixer.open(7, 9, AudioFormat::stereo_s16(48_000)),
            Err(AudioError::NoMemory)
        );
    }

    #[test]
    fn lifecycle_and_owner_errors_do_not_change_state() {
        let mut mixer = Mixer::new();
        let handle = open(&mut mixer, 7, 1, AudioFormat::stereo_s16(48_000));
        assert_eq!(
            mixer.lifecycle(7, handle, AUDIO_PAUSE),
            Err(AudioError::InvalidState)
        );
        assert_eq!(
            mixer.write(8, handle, &[0; 4]),
            Err(AudioError::InvalidHandle)
        );
        mixer.write(7, handle, &[0; 4]).unwrap();
        assert_eq!(
            mixer.configure(7, handle, AudioFormat::mono_s16(44_100)),
            Err(AudioError::Busy)
        );
        mixer.lifecycle(7, handle, AUDIO_START).unwrap();
        mixer.lifecycle(7, handle, AUDIO_PAUSE).unwrap();
        mixer.lifecycle(7, handle, AUDIO_RESUME).unwrap();
        mixer.lifecycle(7, handle, AUDIO_DRAIN).unwrap();
        assert_eq!(mixer.status(7, handle).unwrap().state, AUDIO_STATE_DRAINING);
        mixer.lifecycle(7, handle, AUDIO_STOP).unwrap();
        assert_eq!(mixer.status(7, handle).unwrap().buffered_frames, 0);
        assert_eq!(
            mixer.write(7, handle, &[0; 4]),
            Err(AudioError::InvalidState)
        );
        mixer
            .configure(7, handle, AudioFormat::mono_s16(44_100))
            .unwrap();
        assert_eq!(mixer.status(7, handle).unwrap().channels, 1);
        assert_eq!(mixer.write(7, handle, &[0; 2]), Ok(1));
        mixer.lifecycle(7, handle, AUDIO_CLOSE).unwrap();
        assert_eq!(mixer.status(7, handle), Err(AudioError::InvalidHandle));
    }

    #[test]
    fn consume_converts_pcm_fills_silence_and_finishes_drain() {
        let mut mixer = Mixer::new();
        let format = AudioFormat {
            sample_rate: 48_000,
            channels: 1,
            bits_per_sample: 8,
            channel_order: 0,
        };
        let handle = open(&mut mixer, 7, 1, format);
        mixer.write(7, handle, &[0x80, 0x7f]).unwrap();
        mixer.lifecycle(7, handle, AUDIO_START).unwrap();
        mixer.lifecycle(7, handle, AUDIO_DRAIN).unwrap();
        let mut output = [1i16; 4];
        assert_eq!(mixer.consume_s16(handle, &mut output), Ok(2));
        assert_eq!(output, [-32_768, 32_512, 0, 0]);
        let state = mixer.status(7, handle).unwrap();
        assert_eq!(state.state, AUDIO_STATE_READY);
        assert_eq!(state.position_frames, 2);
        assert_eq!(state.underruns, 1);
        assert_eq!(state.buffered_frames, 0);
    }

    #[test]
    fn ring_wrap_preserves_frame_order() {
        let mut mixer = Mixer::new();
        let handle = open(&mut mixer, 7, 1, AudioFormat::mono_s16(48_000));
        let mut first = [0i16; 200];
        for (index, sample) in first.iter_mut().enumerate() {
            *sample = index as i16;
        }
        let mut first_pcm = [0u8; 400];
        encode16(&first, &mut first_pcm);
        mixer.write(7, handle, &first_pcm).unwrap();
        mixer.lifecycle(7, handle, AUDIO_START).unwrap();

        let mut consumed = [0i16; 150];
        assert_eq!(mixer.consume_s16(handle, &mut consumed), Ok(150));
        for (index, sample) in consumed.iter().enumerate() {
            assert_eq!(*sample, index as i16);
        }

        let mut second = [0i16; 100];
        for (index, sample) in second.iter_mut().enumerate() {
            *sample = (200 + index) as i16;
        }
        let mut second_pcm = [0u8; 200];
        encode16(&second, &mut second_pcm);
        assert_eq!(mixer.write(7, handle, &second_pcm), Ok(100));
        let mut remaining = [0i16; 150];
        assert_eq!(mixer.consume_s16(handle, &mut remaining), Ok(150));
        for (index, sample) in remaining.iter().enumerate() {
            assert_eq!(*sample, (150 + index) as i16);
        }
    }

    #[test]
    fn mixing_applies_volume_and_clips_both_directions() {
        let mut mixer = Mixer::new();
        let format = AudioFormat::stereo_s16(48_000);
        let first = open(&mut mixer, 7, 1, format);
        let second = open(&mut mixer, 7, 2, format);
        let mut first_pcm = [0u8; 4];
        let mut second_pcm = [0u8; 4];
        encode16(&[30_000, -30_000], &mut first_pcm);
        encode16(&[10_000, -10_000], &mut second_pcm);
        mixer.write(7, first, &first_pcm).unwrap();
        mixer.write(7, second, &second_pcm).unwrap();
        mixer.lifecycle(7, first, AUDIO_START).unwrap();
        mixer.lifecycle(7, second, AUDIO_START).unwrap();
        mixer.set_volume(7, second, AUDIO_VOLUME_UNITY / 2).unwrap();
        let mut output = [0i16; 2];
        mixer.mix_period(&mut output, 1, 2).unwrap();
        assert_eq!(output, [i16::MAX, i16::MIN]);
    }

    #[test]
    fn owner_release_and_shutdown_wipe_stream_state() {
        let mut mixer = Mixer::new();
        let first = open(&mut mixer, 7, 1, AudioFormat::stereo_s16(48_000));
        let second = open(&mut mixer, 8, 2, AudioFormat::stereo_s16(48_000));
        mixer.write(7, first, &[1; 4]).unwrap();
        mixer.release_owner(7);
        assert_eq!(mixer.active_streams(), 1);
        assert_eq!(mixer.status(7, first), Err(AudioError::InvalidHandle));
        assert!(mixer.status(8, second).is_ok());
        mixer.shutdown();
        assert_eq!(mixer.active_streams(), 0);
        assert!(mixer
            .streams
            .iter()
            .all(|stream| { !stream.active && stream.buffer.iter().all(|byte| *byte == 0) }));
    }
}
