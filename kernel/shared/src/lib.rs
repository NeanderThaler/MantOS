#![no_std]

pub mod audio;
pub use mantos_abi::audio_abi;
pub mod audio_broker;
pub mod block;
pub mod dedicated_volume;
pub mod blocks;
pub mod boot;
pub mod console;
pub mod elf;
pub mod exfat;
pub mod extra_memory;
pub mod fat16;
pub mod file_calls;
pub mod files;
pub mod fat32;
pub mod filesystem;
pub mod font;
pub mod graphics;
pub mod hid;
pub mod hdmi_config;
pub mod hdmi_text;
pub mod input;
pub mod io;
pub mod keyboard_layout;
pub mod kernel_sets;
pub mod kernel_state;
pub mod lfn;
pub mod loader;
pub mod log;
pub mod log_file;
pub mod memory_files;
pub use mantos_abi::message_abi;
pub mod messages;
pub mod modules;
pub mod mounted;
pub mod net;
pub mod net_adapter;
pub use mantos_abi::net_adapter_abi;
pub mod pages;
pub mod partition;
pub mod process;
pub mod program_memory;
pub mod random;
pub mod runtime;
pub mod read_only;
pub mod sched;
pub mod screen;
pub mod sd_flash;
pub mod sd_flash_abi;
pub mod settings;
pub use mantos_abi::sha256;
pub mod switching;
pub mod syscall;
pub mod table;
pub mod terminal;
pub mod terminal_calls;
pub mod text_log;
pub mod thread;
pub use mantos_abi::time;
pub mod usb;
pub mod usb_descriptors;
pub mod usb_model;
pub mod usb_transfers;
pub use mantos_abi::usb_abi;
pub mod usb_storage;
pub mod usb_volume;
pub mod volume;
pub mod wifi;
pub mod wifi_control;
pub use mantos_abi::wifi_driver_abi;
pub use mantos_abi::yaml;

/// A physical-memory range whose start and end addresses are inclusive.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemoryRange {
    start: u64,
    end: u64,
}

impl MemoryRange {
    pub const fn new(start: u64, end: u64) -> Result<Self, MemoryError> {
        Self { start, end }.validate()
    }

    /// Builds an inclusive range from a start address and a byte length.
    pub const fn from_start_len(start: u64, len: u64) -> Result<Self, MemoryError> {
        if len == 0 {
            return Err(MemoryError::InvalidRange);
        }
        let Some(end) = start.checked_add(len - 1) else {
            return Err(MemoryError::Overflow);
        };
        Self::new(start, end)
    }

    pub const fn start(self) -> u64 {
        self.start
    }

    pub const fn end(self) -> u64 {
        self.end
    }

    const fn validate(self) -> Result<Self, MemoryError> {
        if self.end < self.start {
            return Err(MemoryError::InvalidRange);
        }
        if self.end - self.start == u64::MAX {
            return Err(MemoryError::Overflow);
        }
        Ok(self)
    }

    /// Extends the inclusive end by `additional_bytes`, rejecting overflow.
    pub fn checked_add(mut self, additional_bytes: u64) -> Result<Self, MemoryError> {
        self.end = self
            .end
            .checked_add(additional_bytes)
            .ok_or(MemoryError::Overflow)?;
        self.validate()?;
        Ok(self)
    }

    pub const fn len(self) -> u64 {
        self.end - self.start + 1
    }

    pub const fn contains(self, address: u64) -> bool {
        address >= self.start && address <= self.end
    }

    pub const fn overlaps(self, other: Self) -> bool {
        self.start <= other.end && other.start <= self.end
    }
}

/// The firmware-provided physical map. Constructing it validates every range.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BootInfo<'a> {
    usable: &'a [MemoryRange],
    reserved: &'a [MemoryRange],
}

impl<'a> BootInfo<'a> {
    pub fn new(
        usable: &'a [MemoryRange],
        reserved: &'a [MemoryRange],
    ) -> Result<Self, MemoryError> {
        if usable.is_empty() {
            return Err(MemoryError::EmptyUsable);
        }
        validate_ranges(usable)?;
        validate_ranges(reserved)?;
        for usable_range in usable {
            for reserved_range in reserved {
                if usable_range.overlaps(*reserved_range) {
                    return Err(MemoryError::Overlap);
                }
            }
        }
        Ok(Self { usable, reserved })
    }

    pub const fn usable(self) -> &'a [MemoryRange] {
        self.usable
    }

    pub const fn reserved(self) -> &'a [MemoryRange] {
        self.reserved
    }

    pub fn usable_bytes(&self) -> Result<u64, MemoryError> {
        total_len(self.usable)
    }

    pub fn reserved_bytes(&self) -> Result<u64, MemoryError> {
        total_len(self.reserved)
    }
}

fn validate_ranges(ranges: &[MemoryRange]) -> Result<(), MemoryError> {
    for (index, range) in ranges.iter().enumerate() {
        range.validate()?;
        if ranges[..index]
            .iter()
            .any(|previous| previous.overlaps(*range))
        {
            return Err(MemoryError::Overlap);
        }
    }
    Ok(())
}

fn total_len(ranges: &[MemoryRange]) -> Result<u64, MemoryError> {
    let mut total = 0u64;
    for range in ranges {
        total = total
            .checked_add(range.len())
            .ok_or(MemoryError::Overflow)?;
    }
    Ok(total)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryError {
    InvalidRange,
    Overflow,
    Overlap,
    EmptyUsable,
}

/// One wrapping microsecond tick. Callers choose the hardware tick source and rate.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Clock {
    ticks: u32,
}

impl Clock {
    pub const TICK_HZ: u32 = 1_000_000;

    pub const fn new(ticks: u32) -> Self {
        Self { ticks }
    }

    pub const fn get(self) -> u32 {
        self.ticks
    }

    /// Returns elapsed ticks without assuming that the counter has not wrapped.
    pub const fn elapsed_since(self, start: u32) -> u32 {
        self.ticks.wrapping_sub(start)
    }

    /// A deadline is valid for at most half the counter range (about 35.8 minutes).
    pub const fn deadline(self, timeout_ticks: u32) -> Result<u32, ClockError> {
        if timeout_ticks > i32::MAX as u32 {
            return Err(ClockError::TimeoutTooLarge);
        }
        Ok(self.ticks.wrapping_add(timeout_ticks))
    }

    pub const fn expired(self, deadline: u32) -> bool {
        (self.ticks as i32).wrapping_sub(deadline as i32) >= 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClockError {
    TimeoutTooLarge,
}

/// A byte sink for diagnostics; implementations may be serial or another bounded sink.
pub trait Diagnostic {
    type Error;

    /// Writes as many bytes as possible and returns that explicit byte count.
    /// Implementations must return without blocking indefinitely.
    fn write(&mut self, bytes: &[u8]) -> Result<usize, Self::Error>;

    fn write_all(&mut self, mut bytes: &[u8]) -> Result<(), DiagnosticError<Self::Error>> {
        while !bytes.is_empty() {
            match self.write(bytes) {
                Ok(0) => return Err(DiagnosticError::WriteZero),
                Ok(written) if written <= bytes.len() => bytes = &bytes[written..],
                Ok(_) => return Err(DiagnosticError::InvalidCount),
                Err(error) => return Err(DiagnosticError::Device(error)),
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiagnosticError<E> {
    Device(E),
    WriteZero,
    InvalidCount,
}

/// Polled Ethernet operations. The caller owns all buffers for the whole call.
pub trait Ethernet {
    type Error;

    /// Receives one nonempty frame into `buffer`, excluding any FCS supplied by hardware.
    /// Implementations must return without blocking indefinitely.
    fn receive(&mut self, buffer: &mut [u8]) -> Result<Option<usize>, EthernetError<Self::Error>>;

    /// Transmits exactly `frame[..frame_len]`; bytes beyond `frame_len` are ignored.
    fn transmit(
        &mut self,
        frame: &[u8],
        frame_len: usize,
    ) -> Result<(), EthernetError<Self::Error>> {
        if frame_len > frame.len() {
            return Err(EthernetError::BufferTooSmall);
        }
        self.transmit_frame(&frame[..frame_len])
    }

    /// Transmits a validated frame without blocking indefinitely.
    fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), EthernetError<Self::Error>>;

    /// Polls at most `max_polls` times until a frame arrives, expiry, or a device error.
    /// Expiry is checked before each device access, including the first one.
    fn receive_until(
        &mut self,
        buffer: &mut [u8],
        now: impl FnMut() -> u32,
        deadline: u32,
        max_polls: usize,
    ) -> Result<usize, EthernetError<Self::Error>> {
        let mut now = now;
        for _ in 0..max_polls {
            if Clock::new(now()).expired(deadline) {
                return Err(EthernetError::Timeout);
            }
            match self.receive(buffer)? {
                Some(length) if length > 0 && length <= buffer.len() => return Ok(length),
                Some(_) => return Err(EthernetError::InvalidCount),
                None => {}
            }
        }
        Err(EthernetError::Timeout)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EthernetError<E> {
    Device(E),
    BufferTooSmall,
    InvalidCount,
    Timeout,
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn range(start: u64, end: u64) -> MemoryRange {
        MemoryRange { start, end }
    }

    #[test]
    fn memory_ranges_include_both_endpoints() {
        let bytes = range(0x1000, 0x1fff);
        assert_eq!(bytes.len(), 0x1000);
        assert!(bytes.contains(0x1000));
        assert!(bytes.contains(0x1fff));
        assert!(!bytes.contains(0x2000));
        assert!(bytes.overlaps(range(0x1fff, 0x3000)));
        assert!(!bytes.overlaps(range(0x2000, 0x3000)));
    }

    #[test]
    fn malformed_ranges_and_overflow_are_rejected() {
        assert_eq!(MemoryRange::new(2, 1), Err(MemoryError::InvalidRange));
        assert_eq!(range(u64::MAX, u64::MAX).len(), 1);
        assert_eq!(MemoryRange::new(0, u64::MAX), Err(MemoryError::Overflow));
        assert_eq!(
            range(0, 10).checked_add(u64::MAX),
            Err(MemoryError::Overflow)
        );
        assert_eq!(
            range(10, u64::MAX).checked_add(1),
            Err(MemoryError::Overflow)
        );
        assert_eq!(
            range(0, 10).checked_add(u64::MAX - 10),
            Err(MemoryError::Overflow)
        );
    }

    #[test]
    fn boot_info_rejects_malformed_ranges() {
        static REVERSED: &[MemoryRange] = &[range(2, 1)];
        static NONE: &[MemoryRange] = &[];
        assert_eq!(
            BootInfo::new(REVERSED, NONE),
            Err(MemoryError::InvalidRange)
        );

        static FULL: &[MemoryRange] = &[range(0, u64::MAX)];
        assert_eq!(BootInfo::new(FULL, NONE), Err(MemoryError::Overflow));
    }

    #[test]
    fn boot_info_rejects_cross_class_and_internal_overlaps() {
        static USABLE: &[MemoryRange] = &[range(0, 99), range(100, 199)];
        static RESERVED: &[MemoryRange] = &[range(200, 299)];
        assert!(BootInfo::new(USABLE, RESERVED).is_ok());

        static OVERLAP: &[MemoryRange] = &[range(99, 200)];
        assert_eq!(BootInfo::new(USABLE, OVERLAP), Err(MemoryError::Overlap));

        static INTERNAL: &[MemoryRange] = &[range(0, 150), range(100, 199)];
        static RESERVED2: &[MemoryRange] = &[range(300, 399)];
        assert_eq!(
            BootInfo::new(INTERNAL, RESERVED2),
            Err(MemoryError::Overlap)
        );

        static RESERVED_INTERNAL: &[MemoryRange] = &[range(200, 350), range(300, 399)];
        static USABLE2: &[MemoryRange] = &[range(0, 99)];
        assert_eq!(
            BootInfo::new(USABLE2, RESERVED_INTERNAL),
            Err(MemoryError::Overlap)
        );
    }

    #[test]
    fn boot_info_borrows_checked_stack_storage_and_rejects_empty_usable_lists() {
        let usable = [MemoryRange::from_start_len(0x1000, 0x100).unwrap()];
        let reserved = [];
        let info = BootInfo::new(&usable, &reserved).unwrap();
        assert_eq!(info.usable(), &usable);
        assert_eq!(info.usable_bytes(), Ok(0x100));
        assert_eq!(BootInfo::new(&[], &reserved), Err(MemoryError::EmptyUsable));
    }

    #[test]
    fn start_length_construction_checks_empty_and_overflowing_ranges() {
        assert_eq!(
            MemoryRange::from_start_len(10, 0),
            Err(MemoryError::InvalidRange)
        );
        assert_eq!(
            MemoryRange::from_start_len(u64::MAX, 2),
            Err(MemoryError::Overflow)
        );
        assert_eq!(
            MemoryRange::from_start_len(u64::MAX, 1),
            Ok(MemoryRange {
                start: u64::MAX,
                end: u64::MAX
            })
        );
    }

    #[test]
    fn boot_info_checks_totals() {
        static USABLE: &[MemoryRange] = &[range(0, 99), range(100, 199)];
        static RESERVED: &[MemoryRange] = &[range(200, 299)];
        let info = BootInfo::new(USABLE, RESERVED).unwrap();
        assert_eq!(info.usable_bytes(), Ok(200));
        assert_eq!(info.reserved_bytes(), Ok(100));

        static HUGE: &[MemoryRange] = &[range(0, u64::MAX - 1), range(u64::MAX, u64::MAX)];
        static NONE: &[MemoryRange] = &[];
        let info = BootInfo::new(HUGE, NONE).unwrap();
        assert_eq!(info.usable_bytes(), Err(MemoryError::Overflow));
    }

    #[test]
    fn clock_deadlines_survive_wraparound() {
        let start = Clock::new(u32::MAX - 9);
        let deadline = start.deadline(20).unwrap();
        assert_eq!(deadline, 10);
        assert!(!Clock::new(5).expired(deadline));
        assert!(Clock::new(10).expired(deadline));
        assert_eq!(Clock::new(5).elapsed_since(start.get()), 15);
        assert_eq!(start.deadline(1 << 31), Err(ClockError::TimeoutTooLarge));
    }

    #[derive(Default)]
    struct Sink {
        limit: usize,
        bytes: [u8; 32],
        len: usize,
    }

    impl Diagnostic for Sink {
        type Error = ();

        fn write(&mut self, bytes: &[u8]) -> Result<usize, Self::Error> {
            let count = self.limit.min(bytes.len());
            self.bytes[self.len..self.len + count].copy_from_slice(&bytes[..count]);
            self.len += count;
            Ok(count)
        }
    }

    #[test]
    fn diagnostics_handle_partial_and_invalid_writes() {
        let mut sink = Sink {
            limit: 2,
            ..Sink::default()
        };
        sink.write_all(b"abcde").unwrap();
        assert_eq!(&sink.bytes[..sink.len], b"abcde");

        let mut zero = Sink::default();
        assert_eq!(zero.write_all(b"x"), Err(DiagnosticError::WriteZero));

        struct Bad;
        impl Diagnostic for Bad {
            type Error = ();
            fn write(&mut self, bytes: &[u8]) -> Result<usize, Self::Error> {
                Ok(bytes.len() + 1)
            }
        }
        assert_eq!(Bad.write_all(b"x"), Err(DiagnosticError::InvalidCount));
    }

    struct Nic {
        frame: Option<[u8; 4]>,
        len: usize,
        capacity: usize,
        polls: usize,
    }

    impl Ethernet for Nic {
        type Error = ();

        fn receive(&mut self, buffer: &mut [u8]) -> Result<Option<usize>, EthernetError<()>> {
            self.polls += 1;
            let Some(frame) = self.frame else {
                return Ok(None);
            };
            if buffer.len() < self.capacity {
                return Err(EthernetError::BufferTooSmall);
            }
            let copy_len = self.len.min(frame.len()).min(buffer.len());
            buffer[..copy_len].copy_from_slice(&frame[..copy_len]);
            self.frame = None;
            Ok(Some(self.len))
        }

        fn transmit_frame(&mut self, _frame: &[u8]) -> Result<(), EthernetError<()>> {
            Ok(())
        }
    }

    #[test]
    fn ethernet_distinguishes_absence_errors_and_deadlines() {
        let mut nic = Nic {
            frame: None,
            len: 0,
            capacity: 4,
            polls: 0,
        };
        let mut ticks = 0;
        let deadline = Clock::new(0).deadline(3).unwrap();
        let result = nic.receive_until(
            &mut [0; 4],
            || {
                ticks += 1;
                ticks
            },
            deadline,
            4,
        );
        assert_eq!(result, Err(EthernetError::Timeout));
        assert_eq!(ticks, 3);
        assert_eq!(nic.polls, 2);

        let mut nic = Nic {
            frame: Some(*b"test"),
            len: 4,
            capacity: 4,
            polls: 0,
        };
        let mut buffer = [0; 4];
        assert_eq!(nic.receive(&mut buffer), Ok(Some(4)));
        assert_eq!(&buffer, b"test");
        assert_eq!(nic.frame, None);

        let mut nic = Nic {
            frame: Some(*b"test"),
            len: 4,
            capacity: 5,
            polls: 0,
        };
        assert_eq!(nic.receive(&mut [0; 4]), Err(EthernetError::BufferTooSmall));
    }

    #[test]
    fn receive_until_has_a_finite_nonblocking_poll_budget() {
        let mut nic = Nic {
            frame: None,
            len: 0,
            capacity: 4,
            polls: 0,
        };
        assert_eq!(
            nic.receive_until(&mut [0; 4], || 0, 10, 3),
            Err(EthernetError::Timeout)
        );
        assert_eq!(nic.polls, 3);

        let mut nic = Nic {
            frame: None,
            len: 0,
            capacity: 4,
            polls: 0,
        };
        assert_eq!(
            nic.receive_until(&mut [0; 4], || 0, 10, 0),
            Err(EthernetError::Timeout)
        );
        assert_eq!(nic.polls, 0);
    }

    #[test]
    fn receive_until_checks_expiry_before_device_access() {
        let mut nic = Nic {
            frame: Some(*b"test"),
            len: 4,
            capacity: 4,
            polls: 0,
        };
        assert_eq!(
            nic.receive_until(&mut [0; 4], || 10, 10, 1),
            Err(EthernetError::Timeout)
        );
        assert_eq!(nic.polls, 0);
        assert!(nic.frame.is_some());
    }

    #[test]
    fn receive_rejects_invalid_and_empty_frame_lengths() {
        let mut invalid = Nic {
            frame: Some(*b"test"),
            len: 5,
            capacity: 4,
            polls: 0,
        };
        assert_eq!(
            invalid.receive_until(&mut [0; 4], || 0, 10, 1),
            Err(EthernetError::InvalidCount)
        );

        let mut empty = Nic {
            frame: Some(*b"test"),
            len: 0,
            capacity: 4,
            polls: 0,
        };
        assert_eq!(
            empty.receive_until(&mut [0; 4], || 0, 10, 1),
            Err(EthernetError::InvalidCount)
        );
    }

    #[test]
    fn transmit_rejects_lengths_outside_the_buffer() {
        struct Short;
        impl Ethernet for Short {
            type Error = ();
            fn receive(&mut self, _buffer: &mut [u8]) -> Result<Option<usize>, EthernetError<()>> {
                Ok(None)
            }
            fn transmit_frame(&mut self, _frame: &[u8]) -> Result<(), EthernetError<()>> {
                Ok(())
            }
        }
        assert_eq!(
            Short.transmit(&[0; 2], 3),
            Err(EthernetError::BufferTooSmall)
        );
    }
}
