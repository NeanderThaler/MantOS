use mantos_core::audio::{self, AudioBackend};
use mantos_core::audio_abi::{
    AudioError, AudioFormat, AudioStreamState, AUDIO_STATE_DRAINING, AUDIO_STATE_RUNNING,
};

use crate::drivers::{pci, port, serial};
use crate::process::Pc;

const GLOBAL_CONTROL: u16 = 0x2c;
const GLOBAL_STATUS: u16 = 0x30;
const OUTPUT: u16 = 0x10;
const BUFFER_DESCRIPTOR_BAR: u16 = 0;
const LAST_INDEX: u16 = 5;
const STATUS: u16 = 6;
const CONTROL: u16 = 11;

const CONTROL_RUN: u8 = 1;
const CONTROL_RESET: u8 = 2;
const STATUS_BUFFER_COMPLETE: u16 = 8;
const STATUS_LAST_VALID: u16 = 4;
const DESCRIPTOR_INTERRUPT: u32 = 1 << 31;

const MIXER_RESET: u16 = 0x00;
const MIXER_MASTER_VOLUME: u16 = 0x02;
const MIXER_PCM_VOLUME: u16 = 0x18;
const MIXER_EXTENDED_ID: u16 = 0x28;
const MIXER_EXTENDED_CONTROL: u16 = 0x2a;
const MIXER_FRONT_DAC_RATE: u16 = 0x2c;
const MIXER_VENDOR_ID1: u16 = 0x7c;
const MIXER_VENDOR_ID2: u16 = 0x7e;
const EXTENDED_VARIABLE_RATE: u16 = 1;

const PERIOD_FRAMES: usize = 1024;
const PERIOD_BYTES: usize = PERIOD_FRAMES * 4;
const PERIODS: usize = 1;
const BUFFER_BYTES: usize = PERIOD_BYTES * PERIODS;
const MAX_STREAMS: usize = 8;

#[repr(C)]
#[derive(Clone, Copy)]
struct BufferDescriptor {
    address: u32,
    length_and_flags: u32,
}

impl BufferDescriptor {
    const EMPTY: Self = Self { address: 0, length_and_flags: 0 };
}

#[derive(Clone, Copy)]
struct Playback {
    handle: u64,
    active: bool,
    stream: AudioStreamState,
    position: usize,
}

impl Playback {
    const EMPTY: Self = Self {
        handle: 0,
        active: false,
        stream: AudioStreamState::EMPTY,
        position: 0,
    };
}

struct Backend {
    initialized: bool,
    mixer: u16,
    bus_master: u16,
    buffers: *mut u8,
    descriptor_physical: u64,
    playing: bool,
    playback: [Playback; MAX_STREAMS],
}

#[repr(align(4096))]
struct DmaBuffer([u8; 4096]);

static mut DMA_DESCRIPTORS: [BufferDescriptor; PERIODS] = [BufferDescriptor::EMPTY; PERIODS];
static mut DMA_BUFFER: DmaBuffer = DmaBuffer([0; 4096]);

static mut BACKEND: Backend = Backend {
    initialized: false,
    mixer: 0,
    bus_master: 0,
    buffers: core::ptr::null_mut(),
    descriptor_physical: 0,
    playing: false,
    playback: [Playback::EMPTY; MAX_STREAMS],
};

fn backend() -> &'static mut Backend {
    unsafe { &mut *core::ptr::addr_of_mut!(BACKEND) }
}

fn mixer_read(register: u16) -> u16 {
    port::inw(backend().mixer + register)
}

fn mixer_write(register: u16, value: u16) {
    port::outw(backend().mixer + register, value)
}

fn read16(register: u16) -> u16 {
    port::inw(backend().bus_master + register)
}

fn write8(register: u16, value: u8) {
    port::outb(backend().bus_master + register, value)
}

fn write16(register: u16, value: u16) {
    port::outw(backend().bus_master + register, value)
}

fn write32(register: u16, value: u32) {
    port::outl(backend().bus_master + register, value)
}

fn period(index: usize) -> *mut u8 {
    unsafe { backend().buffers.add(index * PERIOD_BYTES) }
}

fn format_supported(format: AudioFormat) -> bool {
    format.sample_rate == 48_000
        && format.channels == 2
        && format.bits_per_sample == 16
        && format.channel_order == 0x10
}

fn stop_playback(playback: &mut Playback) {
    *playback = Playback::EMPTY;
}

fn stop_dma() {
    let bus_master = backend().bus_master;
    port::outb(bus_master + OUTPUT + CONTROL, CONTROL_RESET);
    write16(OUTPUT + STATUS, STATUS_BUFFER_COMPLETE | STATUS_LAST_VALID);
    backend().playing = false;
}

fn free_resources() {
    stop_dma();
    backend().playback = [Playback::EMPTY; MAX_STREAMS];
    backend().initialized = false;
}

fn initialize_mixer() {
    mixer_write(MIXER_RESET, 0);
    mixer_write(MIXER_MASTER_VOLUME, 0x0808);
    mixer_write(MIXER_PCM_VOLUME, 0x0808);
    mixer_write(MIXER_EXTENDED_CONTROL, EXTENDED_VARIABLE_RATE);
    mixer_write(MIXER_FRONT_DAC_RATE, 48_000);
    let _ = mixer_read(MIXER_EXTENDED_ID);
    let _ = mixer_read(MIXER_VENDOR_ID1);
    let _ = mixer_read(MIXER_VENDOR_ID2);
    let bus_master = backend().bus_master;
    port::outl(bus_master + GLOBAL_CONTROL, 0);
    port::outl(bus_master + GLOBAL_STATUS, 0);
}

pub fn init() -> bool {
    if backend().initialized {
        return true;
    }
    let Some(device) = pci::find_class(0x0401_00) else {
        serial::write_str("audio: AC97 not found\n");
        return false;
    };
    serial::write_str("audio: AC97 PCI found\n");
    let mixer = (device.bar0 & !0x3) as u16;
    let bus_master = (pci::read32(device.bus, device.slot, device.function, 0x14) & !0x3) as u16;
    if mixer == 0 || bus_master == 0 {
        serial::write_str("audio: AC97 I/O BAR missing\n");
        return false;
    }
    serial::write_str("audio: AC97 I/O BARs found\n");
    let descriptors = core::ptr::addr_of_mut!(DMA_DESCRIPTORS).cast::<BufferDescriptor>();
    let buffers = unsafe { core::ptr::addr_of_mut!(DMA_BUFFER.0).cast::<u8>() };
    unsafe {
        core::ptr::write_bytes(descriptors, 0, PERIODS);
        core::ptr::write_bytes(buffers, 0, BUFFER_BYTES);
    }
    let descriptor_physical = core::ptr::addr_of!(DMA_DESCRIPTORS) as u64;
    let buffer_physical = unsafe { core::ptr::addr_of!(DMA_BUFFER.0) as u64 };
    for index in 0..PERIODS {
        unsafe {
            descriptors.add(index).write(BufferDescriptor {
                address: (buffer_physical + (index * PERIOD_BYTES) as u64) as u32,
                // AC97 expects the low 16 bits to contain a length in 16-bit words.
                length_and_flags: DESCRIPTOR_INTERRUPT | (PERIOD_BYTES / 2) as u32,
            });
        }
    }
    pci::write16(
        device.bus,
        device.slot,
        device.function,
        0x04,
        device.command | 0x0005,
    );
    *backend() = Backend {
        initialized: true,
        mixer,
        bus_master,
        buffers,
        descriptor_physical,
        playing: false,
        playback: [Playback::EMPTY; MAX_STREAMS],
    };
    initialize_mixer();
    let result = audio::register_backend::<Pc>(backend());
    if result.is_err() {
        serial::write_str("audio: backend registration failed\n");
        free_resources();
        return false;
    }
    serial::write_str("audio: AC97 backend ready\n");
    true
}

impl Backend {
    fn fill_period(&mut self, index: usize) {
        let mut output = [0u8; PERIOD_BYTES];
        let Some(playback) = self.playback.iter_mut().find(|playback| {
            playback.active
                && matches!(
                    playback.stream.state,
                    AUDIO_STATE_RUNNING | AUDIO_STATE_DRAINING
                )
        }) else {
            output.fill(0);
            unsafe { core::ptr::copy_nonoverlapping(output.as_ptr(), period(index), PERIOD_BYTES) };
            return;
        };
        let consumed = audio::consume::<Pc>(playback.handle, &mut output).unwrap_or(0);
        if playback.stream.volume != mantos_core::audio_abi::AUDIO_VOLUME_UNITY {
            for sample in output.chunks_exact_mut(2) {
                let value = i16::from_le_bytes([sample[0], sample[1]]);
                let scaled = (i32::from(value) * playback.stream.volume as i32
                    / mantos_core::audio_abi::AUDIO_VOLUME_UNITY as i32) as i16;
                sample.copy_from_slice(&scaled.to_le_bytes());
            }
        }
        playback.position += consumed as usize;
        unsafe { core::ptr::copy_nonoverlapping(output.as_ptr(), period(index), PERIOD_BYTES) };
    }

    fn start_dma(&mut self) {
        write32(OUTPUT + BUFFER_DESCRIPTOR_BAR, self.descriptor_physical as u32);
        write8(OUTPUT + LAST_INDEX, (PERIODS - 1) as u8);
        write16(OUTPUT + STATUS, STATUS_BUFFER_COMPLETE | STATUS_LAST_VALID);
        write8(OUTPUT + CONTROL, CONTROL_RUN);
        self.playing = true;
    }
}

impl AudioBackend for Backend {
    fn supports_format(&self, format: AudioFormat) -> bool {
        format_supported(format)
    }

    fn poll(&mut self, streams: &[AudioStreamState]) -> Result<(), AudioError> {
        for stream in streams {
            let running = matches!(stream.state, AUDIO_STATE_RUNNING | AUDIO_STATE_DRAINING);
            if let Some(playback) = self
                .playback
                .iter_mut()
                .find(|playback| playback.active && playback.handle == stream.handle)
            {
                if running {
                    playback.stream = *stream;
                } else {
                    stop_playback(playback);
                }
            } else if running {
                if let Some(playback) = self.playback.iter_mut().find(|playback| !playback.active) {
                    *playback = Playback {
                        handle: stream.handle,
                        active: true,
                        stream: *stream,
                        position: 0,
                    };
                }
            }
        }
        for playback in &mut self.playback {
            if playback.active
                && !streams.iter().any(|stream| stream.handle == playback.handle)
            {
                stop_playback(playback);
            }
        }
        let active = self.playback.iter().any(|playback| {
            playback.active
                && matches!(
                    playback.stream.state,
                    AUDIO_STATE_RUNNING | AUDIO_STATE_DRAINING
                )
        });
        if !active {
            if self.playing {
                for index in 0..PERIODS {
                    unsafe { core::ptr::write_bytes(period(index), 0, PERIOD_BYTES) };
                }
            }
            return Ok(());
        }
        if !self.playing {
            for index in 0..PERIODS {
                self.fill_period(index);
            }
            self.start_dma();
            return Ok(());
        }
        let status = read16(OUTPUT + STATUS);
        if status & (STATUS_BUFFER_COMPLETE | STATUS_LAST_VALID) == 0 {
            return Ok(());
        }
        write16(OUTPUT + STATUS, STATUS_BUFFER_COMPLETE | STATUS_LAST_VALID);
        if PERIODS == 1 {
            stop_dma();
        }
        let completed = 0;
        self.fill_period(completed);
        self.start_dma();
        Ok(())
    }
}

/// Starts the fixed-format AC97 backend and its kernel polling thread.
pub fn start() {
    if !init() {
        return;
    }
    crate::sched::spawn(audio_thread);
}

extern "C" fn audio_thread() {
    loop {
        let result = audio::poll::<Pc>();
        if result.is_err() {
            serial::write_str("audio poll error\n");
        }
        crate::sched::wait_event_kind(1, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_qemu_stereo_format_is_accepted() {
        assert!(format_supported(AudioFormat::stereo_s16(48_000)));
        assert!(!format_supported(AudioFormat::mono_s16(48_000)));
        let mut format = AudioFormat::stereo_s16(48_000);
        format.bits_per_sample = 24;
        assert!(!format_supported(format));
    }

    #[test]
    fn descriptor_has_the_ac97_layout() {
        assert_eq!(PERIODS, 1);
        assert_eq!(BUFFER_BYTES, PERIOD_BYTES);
        assert_eq!(core::mem::size_of::<BufferDescriptor>(), 8);
        assert_eq!(core::mem::align_of::<BufferDescriptor>(), 4);
    }
}
