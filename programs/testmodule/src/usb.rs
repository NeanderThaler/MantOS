//! Requests with which the tests use the USB device of the module, if
//! `/MantOS/conf/devices.yml` gives one to `test-module`.

use core::fmt::Write;

use mantos_sdk as sdk;
use sdk::usb::{Device, USB_TRANSFER_BYTES};

/// The answer to one request.
pub struct Line([u8; 64], usize);

impl Line {
    pub fn new() -> Self {
        Self([0; 64], 0)
    }

    pub fn bytes(&self) -> &[u8] {
        &self.0[..self.1]
    }
}

impl Write for Line {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let count = text.len().min(self.0.len() - self.1);
        self.0[self.1..self.1 + count].copy_from_slice(&text.as_bytes()[..count]);
        self.1 += count;
        Ok(())
    }
}

pub struct Usb {
    device: Option<Device>,
    buffer: [u8; USB_TRANSFER_BYTES],
}

impl Usb {
    pub fn new() -> Self {
        Self { device: None, buffer: [0; USB_TRANSFER_BYTES] }
    }

    pub fn run(&mut self, command: &[u8], reply: &mut Line) {
        let done = self.try_run(command, reply);
        if let Err(error) = done {
            let _ = write!(reply, "usb error {error}");
        }
    }

    fn try_run(&mut self, command: &[u8], reply: &mut Line) -> Result<(), i64> {
        if command == b"usb-open" {
            let device = Device::open()?;
            let info = device.info;
            let _ = write!(
                reply,
                "usb open {:04x}:{:04x} endpoints {}",
                info.vendor, info.product, info.endpoint_count
            );
            self.device = Some(device);
            return Ok(());
        }
        let Some(device) = self.device.as_ref() else {
            let _ = reply.write_str("usb not open");
            return Ok(());
        };
        match command {
            // A request of the vendor of QEMU's serial adapter: its modem status.
            b"usb-control" => {
                let mut status = [0; 2];
                let count = device.control_in(0xc0, 5, 0, 0, &mut status)?;
                let _ = write!(reply, "usb control {count}");
            }
            // SET_CONFIGURATION, which belongs to the kernel.
            b"usb-refused" => {
                device.control_out(0, 9, 1, 0, &[])?;
                let _ = reply.write_str("usb allowed");
            }
            b"usb-send" => {
                let endpoint = device.endpoint(false).ok_or(0)?;
                let count = device.send(endpoint, b"from the module\n")?;
                let _ = write!(reply, "usb sent {count}");
            }
            b"usb-listen" => {
                device.listen(device.endpoint(true).ok_or(0)?)?;
                let _ = reply.write_str("usb listening");
            }
            b"usb-receive" => {
                let endpoint = device.endpoint(true).ok_or(0)?;
                // Every packet of the serial adapter starts with its status.
                let skip = if device.info.vendor == 0x0403 { 2 } else { 0 };
                for _ in 0..100 {
                    let count = device.receive(endpoint, &mut self.buffer)?;
                    if count > skip {
                        let text = core::str::from_utf8(&self.buffer[skip..count]);
                        let _ = write!(reply, "usb got {}", text.unwrap_or("?").trim_end());
                        return Ok(());
                    }
                    if count == 0 {
                        sdk::wait_event_kind(2, sdk::EVENT_OTHER);
                    }
                }
                let _ = reply.write_str("usb got nothing");
            }
            b"usb-reset" => {
                device.reset()?;
                let _ = reply.write_str("usb reset done");
            }
            b"usb-close" => {
                if let Some(device) = self.device.take() {
                    device.close()?;
                }
                let _ = reply.write_str("usb closed");
            }
            _ => {
                let _ = reply.write_str("usb unknown request");
            }
        }
        Ok(())
    }
}

/// What a program which is not the module gets.
pub fn probe() -> u64 {
    let mut line = Line::new();
    match Device::open() {
        Ok(_) => {
            let _ = line.write_str("usb probe: opened");
        }
        Err(error) => {
            let _ = write!(line, "usb probe: error {error}");
        }
    }
    let _ = line.write_str("\n");
    sdk::write_str(core::str::from_utf8(line.bytes()).unwrap_or(""));
    0
}
