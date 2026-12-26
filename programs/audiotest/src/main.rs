#![no_std]
#![no_main]

use core::panic::PanicInfo;
use mantos_sdk as sdk;
use sdk::audio;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::write_str("audio panic\n");
    sdk::exit(1);
}

fn main() -> u64 {
    let format = audio::AudioFormat::stereo_s16(48_000);
    let handle = match audio::open(&format) {
        Ok(handle) => handle,
        Err(error) => return fail("open", error),
    };
    if let Err(error) = audio::start(handle) {
        let _ = audio::close(handle);
        return fail("start", error);
    }
    let mut pcm = [0u8; 4096];
    let mut written = 0usize;
    while written < 48_000 {
        let frames = (48_000 - written).min(1024);
        for frame in 0..frames {
            let sample = if ((written + frame) / 55) % 2 == 0 { 6000i16 } else { -6000i16 };
            let offset = frame * 4;
            pcm[offset..offset + 2].copy_from_slice(&sample.to_le_bytes());
            pcm[offset + 2..offset + 4].copy_from_slice(&sample.to_le_bytes());
        }
        match audio::write(handle, &pcm[..frames * 4], frames as u64) {
            Ok(count) => written += count as usize,
            Err(audio::AudioError::Busy) => {
                sdk::wait_event_kind(2, 0);
            }
            Err(error) => {
                let _ = audio::close(handle);
                return fail("write", error);
            }
        }
    }
    if let Err(error) = audio::drain(handle) {
        let _ = audio::close(handle);
        return fail("drain", error);
    }
    let mut elapsed = 0;
    loop {
        match audio::status(handle) {
            Ok(state) if state.state == audio::AUDIO_STATE_READY => break,
            Ok(_) if elapsed < 600 => {
                elapsed += 1;
                sdk::wait_event_kind(1, 0);
            }
            Ok(_) => {
                let _ = audio::close(handle);
                sdk::write_str("audio timeout\n");
                return 1;
            }
            Err(error) => {
                let _ = audio::close(handle);
                return fail("status", error);
            }
        }
    }
    if let Err(error) = audio::close(handle) {
        return fail("close", error);
    }
    sdk::write_str("audio-ok frames=48000\n");
    0
}

fn fail(operation: &str, error: audio::AudioError) -> u64 {
    sdk::write_str(operation);
    sdk::write_str(": audio error ");
    let code = error.code();
    if code < 0 {
        sdk::write_str("-");
    }
    let mut digits = [0u8; 20];
    let mut value = code.unsigned_abs();
    let mut length = 0;
    loop {
        digits[length] = b'0' + (value % 10) as u8;
        length += 1;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    while length != 0 {
        length -= 1;
        let _ = sdk::write_bytes(&digits[length..length + 1]);
    }
    sdk::write_str("\n");
    1
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    main()
}
