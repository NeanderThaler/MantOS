//! Wi-Fi: the calls 84 to 87, which the module `wifi` answers through call 140.
//!
//! A call only notes what is wanted and reads what is known, so no program
//! waits for the radio. The driver is not part of the kernel.

use core::fmt::Write;
use core::mem::offset_of;

use mantos_core::net::wpa::wipe;
use mantos_core::runtime::Target;
use mantos_core::sched::EVENT_OTHER;
use mantos_core::switching::Threads;
use mantos_core::wifi::{
    WifiCredentials, WifiNetwork, WifiStatus, SECURITY_WPA2_PSK, STATE_CONNECTED, STATE_CONNECTING,
    STATE_ERROR, STATE_IDLE, STATE_SCANNING, STATE_UNAVAILABLE,
};
use mantos_core::wifi_control::{Command, Control, KEPT};
use mantos_core::wifi_driver_abi::*;

use crate::drivers::timer;
use crate::drivers::xhci;
use crate::fault::Console;
use crate::process::Pc;
use crate::sched;

/// The name of the module which is the driver.
const MODULE: &str = "wifi";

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

/// The command `wifi` of the kernel's shell.
pub fn command() {
    let line = match scan() as i64 {
        0 => "wifi: looking for networks",
        -2 => "wifi: busy; try again",
        _ => "wifi: no driver is ready; see the commands module and log",
    };
    let _ = writeln!(Console, "{line}");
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
