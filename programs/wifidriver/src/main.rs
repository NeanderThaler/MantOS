//! The module `wifi`: the driver of the USB Wi-Fi stick as a program of its own.
//! It answers calls 84 to 87 through the kernel; see
//! `#documentation/drivers.md`.
//!
//! The password of a network and the keys made from it are only in this memory,
//! are wiped after use and are never written anywhere.

#![no_std]
#![no_main]

use core::fmt::Write;
use core::panic::PanicInfo;

use mantos_core::net::wpa::wipe;
use mantos_core::wifi::{
    WifiCredentials, WifiNetwork, ERROR_LINK_LOST, STATE_CONNECTED, STATE_ERROR,
    STATE_IDLE, STATE_UNAVAILABLE,
};
use mantos_sdk as sdk;
use qca9377::boot;
use qca9377::client::Service as FirmwareService;
use qca9377::session::Session;
use qca9377::station::{Network, Networks, Station, MAX_NETWORKS};
use sdk::service::{Error, Service};
use sdk::usb::Device;
use sdk::wifi_driver::*;

mod files;
mod link;

use files::Files;
use link::{Alive, Link};

/// Ticks between two tries while something is missing.
const RETRY: u64 = 300;
/// Uploads which may fail one after the other before the module waits longer.
const TRIES: u32 = 3;
const LONG_RETRY: u64 = 60 * 100;

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    sdk::exit(1)
}

/// Writes whole lines, so that no other output gets into one.
struct Log {
    line: [u8; 160],
    length: usize,
}

impl Log {
    const fn new() -> Self {
        Self { line: [0; 160], length: 0 }
    }

    fn flush(&mut self) {
        sdk::write_str(core::str::from_utf8(&self.line[..self.length]).unwrap_or("?\n"));
        self.length = 0;
    }
}

impl Write for Log {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        for character in text.chars() {
            let mut bytes = [0; 4];
            let bytes = character.encode_utf8(&mut bytes).as_bytes();
            if self.length + bytes.len() > self.line.len() {
                self.flush();
            }
            self.line[self.length..self.length + bytes.len()].copy_from_slice(bytes);
            self.length += bytes.len();
            if character == '\n' {
                self.flush();
            }
        }
        Ok(())
    }
}

fn say(line: core::fmt::Arguments) {
    let mut log = Log::new();
    let _ = writeln!(log, "{line}");
}

/// The lines of the driver which do not go through a writer.
fn report(line: core::fmt::Arguments) {
    let _ = Log::new().write_fmt(line);
}

fn request(operation: u32) -> WifiDriverRequest {
    WifiDriverRequest { version: WIFI_DRIVER_VERSION, operation, ..Default::default() }
}

fn status(serial: u32, state: u32, error: i32, active: Option<[u8; 6]>) {
    let mut record = request(WIFI_DRIVER_STATUS);
    record.serial = serial;
    record.state = state;
    record.error = error;
    record.connected = active.is_some() as u8;
    record.bssid = active.unwrap_or_default();
    wifi_driver(&record);
}

fn publish(networks: &[WifiNetwork]) {
    let mut record = request(WIFI_DRIVER_NETWORKS);
    record.length = networks.len() as u32;
    record.buffer = networks.as_ptr() as u64;
    wifi_driver(&record);
}

/// Programs are told that there is no driver until the next upload works.
fn unavailable() {
    publish(&[]);
    status(0, STATE_UNAVAILABLE, 0, None);
}

/// Whether the manager asks the module to end.
#[must_use]
fn ending(alive: &mut Alive) -> bool {
    let mut message = [0; 64];
    alive.beat();
    match alive.service().receive(&mut message, 0) {
        // Nothing is asked of this service.
        Ok(request) => {
            let _ = request.reply(b"");
            false
        }
        Err(Error::Timeout) => false,
        Err(Error::Ended) => true,
        Err(_) => sdk::exit(1),
    }
}

/// Waits, while the manager is still served.
fn wait(alive: &mut Alive, ticks: u64) {
    let start = sdk::ticks();
    while sdk::ticks().wrapping_sub(start) < ticks {
        if ending(alive) {
            sdk::exit(0);
        }
        sdk::wait_event_kind(10, sdk::EVENT_OTHER);
    }
}

/// The device which `devices.yml` gives to this module, once it is there.
fn open(alive: &mut Alive) -> Device {
    let mut said = None;
    loop {
        match Device::open() {
            Ok(device) => return device,
            Err(error) => {
                if said != Some(error) {
                    say(format_args!("wifi: no stick yet (USB error {error})"));
                    said = Some(error);
                }
                wait(alive, RETRY);
            }
        }
    }
}

fn attach(alive: &mut Alive) {
    loop {
        match wifi_driver(&request(WIFI_DRIVER_ATTACH)) {
            0 => return,
            // The process which this one replaces has not ended yet.
            WIFI_DRIVER_BUSY => wait(alive, 20),
            error => {
                say(format_args!(
                    "wifi: the kernel does not take this module as driver ({error})"
                ));
                sdk::exit(1);
            }
        }
    }
}

fn load(alive: &mut Alive) -> Files {
    let mut said = false;
    loop {
        let problem = match files::load(&mut || alive.beat()) {
            Ok(files) => return files,
            Err(problem) => problem,
        };
        if !said {
            said = true;
            match problem {
                files::Error::Missing(path) => say(format_args!(
                    "wifi: {path} is missing; see the documentation of the Wi-Fi module"
                )),
                files::Error::Wrong(path) => {
                    say(format_args!("wifi: {path} is not the file it should be"))
                }
                files::Error::Memory => say(format_args!("wifi: no memory for the firmware")),
            }
        }
        wait(alive, RETRY);
    }
}

/// What a station works with. Only one station borrows it at a time.
struct Buffers {
    frame: [u8; 4096],
    messages: [[u8; 4096]; 4],
    services: [FirmwareService; 4],
    lengths: [usize; 4],
    networks: Networks,
}

static mut BUFFERS: Buffers = Buffers {
    frame: [0; 4096],
    messages: [[0; 4096]; 4],
    services: [FirmwareService::Other(0); 4],
    lengths: [0; 4],
    networks: Networks::new(),
};

fn publish_found(session: &Session<'_, Link>) {
    let mut found = [WifiNetwork::EMPTY; MAX_NETWORKS];
    let count = session.found(&mut found);
    publish(&found[..count]);
}

fn take(credentials: &mut WifiCredentials) -> (u32, u32) {
    let mut record = request(WIFI_DRIVER_TAKE);
    record.buffer = credentials as *mut WifiCredentials as u64;
    let taken = wifi_driver(&record).max(0);
    ((taken & 0xff) as u32, (taken >> 8) as u32)
}

/// Uploads the firmware and does what is asked until the stick fails. The stick
/// must have been reset just before.
fn drive(link: &mut Link, files: &Files) -> Result<(), ()> {
    let Some(firmware) = files.firmware() else {
        return Err(());
    };
    if let Err(error) = boot::start(link, &firmware, files.board) {
        say(format_args!("wifi: firmware not started: {error:?}"));
        return Err(());
    }
    say(format_args!("wifi: firmware started"));
    // SAFETY: Only the one thread of the module uses them, and the earlier
    // station is gone.
    let buffers = unsafe { &mut *core::ptr::addr_of_mut!(BUFFERS) };
    let Buffers { frame, messages, services, lengths, networks } = buffers;
    networks.list.fill(None::<Network>);
    let mut log = Log::new();
    let station = Station::start(link, frame, messages, services, lengths, report, &mut log)
        .and_then(|mut station| {
            station.create()?;
            Ok(station)
        });
    let station = match station {
        Ok(station) => station,
        Err(error) => {
            say(format_args!("wifi: {}", error.0));
            return Err(());
        }
    };
    let mut session = Session::new(station, networks);
    let first = session.look(&mut log);
    publish_found(&session);
    let state = if first.is_ok() { STATE_IDLE } else { STATE_ERROR };
    status(0, state, first.err().unwrap_or(0), None);
    loop {
        if ending(&mut session.station.transport().alive) {
            session.station.leave(&mut log);
            sdk::exit(0);
        }
        let mut credentials = WifiCredentials::EMPTY;
        match take(&mut credentials) {
            (WIFI_COMMAND_SCAN, serial) => {
                let result = session.look(&mut log);
                publish_found(&session);
                let state = if result.is_ok() { STATE_IDLE } else { STATE_ERROR };
                status(serial, state, result.err().unwrap_or(0), None);
            }
            (WIFI_COMMAND_CONNECT, serial) => {
                let result = session.join(&mut credentials, sdk::secure_random, &mut log);
                wipe(&mut credentials.password);
                match result {
                    Ok(bssid) => status(serial, STATE_CONNECTED, 0, Some(bssid)),
                    Err(error) => status(serial, STATE_ERROR, error, None),
                }
            }
            _ => {
                if session.listen(&mut log)? {
                    status(0, STATE_ERROR, ERROR_LINK_LOST, None);
                }
                sdk::wait_event_kind(5, sdk::EVENT_OTHER);
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn app_main() -> u64 {
    let mut name = [0u8; 32];
    let Some(length) = sdk::argument(0, &mut name) else {
        return 2;
    };
    let name = core::str::from_utf8(&name[..length]).unwrap_or("");
    let Ok(service) = Service::register_module(name) else {
        return 1;
    };
    let mut alive = Alive::new(service);
    attach(&mut alive);
    let files = load(&mut alive);
    let device = open(&mut alive);
    static mut LINK: Option<Link> = None;
    // SAFETY: Only this function uses it, and only the one thread runs it.
    let link = unsafe { (*core::ptr::addr_of_mut!(LINK)).insert(Link::new(device, alive)) };
    let mut failures = 0;
    loop {
        // Never an upload over firmware which already runs.
        if link.reset().is_ok() {
            let started = sdk::ticks();
            let _ = drive(link, &files);
            unavailable();
            // One which has run for a while does not count.
            if sdk::ticks().wrapping_sub(started) > LONG_RETRY {
                failures = 0;
            }
        }
        failures += 1;
        if link.gone {
            say(format_args!("wifi: the stick is gone"));
            let device = open(&mut link.alive);
            link.attached(device);
        }
        if failures == TRIES {
            say(format_args!(
                "wifi: the stick does not work; plug it in again if this goes on"
            ));
        }
        wait(&mut link.alive, if failures < TRIES { RETRY } else { LONG_RETRY });
    }
}
