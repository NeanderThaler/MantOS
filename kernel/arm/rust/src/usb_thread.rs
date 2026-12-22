//! One thread owns the USB controller, its optional network function and HID.

use core::fmt::Write;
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
use crate::usb::{Error, Host};
#[cfg(not(feature = "serial-network"))]
use crate::usb::{Route, Speed};
use crate::usb_service::{self, NetworkIo, RoundState, Service};

const RESTART_TICKS: u32 = 200;

static MAX_ROUND_WITH_FRAMES_US: AtomicU32 = AtomicU32::new(0);
static MAX_ROUND_WITHOUT_FRAMES_US: AtomicU32 = AtomicU32::new(0);

/// Writes the longest rounds of the thread to the log.
pub fn report_round_times() {
    let _ = writeln!(
        crate::console::Console,
        "USB: longest round {} us with frames, {} us without",
        MAX_ROUND_WITH_FRAMES_US.load(Ordering::Relaxed),
        MAX_ROUND_WITHOUT_FRAMES_US.load(Ordering::Relaxed),
    );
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

    fn check_link<H: Host>(&mut self, host: Option<&mut H>, active: bool) -> Result<bool, Error> {
        let host = host.ok_or(Error::Unsupported)?;
        crate::smsc95xx::check_link(host, self.device, active)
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

    fn check_link<H: Host>(&mut self, _: Option<&mut H>, _: bool) -> Result<bool, Error> {
        Ok(true)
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
fn connect_network<H: Host>(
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
fn connect_network<H: Host>(_: Option<&mut H>, _: &Service, mac: [u8; 6]) -> Option<Network> {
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
    mut host: Option<&mut H>,
    service: &mut Service,
    network: &mut Option<Network>,
    state: &mut RoundState,
    mac: Option<[u8; 6]>,
) -> Result<(), Error> {
    let started = crate::board::now();
    let now = now_ms();
    if network.is_none() && now >= state.last_link_ms + usb_service::NETWORK_RETRY_MS {
        state.last_link_ms = now;
        state.errors = 0;
        *network = mac.and_then(|mac| connect_network(host.as_deref_mut(), service, mac));
    }
    let mut stack = StackRound { frames: false };
    let result = usb_service::round(host, service, network, &mut stack, state, now);
    let longest = match stack.frames {
        true => &MAX_ROUND_WITH_FRAMES_US,
        false => &MAX_ROUND_WITHOUT_FRAMES_US,
    };
    longest.fetch_max(crate::board::now().wrapping_sub(started), Ordering::Relaxed);
    result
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
    let mut state = RoundState::new();
    let mut network = mac.and_then(|mac| connect_network(host.as_mut(), &service, mac));
    state.last_link_ms = now_ms();
    loop {
        if let Some(controller) = host.as_mut() {
            controller.renew();
        }
        run_round(host.as_mut(), &mut service, &mut network, &mut state, mac)?;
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
