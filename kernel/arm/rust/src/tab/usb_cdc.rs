//! The USB side of the console: a serial port of class CDC-ACM, so that Windows
//! uses its own usbser.sys. These are the descriptors and the answers to the
//! requests on endpoint 0; `usb_dwc3.rs` moves the bytes.

/// The vendor and product IDs that pid.codes keeps for tests.
pub const VENDOR: u16 = 0x1209;
pub const PRODUCT: u16 = 0x0001;

pub const BULK_OUT: u8 = 0x01;
pub const BULK_IN: u8 = 0x81;
pub const NOTIFY_IN: u8 = 0x82;
pub const EP0_PACKET: u16 = 64;
pub const NOTIFY_PACKET: u16 = 16;

const DEVICE: u8 = 1;
const CONFIGURATION: u8 = 2;
const STRING: u8 = 3;
const INTERFACE: u8 = 4;
const ENDPOINT: u8 = 5;
const DEVICE_QUALIFIER: u8 = 6;
const OTHER_SPEED: u8 = 7;
/// The descriptors of a CDC interface.
const CS_INTERFACE: u8 = 0x24;

const GET_STATUS: u8 = 0;
const CLEAR_FEATURE: u8 = 1;
const SET_FEATURE: u8 = 3;
const SET_ADDRESS: u8 = 5;
const GET_DESCRIPTOR: u8 = 6;
const GET_CONFIGURATION: u8 = 8;
const SET_CONFIGURATION: u8 = 9;
const GET_INTERFACE: u8 = 10;
const SET_INTERFACE: u8 = 11;
const SET_LINE_CODING: u8 = 0x20;
const GET_LINE_CODING: u8 = 0x21;
const SET_CONTROL_LINE_STATE: u8 = 0x22;
const SEND_BREAK: u8 = 0x23;

const STRINGS: [&str; 3] = ["MantOS", "MantOS console (Galaxy Tab S)", "1"];

/// The eight bytes of a SETUP packet.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Setup {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

impl Setup {
    pub fn new(bytes: [u8; 8]) -> Self {
        let word = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
        Self {
            request_type: bytes[0],
            request: bytes[1],
            value: word(2),
            index: word(4),
            length: word(6),
        }
    }

    /// Whether data goes to the host.
    pub fn to_host(&self) -> bool {
        self.request_type & 0x80 != 0
    }
}

/// What the controller has to do for a request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    /// Send this many bytes of the buffer.
    Send(usize),
    /// Receive the data, then call [`Cdc::received`].
    Receive,
    /// Nothing but the status stage.
    Done,
    Address(u8),
    /// Set up the other endpoints, or remove them for 0.
    Configure(u8),
    Halt {
        endpoint: u8,
        halt: bool,
    },
    Stall,
}

/// The state of the port as the host set it.
#[derive(Debug)]
pub struct Cdc {
    pub high_speed: bool,
    configuration: u8,
    line_coding: [u8; 7],
    dtr: bool,
}

impl Cdc {
    pub const fn new() -> Self {
        Self {
            high_speed: true,
            configuration: 0,
            // 115200 baud, 8 data bits, no parity; nothing depends on it.
            line_coding: [0x00, 0xc2, 0x01, 0x00, 0, 0, 8],
            dtr: false,
        }
    }

    pub fn bus_reset(&mut self) {
        self.configuration = 0;
        self.dtr = false;
    }

    pub fn configured(&self) -> bool {
        self.configuration != 0
    }

    /// Whether a program on the PC has opened the port.
    pub fn port_open(&self) -> bool {
        self.configured() && self.dtr
    }

    pub fn bulk_packet(&self) -> u16 {
        if self.high_speed {
            512
        } else {
            64
        }
    }

    /// Answers a request. `buffer` receives the data of [`Action::Send`].
    pub fn setup(&mut self, setup: Setup, buffer: &mut [u8]) -> Action {
        let limit = usize::from(setup.length);
        let mut reply = |data: &[u8]| {
            let length = data.len().min(limit).min(buffer.len());
            buffer[..length].copy_from_slice(&data[..length]);
            Action::Send(length)
        };
        let recipient = setup.request_type & 0x1f;
        match (setup.request_type & 0x60, setup.request) {
            (0x00, GET_DESCRIPTOR) if setup.to_host() => {
                let [index, kind] = setup.value.to_le_bytes();
                let mut descriptor = [0; 96];
                match self.descriptor(kind, index, &mut descriptor) {
                    Some(length) => reply(&descriptor[..length]),
                    None => Action::Stall,
                }
            }
            (0x00, GET_STATUS) => {
                // Self powered, no remote wakeup, no halted endpoint.
                reply(&[u8::from(recipient == 0), 0])
            }
            (0x00, GET_CONFIGURATION) => reply(&[self.configuration]),
            (0x00, GET_INTERFACE) => reply(&[0]),
            (0x00, SET_ADDRESS) => Action::Address((setup.value & 0x7f) as u8),
            (0x00, SET_CONFIGURATION) if setup.value <= 1 => {
                self.configuration = setup.value as u8;
                self.dtr = false;
                Action::Configure(self.configuration)
            }
            (0x00, SET_INTERFACE) if setup.value == 0 => Action::Done,
            (0x00, CLEAR_FEATURE | SET_FEATURE) if recipient == 2 && setup.value == 0 => {
                let endpoint = setup.index as u8;
                let halt = setup.request == SET_FEATURE;
                match endpoint {
                    BULK_OUT | BULK_IN | NOTIFY_IN if self.configured() => {
                        Action::Halt { endpoint, halt }
                    }
                    0 | 0x80 => Action::Done,
                    _ => Action::Stall,
                }
            }
            // Device remote wakeup.
            (0x00, CLEAR_FEATURE) if recipient == 0 => Action::Done,
            (0x20, SET_LINE_CODING) if setup.length == 7 => Action::Receive,
            (0x20, GET_LINE_CODING) => reply(&self.line_coding),
            (0x20, SET_CONTROL_LINE_STATE) => {
                self.dtr = setup.value & 1 != 0;
                Action::Done
            }
            (0x20, SEND_BREAK) => Action::Done,
            _ => Action::Stall,
        }
    }

    /// The data of a request for which [`Cdc::setup`] returned [`Action::Receive`].
    pub fn received(&mut self, data: &[u8]) {
        if let Ok(coding) = data.try_into() {
            self.line_coding = coding;
        }
    }

    fn descriptor(&self, kind: u8, index: u8, out: &mut [u8]) -> Option<usize> {
        let mut writer = Writer { out, length: 0 };
        match kind {
            DEVICE => {
                let [vendor_low, vendor_high] = VENDOR.to_le_bytes();
                let [product_low, product_high] = PRODUCT.to_le_bytes();
                writer.add(&[
                    18, DEVICE, 0x00, 0x02, 0x02, 0, 0, EP0_PACKET as u8, vendor_low,
                    vendor_high, product_low, product_high, 0x00, 0x01, 1, 2, 3, 1,
                ]);
            }
            DEVICE_QUALIFIER => {
                writer.add(&[10, DEVICE_QUALIFIER, 0x00, 0x02, 0x02, 0, 0, EP0_PACKET as u8, 1, 0]);
            }
            CONFIGURATION if index == 0 => self.configuration_descriptor(&mut writer, false),
            OTHER_SPEED if index == 0 => self.configuration_descriptor(&mut writer, true),
            STRING if index == 0 => writer.add(&[4, STRING, 0x09, 0x04]),
            STRING => {
                let text = STRINGS.get(usize::from(index) - 1)?;
                writer.add(&[2 + 2 * text.len() as u8, STRING]);
                for byte in text.bytes() {
                    writer.add(&[byte, 0]);
                }
            }
            _ => return None,
        }
        Some(writer.length)
    }

    fn configuration_descriptor(&self, writer: &mut Writer, other: bool) {
        let high = self.high_speed != other;
        let [bulk_low, bulk_high] = (if high { 512u16 } else { 64 }).to_le_bytes();
        // Every 32 ms.
        let interval = if high { 9 } else { 32 };
        let kind = if other { OTHER_SPEED } else { CONFIGURATION };
        // One configuration with two interfaces, self powered, 100 mA.
        writer.add(&[9, kind, 67, 0, 2, 1, 0, 0xc0, 50]);
        // The control interface: abstract control model.
        writer.add(&[9, INTERFACE, 0, 0, 1, 0x02, 0x02, 0x00, 0]);
        writer.add(&[5, CS_INTERFACE, 0x00, 0x10, 0x01]);
        writer.add(&[5, CS_INTERFACE, 0x01, 0x00, 1]);
        // Line coding and control line state.
        writer.add(&[4, CS_INTERFACE, 0x02, 0x02]);
        writer.add(&[5, CS_INTERFACE, 0x06, 0, 1]);
        writer.add(&[7, ENDPOINT, NOTIFY_IN, 0x03, NOTIFY_PACKET as u8, 0, interval]);
        // The data interface.
        writer.add(&[9, INTERFACE, 1, 0, 2, 0x0a, 0x00, 0x00, 0]);
        writer.add(&[7, ENDPOINT, BULK_OUT, 0x02, bulk_low, bulk_high, 0]);
        writer.add(&[7, ENDPOINT, BULK_IN, 0x02, bulk_low, bulk_high, 0]);
    }
}

struct Writer<'a> {
    out: &'a mut [u8],
    length: usize,
}

impl Writer<'_> {
    fn add(&mut self, bytes: &[u8]) {
        if let Some(place) = self.out.get_mut(self.length..self.length + bytes.len()) {
            place.copy_from_slice(bytes);
            self.length += bytes.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(cdc: &mut Cdc, bytes: [u8; 8]) -> (Action, [u8; 128]) {
        let mut buffer = [0; 128];
        (cdc.setup(Setup::new(bytes), &mut buffer), buffer)
    }

    #[test]
    fn descriptors_are_cut_to_the_length_that_the_host_asks_for() {
        let mut cdc = Cdc::new();
        // Windows asks for 64 bytes of the device descriptor first.
        assert_eq!(request(&mut cdc, [0x80, 6, 0, 1, 0, 0, 64, 0]).0, Action::Send(18));
        assert_eq!(request(&mut cdc, [0x80, 6, 0, 1, 0, 0, 8, 0]).0, Action::Send(8));
        assert_eq!(request(&mut cdc, [0x80, 6, 0, 2, 0, 0, 9, 0]).0, Action::Send(9));
        let (action, buffer) = request(&mut cdc, [0x80, 6, 0, 2, 0, 0, 255, 0]);
        assert_eq!(action, Action::Send(67));
        // The parts add up to the announced total.
        let (mut at, mut endpoints) = (0, [0u16; 3]);
        while at < 67 {
            let length = usize::from(buffer[at]);
            if buffer[at + 1] == ENDPOINT {
                let index = [BULK_OUT, BULK_IN, NOTIFY_IN].iter().position(|&e| e == buffer[at + 2]);
                endpoints[index.unwrap()] = u16::from_le_bytes([buffer[at + 4], buffer[at + 5]]);
            }
            at += length;
        }
        assert_eq!((at, u16::from_le_bytes([buffer[2], buffer[3]])), (67, 67));
        assert_eq!(endpoints, [512, 512, NOTIFY_PACKET]);
        // A missing string, as Windows asks for 0xee, is stalled.
        assert_eq!(request(&mut cdc, [0x80, 6, 0xee, 3, 0, 0, 18, 0]).0, Action::Stall);
    }

    #[test]
    fn the_port_opens_with_a_configuration_and_dtr() {
        let mut cdc = Cdc::new();
        assert_eq!(request(&mut cdc, [0, 5, 7, 0, 0, 0, 0, 0]).0, Action::Address(7));
        let halt = [0x02, 1, 0, 0, BULK_IN, 0, 0, 0];
        assert_eq!(request(&mut cdc, halt).0, Action::Stall);
        assert_eq!(request(&mut cdc, [0, 9, 1, 0, 0, 0, 0, 0]).0, Action::Configure(1));
        assert_eq!(
            request(&mut cdc, halt).0,
            Action::Halt { endpoint: BULK_IN, halt: false }
        );
        assert_eq!(request(&mut cdc, [0x21, 0x20, 0, 0, 0, 0, 7, 0]).0, Action::Receive);
        cdc.received(&[0x80, 0x25, 0, 0, 0, 0, 8]);
        let (action, coding) = request(&mut cdc, [0xa1, 0x21, 0, 0, 0, 0, 7, 0]);
        assert_eq!((action, &coding[..2]), (Action::Send(7), &[0x80, 0x25][..]));
        assert!(!cdc.port_open());
        assert_eq!(request(&mut cdc, [0x21, 0x22, 3, 0, 0, 0, 0, 0]).0, Action::Done);
        assert!(cdc.port_open());
        cdc.bus_reset();
        assert!(!cdc.port_open());
    }
}
