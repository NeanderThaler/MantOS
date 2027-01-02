//! Bounded, allocation-free text diagnostics for the USB thread.

use core::fmt::{self, Write};
use core::ptr::addr_of_mut;

pub const CAPACITY: usize = 4096;
const LINE_CAPACITY: usize = 192;

pub const fn speed_code(speed: crate::usb::Speed) -> u8 {
    match speed {
        crate::usb::Speed::Low => 1,
        crate::usb::Speed::Full => 2,
        crate::usb::Speed::High => 3,
    }
}

pub struct Log {
    bytes: [u8; CAPACITY],
    len: usize,
    dirty: bool,
    pub nak: u32,
    pub nyet: u32,
    pub errors: u32,
    keyboard_reported: bool,
    #[cfg(all(feature = "usb-diagnosis", target_arch = "arm"))]
    pending: Option<Line>,
}

impl Log {
    pub const fn new() -> Self {
        Self {
            bytes: [0; CAPACITY],
            len: 0,
            dirty: false,
            nak: 0,
            nyet: 0,
            errors: 0,
            keyboard_reported: false,
            #[cfg(all(feature = "usb-diagnosis", target_arch = "arm"))]
            pending: None,
        }
    }

    pub fn text(&self) -> &[u8] {
        &self.bytes[..self.len]
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn clear_dirty(&mut self) {
        self.dirty = false;
    }

    fn append(&mut self, line: &[u8]) {
        if line.len() + 1 > CAPACITY {
            return;
        }
        let needed = line.len() + 1;
        if self.len + needed > CAPACITY {
            let remove = self.len + needed - CAPACITY;
            let first = self.bytes[..self.len]
                .iter()
                .position(|byte| *byte == b'\n')
                .map(|index| index + 1)
                .unwrap_or(0);
            let drop = first.max(remove).min(self.len);
            self.bytes.copy_within(drop..self.len, 0);
            self.len -= drop;
        }
        if self.len + needed > CAPACITY {
            return;
        }
        self.bytes[self.len..self.len + line.len()].copy_from_slice(line);
        self.len += line.len();
        self.bytes[self.len] = b'\n';
        self.len += 1;
        self.dirty = true;
    }

    pub fn event(&mut self, time_ms: u64, arguments: fmt::Arguments) {
        let mut line = Line::new();
        let _ = write!(line, "{time_ms}: ");
        let _ = line.write_fmt(arguments);
        self.append(line.as_bytes());
        #[cfg(all(feature = "usb-diagnosis", target_arch = "arm"))]
        {
            self.pending = Some(line);
        }
    }

    pub fn port(&mut self, time_ms: u64, port: u8, status: u16, changes: u16) {
        self.event(
            time_ms,
            format_args!("port {port} status={status:04x} changes={changes:04x}"),
        );
    }

    pub fn device(
        &mut self,
        time_ms: u64,
        port: u8,
        vendor: u16,
        product: u16,
        class: u8,
        speed: u8,
        address: u8,
    ) {
        self.event(
            time_ms,
            format_args!(
                "device p{port} {vendor:04x}:{product:04x} class={class:02x} speed={speed} address={address}"
            ),
        );
    }

    pub fn failure(
        &mut self,
        time_ms: u64,
        step: &str,
        setup: [u8; 8],
        hcint: u32,
        hctsiz: u32,
        hcsplt: u32,
        hprt: u32,
        error: u32,
    ) {
        let mut setup_text = [0u8; 16];
        for (index, byte) in setup.iter().enumerate() {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            setup_text[index * 2] = HEX[(byte >> 4) as usize];
            setup_text[index * 2 + 1] = HEX[(byte & 15) as usize];
        }
        self.event(
            time_ms,
            format_args!(
                "fail {step} setup={} hcint={hcint:08x} hctsiz={hctsiz:08x} hcsplt={hcsplt:08x} hprt={hprt:08x} error={error}",
                core::str::from_utf8(&setup_text).unwrap_or("????????????????")
            ),
        );
        self.errors = self.errors.saturating_add(1);
    }

    pub fn restart(&mut self, time_ms: u64, reason: &str) {
        self.event(time_ms, format_args!("restart {reason}"));
    }

    pub fn keyboard(&mut self, time_ms: u64, report: &[u8]) {
        if self.keyboard_reported {
            return;
        }
        self.keyboard_reported = true;
        let mut text = [0u8; 64];
        for (index, byte) in report.iter().take(16).enumerate() {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            text[index * 2] = HEX[(byte >> 4) as usize];
            text[index * 2 + 1] = HEX[(byte & 15) as usize];
        }
        let count = report.len().min(16) * 2;
        self.event(
            time_ms,
            format_args!(
                "keyboard report={}",
                core::str::from_utf8(&text[..count]).unwrap_or("?")
            ),
        );
    }

    /// Copies the record and appends counters without adding another event.
    pub fn render(&self, output: &mut [u8]) -> usize {
        let mut used = self.len.min(output.len());
        output[..used].copy_from_slice(&self.text()[..used]);
        let mut line = Line::new();
        let _ = write!(
            line,
            "counts nak={} nyet={} errors={}",
            self.nak, self.nyet, self.errors
        );
        let bytes = line.as_bytes();
        if used + bytes.len() + 1 > output.len() {
            let remove = used + bytes.len() + 1 - output.len();
            let first = output[..used]
                .iter()
                .position(|byte| *byte == b'\n')
                .map(|index| index + 1)
                .unwrap_or(0);
            let drop = first.max(remove).min(used);
            output.copy_within(drop..used, 0);
            used -= drop;
        }
        if used + bytes.len() + 1 <= output.len() {
            output[used..used + bytes.len()].copy_from_slice(bytes);
            used += bytes.len();
            output[used] = b'\n';
            used += 1;
        }
        used
    }
}

struct Line {
    bytes: [u8; LINE_CAPACITY],
    len: usize,
}

impl Line {
    fn new() -> Self {
        Self {
            bytes: [0; LINE_CAPACITY],
            len: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl Write for Line {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes().filter(u8::is_ascii) {
            let Some(slot) = self.bytes.get_mut(self.len) else {
                return Err(fmt::Error);
            };
            *slot = byte;
            self.len += 1;
        }
        Ok(())
    }
}

static mut LOG: Log = Log::new();
#[cfg(feature = "usb-thread")]
static mut OUTPUT: [u8; CAPACITY] = [0; CAPACITY];

#[cfg(feature = "usb-thread")]
/// Milliseconds of the microsecond clock, for the log and the USB thread.
pub fn time_ms() -> u64 {
    crate::clock::now_us() / 1000
}

#[cfg(all(not(feature = "usb-thread"), target_arch = "arm"))]
pub fn time_ms() -> u64 {
    u64::from(crate::board::now()) / 1000
}

#[cfg(not(any(feature = "usb-thread", target_arch = "arm")))]
pub fn time_ms() -> u64 {
    0
}

#[cfg(feature = "usb-thread")]
pub fn with_log<R>(operation: impl FnOnce(&mut Log) -> R) -> R {
    let status = crate::interrupts::interrupt_save();
    let log = unsafe { &mut *addr_of_mut!(LOG) };
    let result = operation(log);
    #[cfg(all(feature = "usb-diagnosis", target_arch = "arm"))]
    let pending = log.pending.take();
    crate::interrupts::interrupt_restore(status);
    #[cfg(all(feature = "usb-diagnosis", target_arch = "arm"))]
    if let Some(line) = pending {
        crate::console::write(line.as_bytes());
        crate::console::write(b"\n");
    }
    result
}

#[cfg(not(feature = "usb-thread"))]
pub fn with_log<R>(operation: impl FnOnce(&mut Log) -> R) -> R {
    operation(unsafe { &mut *addr_of_mut!(LOG) })
}

#[cfg(feature = "usb-thread")]
pub fn with_output<R>(operation: impl FnOnce(&[u8]) -> R) -> R {
    let output = unsafe { &mut *addr_of_mut!(OUTPUT) };
    let length = with_log(|log| log.render(output));
    operation(&output[..length])
}

#[cfg(feature = "usb-thread")]
pub fn publish() {
    #[cfg(not(feature = "serial-network"))]
    {
        use mantos_core::files::FileSystem;
        use mantos_core::runtime::Target;

        with_output(|output| {
            let _ = crate::process::Pi::files(|files| {
                files.write("/tmp/usb.txt", output);
            });
        });
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    #[test]
    fn record_is_bounded_and_keeps_complete_lines() {
        let mut log = Log::new();
        for index in 0..100 {
            log.event(index, format_args!("event {index}"));
        }
        assert!(log.text().len() <= CAPACITY);
        assert!(log.text().ends_with(b"\n"));
        let mut output = [0; CAPACITY];
        let length = log.render(&mut output);
        assert!(length <= CAPACITY);
        assert!(output[..length].ends_with(b"\n"));
        assert!(core::str::from_utf8(&output[..length])
            .unwrap()
            .contains("counts nak=0 nyet=0 errors=0"));
    }

    #[test]
    fn failures_and_keyboard_reports_are_text() {
        let mut log = Log::new();
        log.failure(
            12,
            "reset",
            [1, 2, 3, 4, 5, 6, 7, 8],
            0x40,
            0x20,
            0x80000000,
            0x503,
            3,
        );
        log.keyboard(13, &[0, 0, 4, 0, 0, 0, 0, 0]);
        let text = core::str::from_utf8(log.text()).unwrap();
        assert!(text.contains("fail reset setup=0102030405060708"));
        assert!(text.contains("hcint=00000040"));
        assert!(text.contains("keyboard report=0000040000000000"));
        assert_eq!(log.errors, 1);
    }
}
