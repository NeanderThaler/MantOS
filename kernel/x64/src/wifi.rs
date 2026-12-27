//! Wi-Fi: the calls 84 to 87 and the thread which uses the stick's firmware.
//!
//! A call only notes what is wanted and reads what is known, so no program
//! waits for the radio. The thread does the work.

use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering};

use mantos_core::blocks::order_for;
use mantos_core::net::wpa::{derive_pmk, wipe, Supplicant, WPA2_PSK_RSNE};
use mantos_core::runtime::Target;
use mantos_core::sched::EVENT_OTHER;
use mantos_core::wifi::{
    WifiCredentials, WifiNetwork, WifiStatus, ERROR_DEVICE, ERROR_LINK_LOST, ERROR_NO_ANSWER,
    ERROR_NO_NETWORK, ERROR_REFUSED, ERROR_UNSUPPORTED, ERROR_WRONG_PASSWORD, SECURITY_WPA2_PSK,
    STATE_CONNECTED, STATE_CONNECTING, STATE_ERROR, STATE_IDLE, STATE_SCANNING,
    STATE_UNAVAILABLE,
};

use qca9377::client::Service;
use qca9377::ieee80211::offers_wpa2_psk;
use qca9377::station::{
    may_transmit, Handshake, JoinError, Network, Networks, Station, MAX_NETWORKS,
};

use crate::drivers::xhci::QcaTransport;
use crate::fault::Console;
use crate::process::{physical, Pc};
use crate::random;
use crate::sched;

/// The capability bit of a network which wants a key.
const PRIVACY: u16 = 1 << 4;
/// Turns the signal to noise ratio of the firmware into a signal in dBm.
const NOISE_FLOOR: i16 = -95;

/// What a station works with. It is too large for the kernel image, so it gets
/// pages of its own once the firmware runs.
struct Buffers {
    frame: [u8; 4096],
    messages: [[u8; 4096]; 4],
    networks: Networks,
}

/// The firmware of the stick. Only the holder of `DRIVER_TAKEN` uses it.
struct Driver {
    station: Option<Station<'static, QcaTransport>>,
    networks: Option<&'static mut Networks>,
    /// The keys of the connection; dropping it wipes them.
    supplicant: Option<Supplicant>,
}

static DRIVER_TAKEN: AtomicBool = AtomicBool::new(false);
static mut DRIVER: Driver = Driver { station: None, networks: None, supplicant: None };

/// The nonce of the next handshake. Drawn before joining, as the supplicant
/// cannot be told that there is none.
static mut NONCE: [u8; 32] = [0; 32];

fn take_nonce(output: &mut [u8]) {
    // SAFETY: Only the holder of the driver draws and takes a nonce.
    let nonce = unsafe { &mut *core::ptr::addr_of_mut!(NONCE) };
    output.copy_from_slice(&nonce[..output.len()]);
    wipe(nonce);
}

/// The one lock of the driver and of the buffers which its station borrows.
/// The console's `wifi` command and the Wi-Fi thread both take it.
fn driver<R>(operation: impl FnOnce(&mut Driver) -> R) -> R {
    while DRIVER_TAKEN.swap(true, Ordering::Acquire) {
        sched::yield_now();
    }
    // SAFETY: The lock is held until the operation has returned.
    let result = operation(unsafe { &mut *core::ptr::addr_of_mut!(DRIVER) });
    DRIVER_TAKEN.store(false, Ordering::Release);
    result
}

#[derive(Clone, Copy)]
enum Command {
    None,
    Scan,
    /// With the name and password in `Control::credentials`.
    Connect,
}

/// What the calls see; guarded by disabled interrupts.
struct Control {
    status: WifiStatus,
    networks: [WifiNetwork; MAX_NETWORKS],
    command: Command,
    /// The one copy of a password which waits for the thread.
    credentials: WifiCredentials,
}

static mut CONTROL: Control = Control {
    status: WifiStatus { state: STATE_UNAVAILABLE, error: 0, count: 0, active: u32::MAX },
    networks: [WifiNetwork::EMPTY; MAX_NETWORKS],
    command: Command::None,
    credentials: WifiCredentials::EMPTY,
};

fn locked<R>(operation: impl FnOnce(&mut Control) -> R) -> R {
    let saved = sched::interrupt_save();
    // SAFETY: There is one processor, and nothing interrupts the operation.
    let result = operation(unsafe { &mut *core::ptr::addr_of_mut!(CONTROL) });
    sched::interrupt_restore(saved);
    result
}

/// Takes a request, unless one is being worked on.
fn request(state: u32, command: Command, credentials: Option<&WifiCredentials>) -> i64 {
    let result = locked(|control| {
        if control.status.state == STATE_UNAVAILABLE {
            return -1;
        }
        if matches!(control.status.state, STATE_SCANNING | STATE_CONNECTING)
            || !matches!(control.command, Command::None)
        {
            return -2;
        }
        control.status.state = state;
        control.status.error = 0;
        control.status.active = u32::MAX;
        control.command = command;
        if let Some(credentials) = credentials {
            control.credentials = *credentials;
        }
        0
    });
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
    let (found, count) = locked(|control| (control.networks, control.status.count as usize));
    let count = count.min(MAX_NETWORKS).min(capacity.min(MAX_NETWORKS as u64) as usize);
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
    let status = locked(|control| control.status);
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

/// What a scan has heard, as programs see it.
fn describe(network: &Network) -> WifiNetwork {
    let mut ssid = [0; 32];
    ssid[..network.ssid_length].copy_from_slice(&network.ssid[..network.ssid_length]);
    let channel = if network.frequency < 3000 {
        network.frequency.saturating_sub(2407) / 5
    } else {
        network.frequency.saturating_sub(5000) / 5
    };
    // Kinds of protection which the driver cannot use are not told apart.
    let security = if offers_wpa2_psk(&network.rsne[..network.rsne_length]) {
        SECURITY_WPA2_PSK
    } else if network.capabilities & PRIVACY != 0 {
        u32::MAX
    } else {
        0
    };
    WifiNetwork {
        ssid,
        bssid: network.bssid,
        ssid_length: network.ssid_length as u8,
        channel: channel as u8,
        rssi: network.snr.min(120) as i16 + NOISE_FLOOR,
        security,
    }
}

/// Ends the work of the thread with this state.
fn finish(state: u32, error: i32, active: Option<[u8; 6]>) {
    locked(|control| {
        control.status.state = state;
        control.status.error = error;
        let count = control.status.count as usize;
        control.status.active = active
            .and_then(|bssid| {
                control.networks[..count].iter().position(|known| known.bssid == bssid)
            })
            .map_or(u32::MAX, |index| index as u32);
    });
    sched::notify(EVENT_OTHER);
}

fn publish(networks: &Networks) {
    locked(|control| {
        let mut count = 0;
        for network in networks.list.iter().flatten() {
            control.networks[count] = describe(network);
            count += 1;
        }
        control.status.count = count as u32;
    });
}

/// The lines of the driver which do not go through a writer.
fn report(line: core::fmt::Arguments) {
    let _ = Console.write_fmt(line);
}

/// Looks around. Errors are reported and returned.
fn look(driver: &mut Driver) -> Result<(), i32> {
    let station = driver.station.as_mut().ok_or(ERROR_DEVICE)?;
    let networks = driver.networks.as_deref_mut().ok_or(ERROR_DEVICE)?;
    station.leave(&mut Console);
    driver.supplicant = None;
    networks.list.fill(None);
    let result = station.scan(networks, &mut Console);
    publish(networks);
    result.map_err(|error| {
        let _ = writeln!(Console, "wifi: {}", error.0);
        ERROR_DEVICE
    })
}

/// The access point of this name to use: 2.4 GHz first, then the strongest.
fn choose(networks: &Networks, name: &[u8]) -> Result<Network, i32> {
    let named = || {
        networks
            .list
            .iter()
            .flatten()
            .filter(|network| &network.ssid[..network.ssid_length] == name)
    };
    named()
        .filter(|network| {
            may_transmit(network.frequency)
                && offers_wpa2_psk(&network.rsne[..network.rsne_length])
        })
        .max_by_key(|network| (network.frequency < 3000, network.snr))
        .copied()
        .ok_or(if named().next().is_none() { ERROR_NO_NETWORK } else { ERROR_UNSUPPORTED })
}

/// Connects with this password, which is wiped as soon as the key is derived.
fn join(driver: &mut Driver, credentials: &mut WifiCredentials) -> Result<[u8; 6], i32> {
    let name = &credentials.ssid[..usize::from(credentials.ssid_length)];
    driver.supplicant = None;
    let network = choose(driver.networks.as_deref().ok_or(ERROR_DEVICE)?, name)?;
    let station = driver.station.as_mut().ok_or(ERROR_DEVICE)?;
    // Without random numbers the keys would not be secret.
    // SAFETY: As in `take_nonce`.
    if !random::hardware_bytes(unsafe { &mut *core::ptr::addr_of_mut!(NONCE) }) {
        let _ = writeln!(Console, "wifi: not joined, the processor gives no random numbers");
        return Err(ERROR_DEVICE);
    }
    let password = &credentials.password[..usize::from(credentials.password_length)];
    let mut key = derive_pmk(password, name).ok_or(ERROR_DEVICE)?;
    wipe(&mut credentials.password);
    driver.supplicant = Supplicant::new(
        key,
        station.address,
        network.bssid,
        &WPA2_PSK_RSNE,
        take_nonce as fn(&mut [u8]),
    );
    wipe(&mut key);
    let supplicant = driver.supplicant.as_mut().ok_or(ERROR_DEVICE)?;
    let joined = station.join(&network, &WPA2_PSK_RSNE, supplicant, &mut Console);
    if let Err(error) = joined {
        driver.supplicant = None;
        let _ = writeln!(Console, "wifi: not joined: {error:?}");
        return Err(match error {
            JoinError::NoAnswer => ERROR_NO_ANSWER,
            JoinError::Refused(_) => ERROR_REFUSED,
            JoinError::WrongPassword => ERROR_WRONG_PASSWORD,
            JoinError::Failed(_) => ERROR_DEVICE,
        });
    }
    Ok(network.bssid)
}

/// Reads what the stick sends between requests.
fn listen(driver: &mut Driver) {
    let Some(station) = driver.station.as_mut() else {
        return;
    };
    let handshake = driver.supplicant.as_mut().map(|keys| keys as &mut dyn Handshake);
    match station.listen(handshake, &mut Console) {
        Ok(Some(lost)) => {
            driver.supplicant = None;
            let _ = writeln!(Console, "wifi: connection lost: {lost:?}");
            link_lost();
        }
        Ok(None) => {}
        Err(error) => {
            let _ = writeln!(Console, "wifi: {}", error.0);
        }
    }
}

/// The status says so by itself; a request which waits keeps its own state.
fn link_lost() {
    locked(|control| {
        if control.status.state == STATE_CONNECTED {
            control.status.state = STATE_ERROR;
            control.status.error = ERROR_LINK_LOST;
            control.status.active = u32::MAX;
        }
    });
    sched::notify(EVENT_OTHER);
}

fn take_command() -> (Command, WifiCredentials) {
    locked(|control| {
        let taken = (control.command, control.credentials);
        wipe(&mut control.credentials.password);
        control.command = Command::None;
        taken
    })
}

extern "C" fn thread() {
    loop {
        let (command, mut credentials) = take_command();
        match command {
            Command::None => {
                driver(listen);
                sched::wait_event_kind(5, EVENT_OTHER);
            }
            Command::Scan => match driver(look) {
                Ok(()) => finish(STATE_IDLE, 0, None),
                Err(error) => finish(STATE_ERROR, error, None),
            },
            Command::Connect => match driver(|driver| join(driver, &mut credentials)) {
                Ok(bssid) => finish(STATE_CONNECTED, 0, Some(bssid)),
                Err(error) => finish(STATE_ERROR, error, None),
            },
        }
        wipe(&mut credentials.password);
    }
}

/// Scans again if the firmware already runs. `false` if it does not.
pub fn rescan() -> bool {
    driver(|driver| {
        if driver.station.is_none() {
            return false;
        }
        let _ = look(driver);
        true
    })
}

/// Starts the interface of the firmware which has just been uploaded, looks
/// around and starts the Wi-Fi thread.
pub fn start_station() {
    static mut TRANSPORT: QcaTransport = QcaTransport;
    static mut MESSAGE_SERVICES: [Service; 4] = [Service::Other(0); 4];
    static mut MESSAGE_LENGTHS: [usize; 4] = [0; 4];
    let started = driver(|driver| {
        if driver.station.is_some() {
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
        driver.networks = Some(networks);
        let station =
            Station::start(transport, frame, messages, services, lengths, report, &mut Console)
                .and_then(|mut station| {
                    station.create()?;
                    Ok(station)
                });
        match station {
            Ok(station) => driver.station = Some(station),
            Err(error) => {
                let _ = writeln!(Console, "wifi: {}", error.0);
                return false;
            }
        }
        let result = look(driver);
        finish(
            if result.is_ok() { STATE_IDLE } else { STATE_ERROR },
            result.err().unwrap_or(0),
            None,
        );
        true
    });
    if started {
        sched::spawn(thread);
    }
}
