//! One thread owns the USB controller, its optional network function and HID.

use core::fmt::Write;
#[cfg(feature = "usb-diagnosis")]
use core::sync::atomic::AtomicBool;
use core::sync::atomic::{AtomicU32, Ordering};

use mantos_core::net::stack::Link;
#[cfg(feature = "serial-network")]
use mantos_core::Ethernet;
use mantos_core::EthernetError;

use crate::discovery::enumerate_device;
#[cfg(feature = "serial-network")]
use crate::discovery::read_hub;
use crate::network;
use crate::sched;
#[cfg(not(feature = "serial-network"))]
use crate::usb::Speed;
use crate::usb::{Error, Host};
use crate::usb_service::{self, NetworkIo, RoundState, Service};

const RESTART_TICKS: u32 = 200;

static MAX_ROUND_WITH_FRAMES_US: AtomicU32 = AtomicU32::new(0);
static MAX_ROUND_WITHOUT_FRAMES_US: AtomicU32 = AtomicU32::new(0);
#[cfg(feature = "usb-diagnosis")]
static OVERLAY_SHOWN: AtomicBool = AtomicBool::new(false);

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

    fn take_frame(&mut self, buffer: &mut [u8]) -> Option<usize> {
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

#[cfg(feature = "usb-diagnosis")]
fn show_diagnosis() {
    if OVERLAY_SHOWN.swap(true, Ordering::Relaxed) {
        return;
    }
    crate::usb_diagnosis::with_output(crate::screen::usb_diagnosis);
}

#[cfg(not(feature = "serial-network"))]
fn connect_network<H: Host>(
    host: Option<&mut H>,
    service: &mut Service,
    mac: [u8; 6],
) -> Result<Option<Network>, Error> {
    let Some(host) = host else {
        return Ok(None);
    };
    if let Some(device) = service.network() {
        crate::smsc95xx::prepare(host, device, mac)?;
        return Ok(Some(UsbNetwork { device }));
    }
    host.renew();
    let (device, _) = crate::enumerate::ethernet_and_hub(host)?;
    host.renew();
    service.set_network(device);
    crate::smsc95xx::prepare(host, device, mac)?;
    Ok(Some(UsbNetwork { device }))
}

#[cfg(feature = "serial-network")]
fn connect_network<H: Host>(
    _: Option<&mut H>,
    _: &Service,
    mac: [u8; 6],
) -> Result<Option<Network>, Error> {
    Ok(unsafe { crate::network::serial::connect(mac) }
        .ok()
        .map(SerialNetwork))
}

fn initialize(host: &mut impl Host, service: &mut Service) -> Result<(), Error> {
    host.renew();
    #[cfg(not(feature = "serial-network"))]
    {
        let route = host.root_route()?;
        if route.speed == Speed::High {
            let (device, descriptor) = crate::enumerate::ethernet_and_hub(host)?;
            host.renew();
            service.set_network(device);
            let hub = crate::discovery::HubInfo {
                address: 1,
                ports: descriptor[2],
                power_on_to_power_good: descriptor[5],
            };
            service.attach_hub(hub, 2);
        } else {
            let info = enumerate_device(host, route, 1)?;
            service.attach_direct(&info)?;
        }
    }
    #[cfg(feature = "serial-network")]
    {
        let route = host.root_route()?;
        let info = enumerate_device(host, route, 1)?;
        if info.descriptor.class == 9 {
            let hub = read_hub(host, 1)?;
            service.attach_hub(hub, 1);
            service.scan_step(host)?;
        } else {
            service.attach_direct(&info)?;
        }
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
    if let Some(controller) = host.as_deref_mut() {
        controller.renew();
    }
    if network.is_none() && now >= state.last_link_ms + usb_service::NETWORK_RETRY_MS {
        state.last_link_ms = now;
        state.errors = 0;
        *network = match mac {
            Some(mac) => connect_network(host.as_deref_mut(), &mut *service, mac)?,
            None => None,
        };
    }
    let mut stack = StackRound { frames: false };
    let result = usb_service::round(host, service, network, &mut stack, state, now);
    crate::usb_watchdog::progress();
    let longest = match stack.frames {
        true => &MAX_ROUND_WITH_FRAMES_US,
        false => &MAX_ROUND_WITHOUT_FRAMES_US,
    };
    longest.fetch_max(crate::board::now().wrapping_sub(started), Ordering::Relaxed);
    result
}

fn run(
    mac: Option<[u8; 6]>,
    service: &mut Service,
    started_ms: u64,
    last_publish_ms: &mut u64,
) -> Result<(), Error> {
    use crate::dwc::{Bounce, Dwc};

    #[cfg(not(feature = "serial-network"))]
    let mut host = Some(unsafe {
        Dwc::init(
            crate::memory::DEVICE_MEMORY as *mut Bounce,
            Some(network::pause),
        )?
    });
    #[cfg(not(feature = "serial-network"))]
    if let Some(controller) = host.as_mut() {
        if let Ok(route) = controller.root_route() {
            crate::usb_diagnosis::with_log(|log| {
                let speed = crate::usb_diagnosis::speed_code(route.speed);
                log.event(
                    crate::usb_diagnosis::time_ms(),
                    format_args!("controller start speed={speed}"),
                )
            });
        }
    }
    #[cfg(feature = "serial-network")]
    let mut host = unsafe {
        Dwc::init(
            crate::memory::DEVICE_MEMORY as *mut Bounce,
            Some(network::pause),
        )
    }
    .ok();
    #[cfg(not(feature = "serial-network"))]
    initialize(host.as_mut().unwrap(), service)?;
    #[cfg(feature = "serial-network")]
    if let Some(controller) = host.as_mut() {
        if let Err(error) = initialize(controller, service) {
            crate::usb_diagnosis::with_log(|log| {
                log.event(
                    crate::usb_diagnosis::time_ms(),
                    format_args!("initialize error={error:?}"),
                )
            });
            host = None;
            service.controller_restart();
        }
    }
    let mut state = RoundState::new();
    let mut network = match mac {
        Some(mac) => connect_network(host.as_mut(), &mut *service, mac)?,
        None => None,
    };
    state.last_link_ms = now_ms();

    loop {
        if let Some(controller) = host.as_mut() {
            controller.renew();
        }
        let round_result = run_round(host.as_mut(), service, &mut network, &mut state, mac);
        if let Some(controller) = host.as_mut() {
            let nak = core::mem::take(&mut controller.nak);
            let nyet = core::mem::take(&mut controller.nyet);
            if nak != 0 || nyet != 0 {
                crate::usb_diagnosis::with_log(|log| {
                    log.nak = log.nak.saturating_add(nak);
                    log.nyet = log.nyet.saturating_add(nyet);
                });
            }
        }
        let now = now_ms();
        let dirty = crate::usb_diagnosis::with_log(|log| log.dirty());
        if (now >= started_ms + 10_000 && *last_publish_ms == 0)
            || (dirty && now >= *last_publish_ms + 1_000)
        {
            crate::usb_diagnosis::publish();
            crate::usb_diagnosis::with_log(|log| log.clear_dirty());
            *last_publish_ms = now;
        }
        #[cfg(feature = "usb-diagnosis")]
        if now >= started_ms + 12_000
            && state.link != mantos_core::net::stack::Link::Up
        {
            show_diagnosis();
        }
        round_result?;
        if state.busy {
            // The readers of the frames run now, not at the next tick.
            sched::yield_now();
        } else {
            sched::wait_event(1);
        }
    }
}

/// The single USB/network thread. A controller or hub failure restarts everything.
pub extern "C" fn thread() {
    static mut SERVICE: Service = Service::new();
    let mac = network::configured_mac();
    let service = unsafe { &mut *core::ptr::addr_of_mut!(SERVICE) };
    let started_ms = now_ms();
    let mut last_publish_ms = 0;
    loop {
        crate::usb_watchdog::progress();
        let result = run(mac, service, started_ms, &mut last_publish_ms);
        if result.is_err() {
            crate::usb_diagnosis::with_log(|log| {
                log.restart(
                    crate::usb_diagnosis::time_ms(),
                    match result {
                        Err(error) => match error {
                            Error::Timeout => "timeout",
                            Error::Disconnected => "disconnected",
                            Error::Stall => "stall",
                            Error::Transfer => "transfer",
                            Error::Descriptor => "descriptor",
                            Error::Unsupported => "unsupported",
                            Error::Buffer => "buffer",
                            Error::Link => "link",
                        },
                        Ok(()) => "unknown",
                    },
                )
            });
            #[cfg(feature = "usb-diagnosis")]
            if now_ms() >= started_ms + 12_000 {
                show_diagnosis();
            }
            service.controller_restart();
            set_link(Link::Missing);
            network::sleep(RESTART_TICKS);
        }
    }
}
