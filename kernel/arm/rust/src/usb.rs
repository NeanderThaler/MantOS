//! Polled USB host contracts for the B+ hub, Ethernet, and boot HID devices.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u32)]
pub enum Error {
    Timeout = 0,
    Disconnected = 1,
    Stall = 2,
    Transfer = 3,
    Descriptor = 4,
    Unsupported = 5,
    Buffer = 6,
    Link = 7,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Setup {
    pub request_type: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
}

impl Setup {
    pub fn bytes(self, length: u16) -> [u8; 8] {
        let [vl, vh] = self.value.to_le_bytes();
        let [il, ih] = self.index.to_le_bytes();
        let [ll, lh] = length.to_le_bytes();
        [self.request_type, self.request, vl, vh, il, ih, ll, lh]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Device {
    pub address: u8,
    pub bulk_in: u8,
    pub bulk_out: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Speed {
    Low,
    Full,
    High,
}

/// Physical location and EP0 characteristics of a USB device.
/// A zero hub address denotes a device directly attached to the root port.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Route {
    pub speed: Speed,
    pub hub_address: u8,
    pub hub_port: u8,
    pub ep0_max_packet: usize,
}

impl Route {
    pub const fn direct(speed: Speed) -> Self {
        Self::via_hub(0, 0, speed, Self::first_ep0_max_packet(speed))
    }

    /// The packet size for a device that has not told its own yet.
    pub const fn first_ep0_max_packet(speed: Speed) -> usize {
        match speed {
            Speed::Low => 8,
            Speed::Full | Speed::High => 64,
        }
    }

    pub const fn via_hub(
        hub_address: u8,
        hub_port: u8,
        speed: Speed,
        ep0_max_packet: usize,
    ) -> Self {
        Self {
            speed,
            hub_address,
            hub_port,
            ep0_max_packet,
        }
    }

    pub const fn is_split(self) -> bool {
        self.hub_address != 0 && !matches!(self.speed, Speed::High)
    }
}

pub trait Host {
    /// EP0 is 64 bytes. The data slice supplies wLength, including zero for no data.
    fn control(&mut self, address: u8, setup: Setup, data: &mut [u8]) -> Result<usize, Error>;
    /// Routed control transfer. The default preserves the original high-speed
    /// Ethernet-only host implementations until they declare route support.
    fn routed_control(
        &mut self,
        _route: Route,
        address: u8,
        setup: Setup,
        data: &mut [u8],
    ) -> Result<usize, Error> {
        let _ = address;
        let _ = setup;
        let _ = data;
        Err(Error::Unsupported)
    }
    /// Endpoint numbers exclude the direction bit. Both bulk endpoints use 512 bytes.
    fn bulk_out(&mut self, device: Device, data: &[u8]) -> Result<(), Error>;
    fn bulk_in(&mut self, device: Device, data: &mut [u8]) -> Result<usize, Error>;
    /// Submits at most one packet of a storage transfer.
    fn bulk_step(
        &mut self,
        _transfer: &mut crate::dwc::engine_run::Run,
        _data: &mut [u8],
    ) -> Result<Option<usize>, Error> {
        Err(Error::Unsupported)
    }
    /// Returns the directly attached root-port route after reset. Hosts without
    /// a root-port query retain the default unsupported result.
    fn root_route(&mut self) -> Result<Route, Error> {
        Err(Error::Unsupported)
    }
    /// Polls one interrupt-IN packet. Host controllers without HID support can
    /// retain the default unsupported result.
    fn interrupt_in(
        &mut self,
        _route: Route,
        _address: u8,
        _endpoint: u8,
        _max_packet_size: usize,
        _data: &mut [u8],
    ) -> Result<usize, Error> {
        Err(Error::Unsupported)
    }
    fn delay_us(&mut self, us: u32) -> Result<(), Error>;
    /// Whether the controller itself, rather than one device, is unusable.
    fn controller_failed(&self) -> bool {
        false
    }
    /// Starts a fresh controller operation deadline.
    fn renew(&mut self) {}
}
