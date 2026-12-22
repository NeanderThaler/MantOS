//! One thread owns the USB controller, its optional network function and HID.

use core::sync::atomic::{AtomicU32, Ordering};

use mantos_core::net::stack::Link;
#[cfg(feature = "serial-network")]
use mantos_core::Ethernet;
use mantos_core::EthernetError;

use crate::discovery::{enumerate_device, read_hub};
#[cfg(not(feature = "serial-network"))]
use crate::discovery::{enumerate_hub_port, ethernet_device};
use crate::network;
use crate::sched;
use crate::usb::{Error, Host, LinkState};
#[cfg(not(feature = "serial-network"))]
use crate::usb::{Route, Speed};
use crate::usb_service::{self, NetworkIo, RoundState, Service};

const RESTART_TICKS: u32 = 200;

static MAX_ROUND_WITH_FRAMES_US: AtomicU32 = AtomicU32::new(0);
static MAX_ROUND_WITHOUT_FRAMES_US: AtomicU32 = AtomicU32::new(0);

pub fn report_round_times() {
    let mut text = [0u8; 96];
    let mut length = 0;
    for (label, value) in [
        (
            "USB rounds us (with/without frames): ",
            MAX_ROUND_WITH_FRAMES_US.load(Ordering::Relaxed),
        ),
        (" / ", MAX_ROUND_WITHOUT_FRAMES_US.load(Ordering::Relaxed)),
    ] {
        for &byte in label.as_bytes() {
            if length < text.len() {
                text[length] = byte;
                length += 1;
            }
        }
        let mut digits = [0u8; 10];
        let mut start = digits.len();
        let mut value = value;
        loop {
            start -= 1;
            digits[start] = b'0' + (value % 10) as u8;
            value /= 10;
            if value == 0 {
                break;
            }
        }
        for &byte in &digits[start..] {
            if length < text.len() {
                text[length] = byte;
                length += 1;
            }
        }
    }
    if length < text.len() {
        text[length] = b'\n';
        length += 1;
    }
    crate::console::write(&text[..length]);
}

#[cfg(not(feature = "serial-network"))]
pub struct UsbNetwork {
    device: crate::usb::Device,
}

#[cfg(not(feature = "serial-network"))]
impl NetworkIo for UsbNetwork {
    fn receive<H: Host>(
        &mut self,
        host: Option<&mut H>,
        buffer: &mut [u8],
    ) -> Result<Option<usize>, EthernetError<Error>> {
        let host = host.ok_or(EthernetError::Device(Error::Unsupported))?;
        crate::smsc95xx::receive(host, self.device, buffer)
            .map(|length| (length != 0).then_some(length))
            .map_err(EthernetError::Device)
    }

    fn transmit<H: Host>(
        &mut self,
        host: Option<&mut H>,
        frame: &[u8],
    ) -> Result<(), EthernetError<Error>> {
        let host = host.ok_or(EthernetError::Device(Error::Unsupported))?;
        crate::smsc95xx::transmit(host, self.device, frame).map_err(EthernetError::Device)
    }

    fn activate<H: Host>(&mut self, host: Option<&mut H>) -> Result<LinkState, Error> {
        let host = host.ok_or(Error::Unsupported)?;
        crate::smsc95xx::activate(host, self.device)
    }
}

#[cfg(feature = "serial-network")]
pub struct SerialNetwork(pub crate::network::serial::SerialLink);

#[cfg(feature = "serial-network")]
impl NetworkIo for SerialNetwork {
    fn receive<H: Host>(
        &mut self,
        _: Option<&mut H>,
        buffer: &mut [u8],
    ) -> Result<Option<usize>, EthernetError<Error>> {
        Ethernet::receive(&mut self.0, buffer)
    }

    fn transmit<H: Host>(
        &mut self,
        _: Option<&mut H>,
        frame: &[u8],
    ) -> Result<(), EthernetError<Error>> {
        Ethernet::transmit_frame(&mut self.0, frame)
    }

    fn activate<H: Host>(&mut self, _: Option<&mut H>) -> Result<LinkState, Error> {
        Ok(LinkState::Up)
    }
}

#[cfg(not(feature = "serial-network"))]
type Network = UsbNetwork;
#[cfg(feature = "serial-network")]
type Network = SerialNetwork;

struct StackRound {
    frames: bool,
}

impl usb_service::RoundStack for StackRound {
    fn set_link(&mut self, link: Link) {
        network::with_stack(|stack| stack.set_link(link));
    }

    fn receive_frame(&mut self, frame: &[u8]) {
        self.frames = true;
        network::with_stack(|stack| stack.receive_frame(frame));
    }

    fn take_frame(
        &mut self,
        buffer: &mut [u8; mantos_core::net::stack::MAX_FRAME],
    ) -> Option<usize> {
        let frame = network::take_frame(buffer);
        self.frames |= frame.is_some();
        frame
    }

    fn poll(&mut self) {
        network::with_stack(|stack| stack.poll());
    }
}

fn now_ms() -> u64 {
    sched::cpu_stats().0 * 10
}

fn set_link(link: Link) {
    network::with_stack(|stack| {
        stack.set_link(link);
        while stack.frame_to_send().is_some() {
            stack.frame_sent();
        }
    });
}

#[cfg(not(feature = "serial-network"))]
fn retry_network<H: Host>(
    host: Option<&mut H>,
    service: &Service,
    mac: [u8; 6],
) -> Option<Network> {
    let host = host?;
    let hub = service.hub()?;
    let info = enumerate_hub_port(host, &hub, 1, 2).ok().flatten()?;
    let device = ethernet_device(&info).ok()?;
    crate::smsc95xx::prepare(host, device, mac).ok()?;
    Some(UsbNetwork { device })
}

#[cfg(feature = "serial-network")]
fn retry_network<H: Host>(_: Option<&mut H>, _: &Service, mac: [u8; 6]) -> Option<Network> {
    unsafe { crate::network::serial::connect(mac) }
        .ok()
        .map(SerialNetwork)
}

fn initialize(host: &mut impl Host, service: &mut Service) -> Result<(), Error> {
    #[cfg(not(feature = "serial-network"))]
    let route = Route::direct(Speed::High);
    #[cfg(feature = "serial-network")]
    let route = host.root_route()?;
    let info = enumerate_device(host, route, 1)?;
    if info.descriptor.class == 9 {
        let hub = read_hub(host, 1)?;
        #[cfg(not(feature = "serial-network"))]
        let first_port = 2;
        #[cfg(feature = "serial-network")]
        let first_port = 1;
        service.attach_hub(hub, first_port);
        service.scan(host)?;
    } else {
        service.attach_direct(host, &info)?;
    }
    Ok(())
}

fn run_round<H: Host>(
    host: Option<&mut H>,
    service: &mut Service,
    network: &mut Option<Network>,
    state: &mut RoundState,
    now_ms: u64,
) -> Result<(), Error> {
    let started_us = crate::board::now();
    let mut stack = StackRound { frames: false };
    let result = run_round_inner(host, service, network, state, now_ms, &mut stack);
    let elapsed_us = crate::board::now().wrapping_sub(started_us);
    let maximum = if stack.frames {
        &MAX_ROUND_WITH_FRAMES_US
    } else {
        &MAX_ROUND_WITHOUT_FRAMES_US
    };
    maximum.fetch_max(elapsed_us, Ordering::Relaxed);
    result
}

fn run_round_inner<H: Host>(
    mut host: Option<&mut H>,
    service: &mut Service,
    network: &mut Option<Network>,
    state: &mut RoundState,
    now_ms: u64,
    stack: &mut StackRound,
) -> Result<(), Error> {
    if network.is_none() && now_ms >= state.last_link_ms + usb_service::NETWORK_RETRY_MS {
        state.last_link_ms = now_ms;
        if let Some(mac) = state.mac {
            if let Some(retry) = retry_network(host.as_deref_mut(), service, mac) {
                *network = Some(retry);
                state.negotiating = true;
            }
        }
    }
    usb_service::round(host, service, network, stack, state, now_ms)
}

fn run(mac: Option<[u8; 6]>) -> Result<(), Error> {
    use crate::dwc::{Bounce, Dwc};

    #[cfg(not(feature = "serial-network"))]
    let mut host = {
        let host = unsafe {
            Dwc::init(
                crate::memory::DEVICE_MEMORY as *mut Bounce,
                Some(network::pause),
            )?
        };
        Some(host.require_high_speed()?)
    };
    #[cfg(feature = "serial-network")]
    let mut host = unsafe {
        Dwc::init(
            crate::memory::DEVICE_MEMORY as *mut Bounce,
            Some(network::pause),
        )
    }
    .ok();
    let mut service = Service::new();
    #[cfg(not(feature = "serial-network"))]
    initialize(host.as_mut().unwrap(), &mut service)?;
    #[cfg(feature = "serial-network")]
    if let Some(controller) = host.as_mut() {
        if initialize(controller, &mut service).is_err() {
            host = None;
            service = Service::new();
        }
    }
    let mut state = RoundState::new().with_mac(mac);
    let mut network = mac.and_then(|mac| retry_network(host.as_mut(), &service, mac));
    state.negotiating = network.is_some();
    state.last_link_ms = now_ms();
    loop {
        if let Some(controller) = host.as_mut() {
            controller.renew();
        }
        run_round(
            host.as_mut(),
            &mut service,
            &mut network,
            &mut state,
            now_ms(),
        )?;
        sched::wait_event(1);
    }
}

/// The single USB/network thread. A controller or hub failure restarts everything.
pub extern "C" fn thread() {
    let mac = network::configured_mac();
    loop {
        let result = run(mac);
        if result.is_err() {
            set_link(Link::Missing);
            network::sleep(RESTART_TICKS);
        }
    }
}
