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
mod probe;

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

fn adapter_result<T>(operation: &str, result: Result<T, i64>) -> Result<T, ()> {
    result.map_err(|error| {
        say(format_args!("wifi: network adapter {operation} failed: {error}"));
    })
}

struct PendingTx {
    bytes: [u8; sdk::net_adapter::NET_ADAPTER_MAX_BATCH],
    offset: usize,
    count: usize,
}

#[derive(Default)]
struct Handoff {
    taken: u32,
    dhcp_tx: u32,
    delivered: u32,
}

fn dhcp_client_frame(frame: &[u8]) -> bool {
    if frame.get(12..14) != Some(&[8, 0]) || frame.get(23) != Some(&17) {
        return false;
    }
    let Some(&version_ihl) = frame.get(14) else { return false };
    if version_ihl >> 4 != 4 || version_ihl & 15 < 5 {
        return false;
    }
    let udp = 14 + 4 * usize::from(version_ihl & 15);
    frame.get(udp..udp + 4) == Some(&[0, 68, 0, 67])
}

fn exchange_frames(
    session: &mut Session<'_, Link>,
    adapter: Option<&sdk::net_adapter::Adapter>,
    tx: &mut PendingTx,
    counts: &mut Handoff,
    probe: &mut probe::Probe,
    log: &mut Log,
) -> Result<bool, ()> {
    use sdk::net_adapter::{
        encode_frame, NET_ADAPTER_LENGTH_BYTES, NET_ADAPTER_MAX_FRAME, NET_ADAPTER_NO_ADAPTER,
    };

    let mut record = [0; NET_ADAPTER_LENGTH_BYTES + NET_ADAPTER_MAX_FRAME];
    let mut received = Ok(());
    let private_stack = probe::stack();
    let lost = session.poll_ethernet(log, |frame| {
        if probe.active() {
            probe.receive(private_stack, frame);
        }
        let Some(adapter) = adapter else { return };
        if received.is_err() {
            return;
        }
        let Some(length) = encode_frame(&mut record, frame) else {
            say(format_args!("wifi: invalid Ethernet frame from radio"));
            received = Err(());
            return;
        };
        received = match adapter.deliver(&record[..length]) {
            Ok(1) => {
                counts.delivered = counts.delivered.saturating_add(1);
                Ok(())
            }
            Err(NET_ADAPTER_NO_ADAPTER) => Ok(()),
            Ok(_) => {
                say(format_args!("wifi: unexpected adapter receive count"));
                Err(())
            }
            Err(error) => adapter_result("deliver", Err(error)),
        };
    })?;
    received?;
    if lost {
        return Ok(true);
    }
    if probe.active() {
        probe.poll(private_stack);
        if probe.active() && session.ethernet_tx_ready() {
            if let Some(frame) = private_stack.frame_to_send() {
                if session.send_ethernet(frame).is_ok() {
                    private_stack.frame_sent();
                    probe.transmitted();
                }
            }
        }
    }
    let Some(adapter) = adapter else { return Ok(false) };
    if tx.count == 0 && session.ethernet_tx_ready() {
        tx.offset = 0;
        match adapter.take(&mut tx.bytes) {
            Ok(count) => {
                tx.count = count;
                counts.taken = counts.taken.saturating_add(count as u32);
            }
            Err(NET_ADAPTER_NO_ADAPTER) => {}
            Err(error) => adapter_result("take", Err(error))?,
        }
    }
    while tx.count != 0 && session.ethernet_tx_ready() {
        let Some(([lo, hi], rest)) = tx.bytes[tx.offset..].split_first_chunk::<2>() else {
            say(format_args!("wifi: truncated record from network adapter"));
            return Err(());
        };
        let length = usize::from(u16::from_le_bytes([*lo, *hi]));
        let Some(frame) = rest.get(..length) else {
            say(format_args!("wifi: invalid Ethernet frame from network adapter"));
            return Err(());
        };
        if dhcp_client_frame(frame) {
            counts.dhcp_tx = counts.dhcp_tx.saturating_add(1);
        }
        session.send_ethernet(frame)?;
        tx.offset += NET_ADAPTER_LENGTH_BYTES + length;
        tx.count -= 1;
    }
    Ok(false)
}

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
    let mut adapter = None;
    let mut counts = Handoff::default();
    let mut probe = probe::Probe::new();
    let mut private_trial = false;
    let mut failover_trial = false;
    let mut last_diag = sdk::ticks().wrapping_sub(500);
    let mut last_sample = None;
    let mut gtk_octet_reported = [0; 4];
    let mut gtk_pn_reported = [false; 4];
    let mut qcacld_reported = [false; 2];
    static mut TX: PendingTx = PendingTx {
        bytes: [0; sdk::net_adapter::NET_ADAPTER_MAX_BATCH],
        offset: 0,
        count: 0,
    };
    // SAFETY: As with BUFFERS, only this module thread accesses TX.
    let tx = unsafe { &mut *core::ptr::addr_of_mut!(TX) };
    tx.count = 0;
    let first = session.look(&mut log);
    publish_found(&session);
    let state = if first.is_ok() { STATE_IDLE } else { STATE_ERROR };
    status(0, state, first.err().unwrap_or(0), None);
    loop {
        if ending(&mut session.station.transport().alive) {
            drop(adapter.take());
            session.station.leave(&mut log);
            sdk::exit(0);
        }
        let mut credentials = WifiCredentials::EMPTY;
        match take(&mut credentials) {
            (WIFI_COMMAND_SCAN, serial) => {
                probe = probe::Probe::new();
                private_trial = false;
                failover_trial = false;
                session.station.private_rx_trial(false);
                drop(adapter.take());
                tx.count = 0;
                let result = session.look(&mut log);
                publish_found(&session);
                let state = if result.is_ok() { STATE_IDLE } else { STATE_ERROR };
                status(serial, state, result.err().unwrap_or(0), None);
            }
            (WIFI_COMMAND_CONNECT, serial) => {
                probe = probe::Probe::new();
                private_trial = false;
                failover_trial = false;
                session.station.private_rx_trial(false);
                drop(adapter.take());
                tx.count = 0;
                let result = session.join(&mut credentials, sdk::secure_random, &mut log);
                wipe(&mut credentials.password);
                match result {
                    Ok(bssid) => {
                        let mut marker = [0; 24];
                        failover_trial = files.trial_identity
                            && sdk::read_file_range("/tmp/qca-failover-trial", 0, &mut marker)
                                .is_some_and(|n| marker.get(..n) == Some(b"avm-hl-failover-v1\n"));
                        if !failover_trial {
                            private_trial = probe.arm(session.station.address, files.trial_identity);
                        }
                        session.station.private_rx_trial(private_trial || failover_trial);
                        if !private_trial {
                            let network = adapter_result(
                                "attach",
                                sdk::net_adapter::Adapter::attach(session.station.address),
                            )?;
                            adapter_result("link up", network.set_link(true))?;
                            adapter = Some(network);
                            if failover_trial {
                                say(format_args!("wifi trial: pinned AVM kernel adapter link up; private DHCP disabled"));
                            }
                        }
                        status(serial, STATE_CONNECTED, 0, Some(bssid));
                    }
                    Err(error) => status(serial, STATE_ERROR, error, None),
                }
            }
            _ => {
                let result = if adapter.is_some() || probe.active() {
                    exchange_frames(&mut session, adapter.as_ref(), tx, &mut counts, &mut probe, &mut log)
                } else {
                    if private_trial { session.station.private_rx_trial(false); }
                    session.listen(&mut log).map_err(|_| ())
                };
                if adapter.is_some() {
                    let now = sdk::ticks();
                    let d = session.station.data_diagnostics();
                    let sample = (counts.taken, counts.dhcp_tx, counts.delivered, d);
                    if now.wrapping_sub(last_diag) >= 500 && last_sample != Some(sample) {
                        last_diag = now;
                        last_sample = Some(sample);
                        say(format_args!("wifi diag: take={} dhcp_tx={} submit={} submit_fail={} comp={:?}",
                            counts.taken, counts.dhcp_tx, d.submitted, d.submit_failed, d.completion));
                        say(format_args!("wifi diag: rx_ok={} deliver={} non_rx={} desc={} pn={} hdr={} replay={} decap={}",
                            d.accepted, counts.delivered, d.non_rx, d.descriptor, d.missing_pn, d.header, d.replay, d.decap));
                        say(format_args!("wifi diag: sec={:?} no_ccmp={:?} no_gtk={} key_octet={:?} qos={} slot={}",
                            d.sec, d.no_ccmp, d.no_gtk, d.key_octet, d.qos_tid, d.replay_slot));
                        if d.gtk_shadow != [0; 5] {
                            say(format_args!("wifi diag: gtk_shadow={:?}", d.gtk_shadow));
                        }
                        if d.qcacld != [[0; 4]; 2] {
                            say(format_args!("wifi diag: qcacld pair={:?} group={:?}", d.qcacld[0], d.qcacld[1]));
                        }
                        for (cast, sample) in d.qcacld_sample.into_iter().enumerate() {
                            if let Some((old, byte, expected)) = sample {
                                if !qcacld_reported[cast] {
                                    qcacld_reported[cast] = true;
                                    say(format_args!("wifi diag: qcacld cast={cast} old={old:#04x} byte={byte:#04x} slot={expected}"));
                                }
                            }
                        }
                        for (slot, sample) in d.gtk_pn_sample.into_iter().enumerate() {
                            if let Some((tid, len, channel, pn, rsc, floor)) = sample {
                                if !gtk_pn_reported[slot] {
                                    gtk_pn_reported[slot] = true;
                                    say(format_args!("wifi diag: gtk_pn slot={slot} tid={tid} len={len} channel={channel} pn={pn} rsc={rsc} floor={floor:?}"));
                                }
                            }
                        }
                        for (slot, sample) in d.gtk_octet.into_iter().enumerate() {
                            if sample != 0 && gtk_octet_reported[slot] == 0 {
                                gtk_octet_reported[slot] = sample;
                                let octet = sample - 1;
                                say(format_args!("wifi diag: gtk_slot={slot} rx_octet={octet:#04x} rx_index={} extiv={}",
                                    octet >> 6, (octet >> 5) & 1));
                            }
                        }
                    }
                }
                let lost = result?;
                if lost {
                    if failover_trial {
                        say(format_args!("wifi trial: adapter down on link loss or rekey; reassociate to rearm"));
                    }
                    failover_trial = false;
                    if private_trial && probe.active() {
                        say(format_args!("wifi probe: stopped on link loss or rekey"));
                    }
                    private_trial = false;
                    session.station.private_rx_trial(false);
                    probe = probe::Probe::new();
                    drop(adapter.take());
                    tx.count = 0;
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
