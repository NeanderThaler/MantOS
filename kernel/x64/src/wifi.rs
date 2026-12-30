//! Wi-Fi: the calls 84 to 87 and the thread which uses the stick's firmware.
//!
//! A call only notes what is wanted and reads what is known, so no program
//! waits for the radio. The thread does the work.

#[cfg(qca_firmware)]
use core::fmt::Write;
use core::mem::offset_of;
#[cfg(qca_firmware)]
use core::sync::atomic::{AtomicBool, Ordering};

#[cfg(qca_firmware)]
use mantos_core::blocks::order_for;
use mantos_core::net::wpa::wipe;
use mantos_core::runtime::Target;
use mantos_core::sched::EVENT_OTHER;
use mantos_core::switching::Threads;
use mantos_core::wifi::{
    WifiCredentials, WifiNetwork, WifiStatus, SECURITY_WPA2_PSK, STATE_CONNECTED, STATE_CONNECTING,
    STATE_ERROR, STATE_IDLE, STATE_SCANNING, STATE_UNAVAILABLE,
};
#[cfg(qca_firmware)]
use mantos_core::wifi::{ERROR_DEVICE, ERROR_LINK_LOST};
use mantos_core::wifi_control::{Command, Control, KEPT};
use mantos_core::wifi_driver_abi::*;

#[cfg(qca_firmware)]
use qca9377::client::Service;
#[cfg(qca_firmware)]
use qca9377::session::Session;
use qca9377::station::MAX_NETWORKS;
#[cfg(qca_firmware)]
use qca9377::station::{Network, Networks, Station};

use crate::drivers::timer;
use crate::drivers::xhci;
#[cfg(qca_firmware)]
use crate::drivers::xhci::QcaTransport;
#[cfg(qca_firmware)]
use crate::fault::Console;
#[cfg(qca_firmware)]
use crate::process::physical;
use crate::process::Pc;
#[cfg(qca_firmware)]
use crate::random;
use crate::sched;

const _: () = assert!(KEPT == MAX_NETWORKS);
/// The name of the module which may be the driver instead of the kernel.
const MODULE: &str = "wifi";

/// What a station works with. It is too large for the kernel image, so it gets
/// pages of its own once the firmware runs.
#[cfg(qca_firmware)]
struct Buffers {
    frame: [u8; 4096],
    messages: [[u8; 4096]; 4],
    networks: Networks,
}

/// The firmware of the stick. Only the holder of `DRIVER_TAKEN` uses it.
#[cfg(qca_firmware)]
struct Driver {
    session: Option<Session<'static, QcaTransport>>,
}

#[cfg(qca_firmware)]
static DRIVER_TAKEN: AtomicBool = AtomicBool::new(false);
#[cfg(qca_firmware)]
static mut DRIVER: Driver = Driver { session: None };

/// The one lock of the driver and of the buffers which its station borrows.
/// The console's `wifi` command and the Wi-Fi thread both take it.
#[cfg(qca_firmware)]
fn driver<R>(operation: impl FnOnce(&mut Driver) -> R) -> R {
    while DRIVER_TAKEN.swap(true, Ordering::Acquire) {
        sched::yield_now();
    }
    // SAFETY: The lock is held until the operation has returned.
    let result = operation(unsafe { &mut *core::ptr::addr_of_mut!(DRIVER) });
    DRIVER_TAKEN.store(false, Ordering::Release);
    result
}

/// What the calls see; guarded by disabled interrupts.
static mut CONTROL: Control = Control::new();

fn locked<R>(operation: impl FnOnce(&mut Control) -> R) -> R {
    let saved = sched::interrupt_save();
    // SAFETY: There is one processor, and nothing interrupts the operation.
    let result = operation(unsafe { &mut *core::ptr::addr_of_mut!(CONTROL) });
    sched::interrupt_restore(saved);
    result
}

/// Takes a request, unless one is being worked on.
fn request(state: u32, command: Command, credentials: Option<&WifiCredentials>) -> i64 {
    let result =
        locked(|control| control.request(state, command, credentials, timer::ticks()));
    if result == 0 {
        sched::notify(EVENT_OTHER);
    }
    result
}

pub fn scan() -> u64 {
    request(STATE_SCANNING, Command::Scan, None) as u64
}

/// Copies the latest scan, up to the caller's capacity.
pub fn networks(address: u64, capacity: u64) -> u64 {
    let (found, count) = locked(|control| control.networks(timer::ticks()));
    let count = count.min(KEPT).min(capacity.min(KEPT as u64) as usize);
    // SAFETY: The entries are plain bytes without gaps.
    let bytes = unsafe {
        core::slice::from_raw_parts(
            found.as_ptr().cast::<u8>(),
            count * core::mem::size_of::<WifiNetwork>(),
        )
    };
    if count != 0 && !<Pc as Target>::copy_to_user(address, bytes) {
        return -4i64 as u64;
    }
    count as u64
}

/// Takes the name and password of a WPA2 network.
pub fn connect(address: u64) -> u64 {
    let mut credentials = WifiCredentials::EMPTY;
    // SAFETY: The structure is plain bytes, and any bytes are valid for it.
    let bytes = unsafe {
        core::slice::from_raw_parts_mut(
            core::ptr::addr_of_mut!(credentials).cast::<u8>(),
            core::mem::size_of::<WifiCredentials>(),
        )
    };
    let valid = <Pc as Target>::copy_from_user(address, bytes)
        && (1..=credentials.ssid.len()).contains(&usize::from(credentials.ssid_length))
        && (8..=63).contains(&credentials.password_length)
        && credentials.security == SECURITY_WPA2_PSK;
    let result = if valid {
        request(STATE_CONNECTING, Command::Connect, Some(&credentials))
    } else {
        -1
    };
    wipe(&mut credentials.password);
    result as u64
}

pub fn status(address: u64) -> u64 {
    let status = locked(|control| control.status(timer::ticks()));
    // SAFETY: The structure is four words.
    let bytes = unsafe {
        core::slice::from_raw_parts(
            core::ptr::addr_of!(status).cast::<u8>(),
            core::mem::size_of::<WifiStatus>(),
        )
    };
    if <Pc as Target>::copy_to_user(address, bytes) {
        0
    } else {
        -4i64 as u64
    }
}

/// Answers the calls of the module, [`mantos_core::syscall::SYS_WIFI_DRIVER`].
#[inline(never)]
pub fn driver_call(address: u64) -> u64 {
    module_request(address).unwrap_or_else(|error| error) as u64
}

fn module_request(address: u64) -> Result<i64, i64> {
    let mut record = [0u8; size_of::<WifiDriverRequest>()];
    if !<Pc as Target>::copy_from_user(address, &mut record) {
        return Err(WIFI_DRIVER_INVALID);
    }
    // SAFETY: Every field of the record takes any bits.
    let request = unsafe { record.as_ptr().cast::<WifiDriverRequest>().read_unaligned() };
    if request.version != WIFI_DRIVER_VERSION {
        return Err(WIFI_DRIVER_INVALID);
    }
    // Only the module which the settings name gets the password.
    let pid = <Pc as Threads>::current_id();
    if xhci::device_module() != Some(MODULE) || !mantos_core::modules::runs::<Pc>(MODULE, pid) {
        return Err(WIFI_DRIVER_NOT_YOURS);
    }
    if request.operation == WIFI_DRIVER_ATTACH {
        return match locked(|control| control.attach(pid)) {
            true => Ok(0),
            false => Err(WIFI_DRIVER_BUSY),
        };
    }
    if locked(|control| control.owner()) != pid {
        return Err(WIFI_DRIVER_NOT_YOURS);
    }
    match request.operation {
        WIFI_DRIVER_TAKE => take_for_module(&request),
        WIFI_DRIVER_NETWORKS => publish_for_module(&request),
        WIFI_DRIVER_STATUS => {
            let WifiDriverRequest { serial, state, error, bssid, connected, .. } = request;
            let known = [STATE_IDLE, STATE_CONNECTED, STATE_ERROR, STATE_UNAVAILABLE];
            if !known.contains(&state) {
                return Err(WIFI_DRIVER_INVALID);
            }
            let active = (connected != 0).then_some(bssid);
            let changed = locked(|control| match serial {
                0 => control.report(state, error, active),
                _ => control.finish(serial, state, error, active),
            });
            if changed {
                sched::notify(EVENT_OTHER);
            }
            Ok(0)
        }
        _ => Err(WIFI_DRIVER_INVALID),
    }
}

#[inline(never)]
fn publish_for_module(request: &WifiDriverRequest) -> Result<i64, i64> {
    let count = request.length as usize;
    if count > KEPT {
        return Err(WIFI_DRIVER_INVALID);
    }
    let mut found = [WifiNetwork::EMPTY; KEPT];
    // SAFETY: The entries are plain bytes without gaps, and any bytes are valid
    // for them.
    let bytes = unsafe {
        core::slice::from_raw_parts_mut(
            found.as_mut_ptr().cast::<u8>(),
            count * size_of::<WifiNetwork>(),
        )
    };
    if count != 0 && !<Pc as Target>::copy_from_user(request.buffer, bytes) {
        return Err(WIFI_DRIVER_INVALID);
    }
    for network in &mut found[..count] {
        network.ssid_length = network.ssid_length.min(network.ssid.len() as u8);
    }
    locked(|control| control.publish(&found[..count]));
    Ok(0)
}

fn take_for_module(request: &WifiDriverRequest) -> Result<i64, i64> {
    let size = size_of::<WifiCredentials>();
    // Before the command is taken, so that it cannot get lost.
    if !<Pc as Target>::writable(request.buffer, size) {
        return Err(WIFI_DRIVER_INVALID);
    }
    let (command, serial, mut credentials) = locked(|control| control.take());
    let code = match command {
        Command::None => return Ok(0),
        Command::Scan => WIFI_COMMAND_SCAN,
        Command::Connect => WIFI_COMMAND_CONNECT,
    };
    let mut copied = true;
    if command == Command::Connect {
        // Field by field, so that no padding of the kernel's gets out.
        let mut bytes = [0; size_of::<WifiCredentials>()];
        let fields = [
            (offset_of!(WifiCredentials, ssid), &credentials.ssid[..]),
            (offset_of!(WifiCredentials, ssid_length), &[credentials.ssid_length]),
            (offset_of!(WifiCredentials, password), &credentials.password),
            (offset_of!(WifiCredentials, password_length), &[credentials.password_length]),
            (offset_of!(WifiCredentials, security), &credentials.security.to_le_bytes()),
        ];
        for (offset, field) in fields {
            bytes[offset..offset + field.len()].copy_from_slice(field);
        }
        copied = <Pc as Target>::copy_to_user(request.buffer, &bytes);
        wipe(&mut bytes);
    }
    wipe(&mut credentials.password);
    match copied {
        true => Ok(wifi_driver_command(code, serial)),
        false => Err(WIFI_DRIVER_INVALID),
    }
}

/// Called while a process ends: what a module knew and published is forgotten.
pub fn process_ended(id: u32) {
    if locked(|control| control.detach(id)) {
        sched::notify(EVENT_OTHER);
    }
}

/// The lines of the driver which do not go through a writer.
#[cfg(qca_firmware)]
fn report(line: core::fmt::Arguments) {
    let _ = Console.write_fmt(line);
}

#[cfg(qca_firmware)]
fn publish(session: &Session<'static, QcaTransport>) {
    let mut found = [WifiNetwork::EMPTY; KEPT];
    let count = session.found(&mut found);
    locked(|control| control.publish(&found[..count]));
}

/// Looks around. Errors are reported and returned.
#[cfg(qca_firmware)]
fn look(driver: &mut Driver) -> Result<(), i32> {
    let session = driver.session.as_mut().ok_or(ERROR_DEVICE)?;
    let result = session.look(&mut Console);
    publish(session);
    result
}

/// Connects with this password, which is wiped as soon as the key is derived.
#[cfg(qca_firmware)]
fn join(driver: &mut Driver, credentials: &mut WifiCredentials) -> Result<[u8; 6], i32> {
    let session = driver.session.as_mut().ok_or(ERROR_DEVICE)?;
    session.join(credentials, random::hardware_bytes, &mut Console)
}

/// Reads what the stick sends between requests.
#[cfg(qca_firmware)]
fn listen(driver: &mut Driver) {
    let Some(session) = driver.session.as_mut() else {
        return;
    };
    if session.listen(&mut Console) == Ok(true) {
        // The status says so by itself; a request which waits keeps its own state.
        locked(|control| control.report(STATE_ERROR, ERROR_LINK_LOST, None));
        sched::notify(EVENT_OTHER);
    }
}

/// Ends the work of the thread with this state.
#[cfg(qca_firmware)]
fn finish(serial: u32, state: u32, error: i32, active: Option<[u8; 6]>) {
    locked(|control| control.finish(serial, state, error, active));
    sched::notify(EVENT_OTHER);
}

#[cfg(qca_firmware)]
extern "C" fn thread() {
    loop {
        let (command, serial, mut credentials) = locked(|control| control.take());
        match command {
            Command::None => {
                driver(listen);
                sched::wait_event_kind(5, EVENT_OTHER);
            }
            Command::Scan => match driver(look) {
                Ok(()) => finish(serial, STATE_IDLE, 0, None),
                Err(error) => finish(serial, STATE_ERROR, error, None),
            },
            Command::Connect => match driver(|driver| join(driver, &mut credentials)) {
                Ok(bssid) => finish(serial, STATE_CONNECTED, 0, Some(bssid)),
                Err(error) => finish(serial, STATE_ERROR, error, None),
            },
        }
        wipe(&mut credentials.password);
    }
}

/// Scans again if the firmware already runs. `false` if it does not.
#[cfg(qca_firmware)]
pub fn rescan() -> bool {
    driver(|driver| {
        if driver.session.is_none() {
            return false;
        }
        let _ = look(driver);
        true
    })
}

/// Starts the interface of the firmware which has just been uploaded, looks
/// around and starts the Wi-Fi thread.
#[cfg(qca_firmware)]
pub fn start_station() {
    static mut TRANSPORT: QcaTransport = QcaTransport;
    static mut MESSAGE_SERVICES: [Service; 4] = [Service::Other(0); 4];
    static mut MESSAGE_LENGTHS: [usize; 4] = [0; 4];
    let started = driver(|driver| {
        if driver.session.is_some() {
            return false;
        }
        let Some(block) = physical::allocate_block(order_for(size_of::<Buffers>())) else {
            let _ = writeln!(Console, "wifi: no memory for the buffers");
            return false;
        };
        let buffers = block.cast::<Buffers>();
        // SAFETY: The block is large enough, aligned to a page, not used by
        // anything else and never given back. All zeroes are valid bytes, and
        // every entry of the list of networks is written, one at a time so
        // that no copy of the list is on the stack, before there is a
        // reference to it. Only the one station borrows these and the statics, and there is only
        // one, since it is created here under the lock while there is none.
        let (buffers, transport, services, lengths) = unsafe {
            core::ptr::write_bytes(block, 0, size_of::<Buffers>());
            let list = core::ptr::addr_of_mut!((*buffers).networks.list).cast::<Option<Network>>();
            (0..MAX_NETWORKS).for_each(|index| list.add(index).write(None));
            (
                &mut *buffers,
                &mut *core::ptr::addr_of_mut!(TRANSPORT),
                &mut *core::ptr::addr_of_mut!(MESSAGE_SERVICES),
                &mut *core::ptr::addr_of_mut!(MESSAGE_LENGTHS),
            )
        };
        let Buffers { frame, messages, networks } = buffers;
        let station =
            Station::start(transport, frame, messages, services, lengths, report, &mut Console)
                .and_then(|mut station| {
                    station.create()?;
                    Ok(station)
                });
        match station {
            Ok(station) => driver.session = Some(Session::new(station, networks)),
            Err(error) => {
                let _ = writeln!(Console, "wifi: {}", error.0);
                return false;
            }
        }
        let result = look(driver);
        let state = if result.is_ok() { STATE_IDLE } else { STATE_ERROR };
        locked(|control| control.report(state, result.err().unwrap_or(0), None));
        sched::notify(EVENT_OTHER);
        true
    });
    if started {
        sched::spawn(thread);
    }
}
