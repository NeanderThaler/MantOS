#![no_std]
#![cfg_attr(not(any(test, not(target_os = "none"))), no_main)]

#[cfg(any(test, not(target_os = "none")))]
extern crate std;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    sdk::write_str("audio-tone panic\n");
    sdk::exit(1)
}

use mantos_sdk as sdk;
use sdk::audio::{AudioError, AudioFormat};

const SAMPLE_RATE: u64 = 48_000;
const FREQUENCY: u64 = 440;
const TABLE_LEN: u64 = 64;
const PHASE_STEP: u64 = FREQUENCY * TABLE_LEN;
const PHASE_MODULUS: u64 = SAMPLE_RATE * TABLE_LEN;
const PERIOD_FRAMES: usize = 480;
const TOTAL_FRAMES: u64 = SAMPLE_RATE * 3;
const AMPLITUDE: i16 = 2_048;
const VOLUME: u64 = sdk::audio::AUDIO_VOLUME_UNITY / 4;
const MAX_WRITE_RETRIES: usize = 200;
const MAX_DRAIN_POLLS: usize = 300;

// One sine cycle at 64 phase steps for 440 Hz at a 48 kHz sample rate.
const SINE: [i16; 64] = [
    0, 3212, 6393, 9512, 12539, 15446, 18204, 20787, 23170, 25329, 27245, 28898, 30273, 31356,
    32137, 32609, 32767, 32609, 32137, 31356, 30273, 28898, 27245, 25329, 23170, 20787, 18204,
    15446, 12539, 9512, 6393, 3212, 0, -3212, -6393, -9512, -12539, -15446, -18204, -20787, -23170,
    -25329, -27245, -28898, -30273, -31356, -32137, -32609, -32767, -32609, -32137, -31356, -30273,
    -28898, -27245, -25329, -23170, -20787, -18204, -15446, -12539, -9512, -6393, -3212,
];

fn next_phase(phase: u64) -> u64 {
    (phase + PHASE_STEP) % PHASE_MODULUS
}

fn advance_phase(mut phase: u64, frames: usize) -> u64 {
    for _ in 0..frames {
        phase = next_phase(phase);
    }
    phase
}

fn next_sample(phase: &mut u64) -> i16 {
    let index = ((*phase / SAMPLE_RATE) % TABLE_LEN) as usize;
    *phase = next_phase(*phase);
    let sample = i32::from(SINE[index]) * i32::from(AMPLITUDE) / i32::from(i16::MAX);
    sample as i16
}

/// Fills signed little-endian stereo frames without allocating memory.
fn fill_pcm(output: &mut [u8], phase: &mut u64) -> Result<(), AudioError> {
    if output.len() % 4 != 0 {
        return Err(AudioError::InvalidBuffer);
    }
    *phase %= PHASE_MODULUS;
    for frame in output.chunks_exact_mut(4) {
        let sample = next_sample(phase).to_le_bytes();
        frame[0] = sample[0];
        frame[1] = sample[1];
        frame[2] = sample[0];
        frame[3] = sample[1];
    }
    Ok(())
}

fn advice(error: AudioError) -> &'static str {
    match error {
        AudioError::InvalidArgument => "check the audio request",
        AudioError::InvalidBuffer => "check the PCM buffer length and frame alignment",
        AudioError::UnsupportedFormat => "use 48000 Hz stereo signed 16-bit PCM",
        AudioError::InvalidHandle => "reopen the audio stream",
        AudioError::Busy => "wait for the audio device and retry",
        AudioError::DeviceUnavailable => "check that an audio backend is available",
        AudioError::InvalidState => "check the audio stream state and retry",
        AudioError::NoMemory => "free audio buffers and retry",
    }
}

struct Console;

impl core::fmt::Write for Console {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        sdk::write_str(text);
        Ok(())
    }
}

fn report(operation: &str, error: AudioError) {
    let mut console = Console;
    let _ = core::fmt::write(
        &mut console,
        format_args!(
            "audio-tone: {operation} failed: {error:?} ({})\n",
            error.code()
        ),
    );
    let _ = core::fmt::write(
        &mut console,
        format_args!("audio-tone: {}\n", advice(error)),
    );
}

fn play(handle: u64, pcm: &mut [u8; PERIOD_FRAMES * 4]) -> Result<(), AudioError> {
    let mut phase = 0u64;
    let mut written = 0u64;
    while written < TOTAL_FRAMES {
        let requested = (TOTAL_FRAMES - written).min(PERIOD_FRAMES as u64) as usize;
        let mut accepted = 0usize;
        let mut retries = 0usize;
        while accepted < requested {
            let remaining = requested - accepted;
            let buffer_phase = phase;
            let mut generated_phase = phase;
            fill_pcm(&mut pcm[..remaining * 4], &mut generated_phase)?;
            match sdk::audio::write(handle, &pcm[..remaining * 4], remaining as u64) {
                Ok(count) if count != 0 => {
                    phase = advance_phase(buffer_phase, count as usize);
                    accepted += count as usize;
                    retries = 0;
                }
                Ok(_) => {}
                Err(AudioError::Busy) => {}
                Err(error) => return Err(error),
            }
            if accepted == requested {
                break;
            }
            retries += 1;
            if retries == MAX_WRITE_RETRIES {
                return Err(AudioError::Busy);
            }
            sdk::wait_event(1);
        }
        written += accepted as u64;
    }
    Ok(())
}

fn drain(handle: u64) -> Result<(), AudioError> {
    sdk::audio::drain(handle)?;
    for _ in 0..MAX_DRAIN_POLLS {
        let state = sdk::audio::status(handle)?;
        if state.state == sdk::audio::AUDIO_STATE_ERROR {
            return Err(
                AudioError::from_code(state.error as i64).unwrap_or(AudioError::DeviceUnavailable)
            );
        }
        if state.state != sdk::audio::AUDIO_STATE_DRAINING {
            return Ok(());
        }
        sdk::wait_event(1);
    }
    Err(AudioError::Busy)
}

fn run() -> u64 {
    let format = AudioFormat::stereo_s16(SAMPLE_RATE);
    if let Err(error) = format.validate() {
        report("format", error);
        return 1;
    }
    sdk::write_str("audio-tone: 440 Hz, low volume, 3 seconds\n");
    let handle = match sdk::audio::open(&format) {
        Ok(handle) => handle,
        Err(error) => {
            report("open", error);
            return 1;
        }
    };
    if let Err(error) = sdk::audio::set_volume(handle, VOLUME) {
        let _ = sdk::audio::close(handle);
        report("volume", error);
        return 1;
    }
    if let Err(error) = sdk::audio::start(handle) {
        let _ = sdk::audio::close(handle);
        report("start", error);
        return 1;
    }

    let mut pcm = [0u8; PERIOD_FRAMES * 4];
    if let Err(error) = play(handle, &mut pcm) {
        let _ = sdk::audio::stop(handle);
        let _ = sdk::audio::close(handle);
        report("write", error);
        return 1;
    }
    if let Err(error) = drain(handle) {
        let _ = sdk::audio::stop(handle);
        let _ = sdk::audio::close(handle);
        report("drain", error);
        return 1;
    }
    if let Err(error) = sdk::audio::close(handle) {
        report("close", error);
        return 1;
    }
    sdk::write_str("audio-tone: done\n");
    0
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    run()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn left(frame: &[u8]) -> i16 {
        i16::from_le_bytes([frame[0], frame[1]])
    }

    #[test]
    fn rejects_a_partial_frame_without_advancing_phase() {
        let mut output = [0u8; 2];
        let mut phase = 123u64;
        assert_eq!(
            fill_pcm(&mut output, &mut phase),
            Err(AudioError::InvalidBuffer)
        );
        assert_eq!(phase, 123);
    }

    #[test]
    fn generated_pcm_is_stereo_bounded_and_not_silent() {
        let mut output = [0u8; PERIOD_FRAMES * 4];
        let mut phase = 0u64;
        fill_pcm(&mut output, &mut phase).unwrap();
        let mut nonzero = false;
        for frame in output.chunks_exact(4) {
            let sample = left(frame);
            assert_eq!(sample, i16::from_le_bytes([frame[2], frame[3]]));
            assert!(i32::from(sample).abs() <= i32::from(AMPLITUDE));
            nonzero |= sample != 0;
        }
        assert!(nonzero);
        assert_ne!(phase, 0);
    }

    #[test]
    fn partial_writes_advance_only_accepted_frames() {
        let partial = advance_phase(0, 120);
        assert_eq!(advance_phase(partial, 360), advance_phase(0, 480));
    }

    #[test]
    fn tone_repeats_after_eleven_cycles() {
        let mut first = [0u8; 1200 * 4];
        let mut second = [0u8; 1200 * 4];
        let mut phase = 0u64;
        fill_pcm(&mut first, &mut phase).unwrap();
        assert_eq!(phase, 0);
        fill_pcm(&mut second, &mut phase).unwrap();
        assert_eq!(first, second);
    }
}
