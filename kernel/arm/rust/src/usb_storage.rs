//! The shared USB mass storage ([`mantos_core::usb_storage`]) on the DWC controller.

use core::ops::{Deref, DerefMut};

use mantos_core::usb::{valid_bulk_packet, BulkSpeed};
use mantos_core::usb_storage::{self as shared, find_storage, StorageHost, Transport};

use crate::discovery::DeviceInfo;
use crate::dwc::engine_run::Run;
use crate::usb::{Device, Error, Host, Route, Setup, Speed};

pub use shared::{Progress, Request, MAX_TRANSFER};

/// The bulk endpoints of a device behind this controller.
#[derive(Clone, Copy)]
pub struct DwcTransport {
    route: Route,
    device: Device,
    packet_in: usize,
    packet_out: usize,
}

impl Transport for DwcTransport {
    type Transfer = Run;

    fn transfer(&self, input: bool) -> Result<Run, Error> {
        let (endpoint, packet) = if input {
            (self.device.bulk_in, self.packet_in)
        } else {
            (self.device.bulk_out, self.packet_out)
        };
        Run::new(self.route, self.device.address, endpoint, 2, packet, 0, input, false)
    }

    fn offset(transfer: &Run) -> usize {
        transfer.offset()
    }
}

struct DwcHost<'a, H>(&'a mut H);

impl<H: Host> StorageHost<DwcTransport> for DwcHost<'_, H> {
    fn bulk_step(
        &mut self,
        _: &DwcTransport,
        transfer: &mut Run,
        data: &mut [u8],
    ) -> Result<Option<usize>, Error> {
        self.0.bulk_step(transfer, data)
    }

    fn request(&mut self, transport: &DwcTransport, setup: Setup) -> Result<(), Error> {
        crate::discovery::control_raw(
            self.0,
            transport.route,
            transport.device.address,
            setup.request_type,
            setup.request,
            setup.value,
            setup.index,
            &mut [],
        )?;
        Ok(())
    }

    fn clear_halt(&mut self, transport: &DwcTransport, input: bool) -> Result<(), Error> {
        let device = transport.device;
        let endpoint = if input { device.bulk_in } else { device.bulk_out };
        let setup = Setup {
            request_type: 0x02,
            request: 1,
            value: 0,
            index: u16::from(endpoint | if input { 0x80 } else { 0 }),
        };
        self.request(transport, setup)
    }

    fn log(&mut self, message: core::fmt::Arguments) {
        crate::usb_diagnosis::with_log(|log| log.event(crate::usb_diagnosis::time_ms(), message));
    }
}

pub struct Storage(shared::Storage<DwcTransport>);

impl Deref for Storage {
    type Target = shared::Storage<DwcTransport>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for Storage {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl Storage {
    pub fn parse(info: &DeviceInfo) -> Result<Option<Self>, Error> {
        if info.configuration_len > crate::discovery::MAX_CONFIGURATION_SIZE {
            return Err(Error::Descriptor);
        }
        if info.route.speed == Speed::Low {
            return Ok(None);
        }
        let speed = if info.route.speed == Speed::High {
            BulkSpeed::High
        } else {
            BulkSpeed::Full
        };
        let found = find_storage(&info.configuration[..info.configuration_len], |packet| {
            valid_bulk_packet(packet, speed)
        })?;
        Ok(found.map(|endpoints| {
            let transport = DwcTransport {
                route: info.route,
                device: Device {
                    address: info.address,
                    bulk_in: endpoints.input,
                    bulk_out: endpoints.output,
                },
                packet_in: endpoints.input_packet,
                packet_out: endpoints.output_packet,
            };
            Self(shared::Storage::new(transport, endpoints.interface))
        }))
    }

    pub fn from_info(info: &DeviceInfo) -> Result<Self, Error> {
        Self::parse(info)?.ok_or(Error::Unsupported)
    }

    /// Performs one packet or one state transition.
    pub fn step(
        &mut self,
        host: &mut impl Host,
        external: &mut [u8],
        now_ms: u64,
    ) -> Result<Progress, Error> {
        self.0.step(&mut DwcHost(host), external, now_ms)
    }
}
