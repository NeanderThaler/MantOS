//! SD log records for the Ethernet trial. Without the `ethernet-log` feature
//! nothing is compiled in and every call is a no-op.

use core::fmt::Write;

use crate::dwc::Activity;
#[cfg(feature = "ethernet-log")]
use crate::usb::Error;

/// Start, up to five firmware requests, USB host, enumeration, NIC setup and
/// frame exchange.
pub const RECORDS: u64 = 10;

/// One record's text. Output beyond the record limit is dropped.
pub struct Text {
    bytes: [u8; mantos_core::log::MAX_PAYLOAD_LEN],
    length: usize,
}

impl Text {
    pub fn new(title: &str) -> Self {
        let mut text = Self {
            bytes: [0; mantos_core::log::MAX_PAYLOAD_LEN],
            length: 0,
        };
        let _ = text.write_str(title);
        text
    }

    pub fn values(&mut self, values: &[(&str, u32)]) {
        for (name, value) in values {
            let _ = write!(self, " {name}={value:x}");
        }
    }

    pub fn activity(&mut self, activity: &Activity) {
        let _ = write!(self, " ctl={} tx={} rx={}", activity.controls, activity.sent, activity.received);
        let _ = write!(self, " last={}:", activity.address);
        for byte in activity.setup {
            let _ = write!(self, "{byte:02x}");
        }
        self.values(&[("irq", activity.interrupts), ("size", activity.transfer_size)]);
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.length]).unwrap_or("?")
    }
}

impl Write for Text {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        for byte in text.bytes().filter(u8::is_ascii) {
            let Some(slot) = self.bytes.get_mut(self.length) else {
                return Err(core::fmt::Error);
            };
            *slot = byte;
            self.length += 1;
        }
        Ok(())
    }
}

#[cfg(all(target_arch = "arm", feature = "ethernet-log"))]
mod sd {
    use super::*;
    use mantos_arm_smoke::native_card::{self, native_log_feed_watchdog, LogConfig, NativeLog};
    use mantos_arm_smoke::native_log::allow_appends;
    use mantos_core::log::Record;

    const CONFIG: LogConfig = LogConfig(include_bytes!(env!("MANTOS_LOG_CONFIG")));

    pub struct Journal {
        log: NativeLog,
        sequence: u64,
    }

    impl Journal {
        /// # Safety
        /// As for [`native_card::open`].
        pub unsafe fn open(dtb: usize, image_end: u64) -> Option<Self> {
            let (mut log, card) = native_card::open(dtb, image_end, &CONFIG).ok()?;
            allow_appends(&mut log, card.rca, RECORDS).ok()?;
            native_log_feed_watchdog();
            Some(Self { log, sequence: 0 })
        }

        /// Saves a record, then allows the next step a full watchdog period.
        /// The trial continues without a record if the card fails; the log
        /// refuses further writes once a result is uncertain.
        pub fn record(&mut self, stage: u8, error: Option<Error>, elapsed: u32, text: &Text) {
            let code = error.map_or(0, |error| 0x100 + error as u32);
            let sequence = self.sequence;
            self.sequence += 1;
            if let Ok(record) =
                Record::new(CONFIG.run_id(), sequence, stage, elapsed.into(), code, text.as_str())
            {
                let _ = self.log.append(record);
            }
            unsafe { native_log_feed_watchdog() };
        }
    }
}

#[cfg(all(target_arch = "arm", feature = "ethernet-log"))]
pub use sd::Journal;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn longest_enumeration_record_keeps_every_field() {
        let mut text = Text::new("enumerate");
        text.values(&[("dev", u32::MAX), ("port", u32::MAX)]);
        text.activity(&Activity {
            address: 127,
            setup: [0xff; 8],
            interrupts: u32::MAX,
            transfer_size: u32::MAX,
            controls: 9999,
            sent: 999,
            received: 999,
        });
        assert!(text.as_str().ends_with("last=127:ffffffffffffffff irq=ffffffff size=ffffffff"));
    }

    #[test]
    fn text_stops_at_the_record_limit() {
        let mut text = Text::new("x");
        for _ in 0..100 {
            text.values(&[("name", 1)]);
        }
        assert_eq!(text.as_str().len(), mantos_core::log::MAX_PAYLOAD_LEN);
    }
}
