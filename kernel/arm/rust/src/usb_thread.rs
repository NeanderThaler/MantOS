//! One thread owns the USB controller, its optional network function and HID.

use core::fmt::Write;
#[cfg(feature = "usb-diagnosis")]
use core::sync::atomic::AtomicBool;
use core::sync::atomic::{AtomicU32, Ordering};

use mantos_core::net::stack::Link;
#[cfg(feature = "serial-network")]
use mantos_core::Ethernet;
use mantos_core::EthernetError;
use mantos_core::usb_volume::Generation;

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
const REQUEST_EMPTY: u32 = 0;
const REQUEST_BUSY: u32 = 1;
const REQUEST_RUNNING: u32 = 2;
const REQUEST_DONE: u32 = 3;
const REQUEST_CANCEL: u32 = 4;
const REQUEST_TIMEOUT_MS: u64 = 7000;
const MAX_SECTORS: usize = 16;

struct StorageRequest {
    owner: u32,
    generation: u32,
    write: bool,
    sync: bool,
    lba: u64,
    sectors: usize,
    result: Result<(), Error>,
}

static REQUEST_STATE: AtomicU32 = AtomicU32::new(REQUEST_EMPTY);
static CANCELLED_OWNER: AtomicU32 = AtomicU32::new(0);
static STORAGE_EPOCH: AtomicU32 = AtomicU32::new(0);
static STORAGE_SECTORS: AtomicU32 = AtomicU32::new(0);
pub static STORAGE_STATE: Generation = Generation::new();
static mut STORAGE_REQUEST: StorageRequest = StorageRequest {
    owner: 0,
    generation: 0,
    write: false,
    sync: false,
    lba: 0,
    sectors: 0,
    result: Ok(()),
};
static mut STORAGE_BUFFER: [u8; MAX_SECTORS * 512] = [0; MAX_SECTORS * 512];

fn submit_storage_one(write: bool, sync: bool, lba: u64, buffer: &mut [u8]) -> Result<(), Error> {
    let owner = sched::current_owner();
    if CANCELLED_OWNER.load(Ordering::Acquire) == owner {
        return Err(Error::Disconnected);
    }
    let Some(generation) = STORAGE_STATE.generation() else {
        return Err(Error::Disconnected);
    };
    if STORAGE_SECTORS.load(Ordering::Acquire) == 0 {
        return Err(Error::Disconnected);
    }
    if sync && !buffer.is_empty() {
        return Err(Error::Buffer);
    }
    if !sync && buffer.len() != 512 {
        return Err(Error::Buffer);
    }
    if REQUEST_STATE
        .compare_exchange(
            REQUEST_EMPTY,
            REQUEST_BUSY,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return Err(Error::Transfer);
    }
    let request = unsafe { &mut *core::ptr::addr_of_mut!(STORAGE_REQUEST) };
    request.owner = owner;
    request.write = write;
    request.sync = sync;
    request.generation = generation;
    request.lba = lba;
    request.sectors = buffer.len() / 512;
    request.result = Ok(());
    if !sync {
        let destination = unsafe { &mut *core::ptr::addr_of_mut!(STORAGE_BUFFER) };
        destination[..buffer.len()].copy_from_slice(buffer);
    }
    sched::notify();
    let started = now_ms();
    loop {
        match REQUEST_STATE.load(Ordering::Acquire) {
            REQUEST_DONE => {
                let result = if CANCELLED_OWNER.load(Ordering::Acquire) == request.owner
                    || STORAGE_STATE.generation() != Some(request.generation)
                {
                    Err(Error::Disconnected)
                } else {
                    request.result
                };
                if !sync && result.is_ok() {
                    buffer.copy_from_slice(&unsafe { &*core::ptr::addr_of!(STORAGE_BUFFER) }[..buffer.len()]);
                }
                REQUEST_STATE.store(REQUEST_EMPTY, Ordering::Release);
                return result;
            }
            REQUEST_RUNNING | REQUEST_BUSY | REQUEST_CANCEL => {
                if now_ms().saturating_sub(started) >= REQUEST_TIMEOUT_MS {
                    REQUEST_STATE.store(REQUEST_CANCEL, Ordering::Release);
                    sched::notify();
                    while REQUEST_STATE.load(Ordering::Acquire) != REQUEST_DONE {
                        if now_ms().saturating_sub(started) >= REQUEST_TIMEOUT_MS + 1000 {
                            // The USB thread still owns the static buffer. A later
                            // request fails instead of sharing it with this caller.
                            return Err(Error::Timeout);
                        }
                        sched::wait_event(1);
                    }
                    let result = request.result;
                    REQUEST_STATE.store(REQUEST_EMPTY, Ordering::Release);
                    return result;
                }
                sched::wait_event(1);
            }
            _ => return Err(Error::Transfer),
        }
    }
}

fn submit_storage(write: bool, sync: bool, lba: u64, buffer: &mut [u8]) -> Result<(), Error> {
    let count = if sync { 1 } else { buffer.len() / 512 };
    if count == 0 || count > MAX_SECTORS || (!sync && buffer.len() != count * 512) {
        return Err(Error::Buffer);
    }
    for index in 0..count {
        let offset = index * 512;
        let current = if sync {
            &mut []
        } else {
            &mut buffer[offset..offset + 512]
        };
        let current_lba = lba.checked_add(index as u64).ok_or(Error::Buffer)?;
        submit_storage_one(write, sync, current_lba, current)?;
    }
    Ok(())
}

pub fn read_sectors(lba: u64, buffer: &mut [u8]) -> Result<(), Error> {
    submit_storage(false, false, lba, buffer)
}

pub fn sector_count() -> u64 {
    u64::from(STORAGE_SECTORS.load(Ordering::Acquire))
}

pub fn write_sectors(lba: u64, buffer: &[u8]) -> Result<(), Error> {
    if buffer.is_empty() || buffer.len() > MAX_SECTORS * 512 || buffer.len() % 512 != 0 {
        return Err(Error::Buffer);
    }
    for (index, chunk) in buffer.chunks(512).enumerate() {
        let mut copy = [0; 512];
        copy.copy_from_slice(chunk);
        let current_lba = lba.checked_add(index as u64).ok_or(Error::Buffer)?;
        submit_storage_one(true, false, current_lba, &mut copy)?;
    }
    Ok(())
}

pub fn synchronize(lba: u64) -> Result<(), Error> {
    submit_storage(false, true, lba, &mut [])
}

fn claim_storage_request() -> bool {
    REQUEST_STATE
        .compare_exchange(
            REQUEST_BUSY,
            REQUEST_RUNNING,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_ok()
}

fn finish_storage_request(result: Result<(), Error>) {
    let request = unsafe { &mut *core::ptr::addr_of_mut!(STORAGE_REQUEST) };
    request.result = if CANCELLED_OWNER.load(Ordering::Acquire) == request.owner {
        Err(Error::Disconnected)
    } else {
        result
    };
    REQUEST_STATE.store(REQUEST_DONE, Ordering::Release);
    sched::notify();
}

pub fn is_cancelled(owner: u32) -> bool {
    CANCELLED_OWNER.load(Ordering::Acquire) == owner
}

pub fn mark_cancelled(owner: u32) {
    CANCELLED_OWNER.store(owner, Ordering::Release);
    let state = REQUEST_STATE.load(Ordering::Acquire);
    if matches!(state, REQUEST_BUSY | REQUEST_RUNNING) {
        let request = unsafe { &*core::ptr::addr_of!(STORAGE_REQUEST) };
        if request.owner == owner {
            REQUEST_STATE.store(REQUEST_CANCEL, Ordering::Release);
        }
    }
    sched::notify();
}

pub fn clear_cancelled(owner: u32) {
    let _ = CANCELLED_OWNER.compare_exchange(
        owner,
        0,
        Ordering::AcqRel,
        Ordering::Acquire,
    );
}

fn cancel_storage_request() {
    let state = REQUEST_STATE.load(Ordering::Acquire);
    if matches!(state, REQUEST_RUNNING | REQUEST_BUSY)
        && REQUEST_STATE
            .compare_exchange(state, REQUEST_CANCEL, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        finish_storage_request(Err(Error::Disconnected));
    }
}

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

#[cfg(feature = "usb-files-test")]
pub fn now_ms_for_test() -> u64 {
    now_ms()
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
            match crate::enumerate::ethernet_and_hub(host) {
                Ok((device, descriptor)) => {
                    host.renew();
                    service.set_network(device);
                    let hub = crate::discovery::HubInfo {
                        address: 1,
                        ports: descriptor[2],
                        power_on_to_power_good: descriptor[5],
                    };
                    service.attach_hub(hub, 2);
                }
                Err(Error::Unsupported) => {
                    host.renew();
                    let info = enumerate_device(host, route, 1)?;
                    service.attach_direct(&info)?;
                }
                Err(error) => return Err(error),
            }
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

fn service_storage<H: Host>(host: &mut H, service: &mut Service, now_ms: u64) {
    let epoch = service.storage_epoch();
    if epoch != STORAGE_EPOCH.load(Ordering::Acquire) {
        STORAGE_EPOCH.store(epoch, Ordering::Release);
        STORAGE_STATE.remove();
        STORAGE_SECTORS.store(0, Ordering::Release);
        if matches!(REQUEST_STATE.load(Ordering::Acquire), REQUEST_BUSY | REQUEST_RUNNING) {
            finish_storage_request(Err(Error::Disconnected));
        }
        return;
    }
    let sector_count = service
        .storage()
        .map(|storage| storage.sector_count().min(u64::from(u32::MAX)) as u32)
        .unwrap_or(0);
    STORAGE_SECTORS.store(sector_count, Ordering::Release);
    if sector_count == 0 {
        STORAGE_STATE.remove();
    } else if STORAGE_STATE.generation().is_none() {
        STORAGE_STATE.attach();
    }
    if REQUEST_STATE.load(Ordering::Acquire) == REQUEST_CANCEL {
        finish_storage_request(Err(Error::Disconnected));
        return;
    }
    let claimed = claim_storage_request();
    if !claimed && REQUEST_STATE.load(Ordering::Acquire) != REQUEST_RUNNING {
        return;
    }
    let request = unsafe { &mut *core::ptr::addr_of_mut!(STORAGE_REQUEST) };
    let write = request.write;
    let sync = request.sync;
    let lba = request.lba;
    let sectors = request.sectors;
    if claimed {
        if STORAGE_STATE.generation() != Some(request.generation) {
            finish_storage_request(Err(Error::Disconnected));
            return;
        }
        let Some(storage) = service.storage() else {
            finish_storage_request(Err(Error::Disconnected));
            return;
        };
        let result = if sync {
            storage.start(crate::usb_storage::Request::Sync, lba, 0)
        } else if write {
            storage.start(crate::usb_storage::Request::Write, lba, sectors * 512)
        } else {
            storage.start(crate::usb_storage::Request::Read, lba, sectors * 512)
        };
        if let Err(error) = result {
            finish_storage_request(Err(error));
            return;
        }
    }
    let Some(storage) = service.storage() else {
        finish_storage_request(Err(Error::Disconnected));
        return;
    };
    let buffer = unsafe { &mut *core::ptr::addr_of_mut!(STORAGE_BUFFER) };
    let length = if sync { 0 } else { sectors * 512 };
    match storage.step(host, &mut buffer[..length], now_ms) {
        Ok(crate::usb_storage::Progress::CommandDone) => finish_storage_request(Ok(())),
        Ok(crate::usb_storage::Progress::CommandFailed) => {
            finish_storage_request(Err(Error::Transfer));
        }
        Ok(_) => {}
        Err(error) => {
            service.drop_storage();
            STORAGE_SECTORS.store(0, Ordering::Release);
            finish_storage_request(Err(error));
        }
    }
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
    let storage_busy = service.storage().is_some_and(|storage| storage.busy());
    let mut stack = StackRound { frames: false };
    let result = usb_service::round(host.as_deref_mut(), service, network, &mut stack, state, now);
    if let Some(controller) = host.as_deref_mut() {
        service_storage(controller, service, now);
    }
    if storage_busy || service.storage().is_some_and(|storage| storage.busy()) {
        state.busy = true;
    }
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

#[cfg(feature = "usb-storage-write")]
#[no_mangle]
pub static USB_STORAGE_DIAGNOSTIC: AtomicU32 = AtomicU32::new(0);

#[cfg(feature = "usb-storage-write")]
pub extern "C" fn storage_diagnostic() {
    use core::fmt::Write;
    let started = now_ms();
    loop {
        let sectors = STORAGE_SECTORS.load(Ordering::Acquire);
        if sectors > 1 {
            let middle = u64::from(sectors / 2);
            let mut original = [0; 512];
            let mut pattern = [0; 512];
            for (index, byte) in pattern.iter_mut().enumerate() {
                *byte = (index as u8).wrapping_mul(37) ^ 0xa5;
            }
            let result = read_sectors(0, &mut original)
                .and_then(|_| write_sectors(middle, &pattern))
                .and_then(|_| synchronize(middle))
                .and_then(|_| {
                    let mut check = [0; 512];
                    read_sectors(middle, &mut check)?;
                    if check == pattern {
                        Ok(())
                    } else {
                        Err(Error::Transfer)
                    }
                });
            let (status, text) = match result {
                Ok(()) => (1, "passed"),
                Err(_) => (3, "failed"),
            };
            USB_STORAGE_DIAGNOSTIC.store(status, Ordering::Release);
            crate::usb_diagnosis::with_output(|bytes| crate::console::write(bytes));
            let _ = writeln!(crate::console::Console, "USB storage diagnostic: {text}");
            return;
        }
        if now_ms().saturating_sub(started) >= 15_000 {
            USB_STORAGE_DIAGNOSTIC.store(2, Ordering::Release);
            crate::usb_diagnosis::with_output(|bytes| crate::console::write(bytes));
            let _ = writeln!(crate::console::Console, "USB storage diagnostic: no stick");
            return;
        }
        sched::wait_event(10);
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
            cancel_storage_request();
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
