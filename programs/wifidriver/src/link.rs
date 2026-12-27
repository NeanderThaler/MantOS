//! The stick as the protocol layers see it, through the module's USB access.

use mantos_sdk as sdk;
use sdk::service::Service;
use sdk::usb::{Device, USB_GONE, USB_TIMEOUT, USB_TRANSFER_BYTES};

/// Ticks between two signs of life; the manager waits five seconds.
const BEAT: u64 = 50;
/// How long one transfer from the stick is waited for, as in the kernel.
const TIME_LIMIT: u64 = 100;
/// A vendor request to the device.
const VENDOR: u8 = 0x40;

/// Sends a sign of life now and then, from whatever takes long.
pub struct Alive {
    service: Service,
    last: u64,
}

impl Alive {
    pub fn new(service: Service) -> Self {
        Self { service, last: 0 }
    }

    pub fn service(&self) -> &Service {
        &self.service
    }

    pub fn beat(&mut self) {
        let now = sdk::ticks();
        if now.wrapping_sub(self.last) >= BEAT {
            self.last = now;
            // An error shows at the next `receive` of the service.
            let _ = self.service.alive();
        }
    }
}

pub struct Link {
    pub device: Device,
    pub alive: Alive,
    listening: bool,
    input: [u8; USB_TRANSFER_BYTES],
    /// The device was unplugged; its handle is of no use any more.
    pub gone: bool,
}

impl Link {
    pub const fn new(device: Device, alive: Alive) -> Self {
        Self { device, alive, listening: false, input: [0; USB_TRANSFER_BYTES], gone: false }
    }

    /// Takes the device which was opened after the last one was gone.
    pub fn attached(&mut self, device: Device) {
        self.device = device;
        self.listening = false;
        self.gone = false;
    }

    fn noted<T>(&mut self, result: Result<T, i64>) -> Result<T, i64> {
        if matches!(result, Err(USB_GONE)) {
            self.gone = true;
        }
        result
    }

    /// Resets the stick, which ends listening. Needed before every upload.
    pub fn reset(&mut self) -> Result<(), i64> {
        self.alive.beat();
        let result = self.device.reset();
        self.listening = false;
        self.alive.beat();
        self.noted(result)
    }
}

impl qca9377::Transport for Link {
    type Error = i64;

    fn control_out(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &[u8],
    ) -> Result<usize, i64> {
        self.alive.beat();
        let result = self.device.control_out(VENDOR, request, value, index, data);
        self.noted(result)
    }

    fn control_in(
        &mut self,
        request: u8,
        value: u16,
        index: u16,
        data: &mut [u8],
    ) -> Result<usize, i64> {
        self.alive.beat();
        let result = self.device.control_in(VENDOR, request, value, index, data);
        self.noted(result)
    }

    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize, i64> {
        self.alive.beat();
        let result = self.device.send(endpoint, data);
        self.noted(result)
    }

    fn bulk_in(&mut self, endpoint: u8, data: &mut [u8]) -> Result<usize, i64> {
        let start = sdk::ticks();
        loop {
            if let Some(length) = self.try_bulk_in(endpoint, data)? {
                return Ok(length);
            }
            if sdk::ticks().wrapping_sub(start) > TIME_LIMIT {
                return Err(USB_TIMEOUT);
            }
            sdk::wait_event_kind(1, sdk::EVENT_OTHER);
        }
    }

    fn try_bulk_in(&mut self, endpoint: u8, data: &mut [u8]) -> Result<Option<usize>, i64> {
        self.alive.beat();
        if !self.listening {
            let result = self.device.listen(endpoint);
            self.noted(result)?;
            self.listening = true;
        }
        let result = self.device.receive(endpoint, &mut self.input);
        let count = self.noted(result)?.min(data.len());
        data[..count].copy_from_slice(&self.input[..count]);
        Ok((count != 0).then_some(count))
    }

    fn pause(&mut self) {
        self.alive.beat();
        sdk::wait_event_kind(10, sdk::EVENT_OTHER);
    }

    fn now(&mut self) -> u64 {
        self.alive.beat();
        sdk::ticks()
    }
}
