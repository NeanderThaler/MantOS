//! The stick as a station: starts the firmware's interface and looks for
//! networks.

use core::fmt::Write;

use super::client::{self, Client};
use super::htc::{SERVICE_HTT_DATA, SERVICE_WMI_CONTROL};
use super::htt;
use super::transport::Transport;
use super::wmi_tlv::{self as wmi, Command};

mod data;
mod handshake;
mod join;
pub use handshake::{Handshake, Lost};
pub use join::{may_transmit, JoinError};
pub use data::DataDiagnostics;

const FRAME_BYTES: usize = 4096;
const MESSAGE_BYTES: usize = FRAME_BYTES;
const MESSAGE_QUEUE: usize = 4;
type MessageBuffer = [u8; MESSAGE_BYTES];
/// The one virtual device.
const VDEV: u32 = 0;
const STATION: u32 = 2;
const SCAN_ID: u32 = 0xa000;
const SCAN_REQUESTOR_ID: u32 = 0xa001;
const SERVICE_READY_BYTES: usize = 104;
const HAL_REG_CAPABILITIES_BYTES: usize = 36;
const WLAN_HOST_MEM_REQ_BYTES: usize = 16;
const SERVICE_MAP_BYTES: usize = 128;

const SCAN_STARTED: u32 = 1;
const SCAN_COMPLETED: u32 = 2;
/// Preempted, not started or started again.
const SCAN_UNEXPECTED: u32 = 0x20 | 0x40 | 0x80;
/// The firmware allows 20 seconds; the reference adds 200 ms for its events.
const SCAN_TIME: u64 = 2020;
/// How often a message is asked for before giving up; each try waits a while.
const PATIENCE: u32 = 30;

/// 2.4 GHz channels 1 to 13 and the 5 GHz channels, of which those with radar
/// are only listened to.
const CHANNELS: [(u16, bool); 32] = [
    (2412, false), (2417, false), (2422, false), (2427, false), (2432, false),
    (2437, false), (2442, false), (2447, false), (2452, false), (2457, false),
    (2462, false), (2467, false), (2472, false),
    (5180, false), (5200, false), (5220, false), (5240, false),
    (5260, true), (5280, true), (5300, true), (5320, true),
    (5500, true), (5520, true), (5540, true), (5560, true), (5580, true),
    (5600, true), (5620, true), (5640, true), (5660, true), (5680, true),
    (5700, true),
];
/// The limits which ath10k gives the firmware.
const MAX_AMPDU: u8 = 64;
const MAX_AMSDU: u8 = 3;
const MAX_RSNE: usize = super::ieee80211::MAX_RSNE;
const RSN_ELEMENT: u8 = 48;
const MODE_11A: u32 = 0;
const MODE_11G: u32 = 1;
const PASSIVE: u32 = 1 << 7;
const ADHOC_ALLOWED: u32 = 1 << 8;
const RADAR: u32 = 1 << 10;
const ALLOW_HT: u32 = 1 << 11;
const ALLOW_VHT: u32 = 1 << 12;

pub struct Station<'a, T: Transport> {
    client: Client<'a, T>,
    frame: &'a mut [u8; FRAME_BYTES],
    messages: &'a mut [MessageBuffer; MESSAGE_QUEUE],
    message_services: &'a mut [client::Service; MESSAGE_QUEUE],
    message_lengths: &'a mut [usize; MESSAGE_QUEUE],
    /// The queued messages are the first `message_count`, oldest first.
    message_count: usize,
    report: Report,
    pub address: [u8; 6],
    /// What joining a network has set up and leaving it must undo.
    joined: join::State,
    data_diagnostics: DataDiagnostics,
    private_rx_trial: bool,
}

#[derive(Debug)]
pub struct Failed(pub &'static str);

/// What a scan has heard of one network.
#[derive(Clone, Copy)]
pub struct Network {
    pub ssid: [u8; 32],
    pub ssid_length: usize,
    pub bssid: [u8; 6],
    pub frequency: u16,
    pub snr: u32,
    /// The capability field of its beacon.
    pub capabilities: u16,
    /// Its complete RSN element; empty if it has none or a longer one.
    pub rsne: [u8; MAX_RSNE],
    pub rsne_length: usize,
}

pub const MAX_NETWORKS: usize = 32;

/// Writes a line about a failure which has no other way to the caller's log.
pub type Report = fn(core::fmt::Arguments<'_>);

pub struct Networks {
    pub list: [Option<Network>; MAX_NETWORKS],
}

impl Networks {
    pub const fn new() -> Self {
        Self { list: [None; MAX_NETWORKS] }
    }

    /// Takes a beacon or probe response of a scan.
    fn add(&mut self, frame: &[u8], channel: u32, snr: u32) {
        // Management frame: 24 bytes of header, timestamp, interval, capabilities.
        if frame.len() < 36 || !matches!(frame[0], 0x80 | 0x50) {
            return;
        }
        let mut bssid = [0; 6];
        bssid.copy_from_slice(&frame[16..22]);
        let capabilities = u16::from_le_bytes([frame[34], frame[35]]);
        let (mut ssid, mut ssid_length) = ([0; 32], 0);
        let (mut rsne, mut rsne_length) = ([0; MAX_RSNE], 0);
        // On 2.4 GHz a beacon is also heard next to its channel, which the
        // network names itself.
        let mut channel = channel;
        let mut elements = &frame[36..];
        while let [id, length, rest @ ..] = elements {
            let Some(value) = rest.get(..usize::from(*length)) else { break };
            match *id {
                0 if value.len() <= 32 => {
                    ssid[..value.len()].copy_from_slice(value);
                    ssid_length = value.len();
                }
                3 if value.len() == 1 && (1..=13).contains(&value[0]) => {
                    channel = u32::from(value[0]);
                }
                RSN_ELEMENT if value.len() + 2 <= MAX_RSNE => {
                    rsne_length = value.len() + 2;
                    rsne[..rsne_length].copy_from_slice(&elements[..rsne_length]);
                }
                _ => {}
            }
            elements = &rest[value.len()..];
        }
        let frequency = match channel {
            1..=13 => 2407 + 5 * channel as u16,
            36..=177 => 5000 + 5 * channel as u16,
            _ => channel as u16,
        };
        let network = Network {
            ssid,
            ssid_length,
            bssid,
            frequency,
            snr,
            capabilities,
            rsne,
            rsne_length,
        };
        let same = self
            .list
            .iter()
            .position(|known| known.is_some_and(|known| known.bssid == bssid));
        let free = self.list.iter().position(Option::is_none);
        if let Some(index) = same.or(free) {
            // A hidden beacon must not erase the name of a probe response.
            if ssid_length != 0 || same.is_none() {
                self.list[index] = Some(network);
            }
        }
    }
}

impl<'a, T: Transport> Station<'a, T>
where
    T::Error: core::fmt::Debug,
{
    /// The bus which the station talks over, for what is not about the stick.
    pub fn transport(&mut self) -> &mut T {
        self.client.transport_mut()
    }

    /// Connects the services of the started firmware and initializes it.
    /// Keep the message queue out of the caller's stack frame.
    #[inline(never)]
    pub fn start(
        transport: &'a mut T,
        frame: &'a mut [u8; FRAME_BYTES],
        messages: &'a mut [MessageBuffer; MESSAGE_QUEUE],
        message_services: &'a mut [client::Service; MESSAGE_QUEUE],
        message_lengths: &'a mut [usize; MESSAGE_QUEUE],
        report: Report,
        log: &mut impl Write,
    ) -> Result<Self, Failed> {
        let mut client = Client::new(transport);
        client.wait_ready(frame).map_err(|_| Failed("the firmware is not ready"))?;
        client
            .connect_service(SERVICE_HTT_DATA, frame)
            .map_err(|_| Failed("no data service"))?;
        client
            .connect_service(SERVICE_WMI_CONTROL, frame)
            .map_err(|_| Failed("no control service"))?;
        client.setup_complete(frame).map_err(|_| Failed("HTC setup"))?;
        let mut station = Self {
            client,
            frame,
            messages,
            message_services,
            message_lengths,
            message_count: 0,
            report,
            address: [0; 6],
            joined: join::State::new(),
            data_diagnostics: DataDiagnostics::default(),
            private_rx_trial: false,
        };
        station.initialize(log)?;
        let version = station.verify_htt_version()?;
        let _ = writeln!(log, "wifi: HTT {}.{}", version.major, version.minor);
        station.set_up_receive()?;
        Ok(station)
    }

    /// Sends a command. Without credits the messages of the firmware are read
    /// until it has given some back; events are kept for the next wait.
    fn send(&mut self, command: Command) -> Result<(), Failed> {
        let command = command.finish().ok_or(Failed("command too long"))?;
        let mut quiet = 0;
        loop {
            match self.client.send_wmi(command, self.frame) {
                Ok(()) => return Ok(()),
                Err(client::Error::NoCredits) if quiet < PATIENCE => {
                    // The credits come with any message, so reading goes on.
                    self.make_room();
                    if !self.receive_message()? {
                        quiet += 1;
                        self.client.pause();
                    }
                }
                Err(error) => {
                    (self.report)(format_args!(
                        "wifi: sending {} bytes: {error:?}\n",
                        command.len()
                    ));
                    return Err(Failed("cannot send a command"));
                }
            }
        }
    }

    /// Takes a queued message without discarding messages for other waits.
    /// For WMI, `wanted` is an event ID; for HTT it is a message type.
    fn take_message(
        &mut self,
        service: client::Service,
        wanted: Option<u32>,
    ) -> Option<(u32, usize)> {
        let index = (0..self.message_count).find(|&index| {
            self.message_services[index] == service
                && match service {
                    client::Service::Wmi => wanted.is_none_or(|wanted| {
                        wmi::word(&self.messages[index], 0) & 0x00ff_ffff == wanted
                    }),
                    client::Service::Htt => wanted.is_none_or(|wanted| {
                        wanted <= u32::from(u8::MAX)
                            && self.messages[index].first().copied() == Some(wanted as u8)
                    }),
                    client::Service::Other(_) => false,
                }
        })?;
        let length = self.message_lengths[index];
        let id = if service == client::Service::Wmi {
            wmi::word(&self.messages[index], 0) & 0x00ff_ffff
        } else {
            0
        };
        let start = if service == client::Service::Wmi { 4 } else { 0 };
        let payload_length = length.checked_sub(start)?;
        self.frame[..payload_length]
            .copy_from_slice(&self.messages[index][start..length]);
        self.remove_message(index);
        Some((id, payload_length))
    }

    fn remove_message(&mut self, index: usize) {
        let after = index + 1..self.message_count;
        self.messages.copy_within(after.clone(), index);
        self.message_services.copy_within(after.clone(), index);
        self.message_lengths.copy_within(after, index);
        self.message_count -= 1;
    }

    /// Makes place in a full queue for one more message: a received
    /// management frame goes first, as the other side repeats what matters.
    fn make_room(&mut self) {
        if self.message_count < MESSAGE_QUEUE {
            return;
        }
        let frame = (0..self.message_count).find(|&index| {
            self.message_services[index] == client::Service::Wmi
                && wmi::word(&self.messages[index], 0) & 0x00ff_ffff == wmi::MGMT_RX_EVENT
        });
        self.remove_message(frame.unwrap_or(0));
    }

    /// Receives one message and queues it without interpreting it. A full queue
    /// stops further reads instead of losing a message. Only messages of other
    /// services are dropped, since nothing would ever take them out again.
    fn receive_message(&mut self) -> Result<bool, Failed> {
        if self.message_count == MESSAGE_QUEUE {
            return Err(Failed("message queue is full"));
        }
        let Some(received) = self
            .client
            .try_receive(self.frame)
            .map_err(|_| Failed("cannot receive"))?
        else {
            return Ok(false);
        };
        if matches!(received.service, client::Service::Other(_)) {
            return Ok(true);
        }
        let payload = received.payload;
        if payload.len() > MESSAGE_BYTES
            || (received.service == client::Service::Wmi && payload.len() < 4)
        {
            return Err(Failed("invalid received message"));
        }
        let index = self.message_count;
        self.messages[index][..payload.len()].copy_from_slice(payload);
        self.message_services[index] = received.service;
        self.message_lengths[index] = payload.len();
        self.message_count += 1;
        Ok(true)
    }

    /// The next WMI event, if one has arrived: its ID and length. It is at the
    /// front of `event` then. Other messages stay queued for their protocol.
    fn event(&mut self) -> Result<Option<(u32, usize)>, Failed> {
        if let Some(event) = self.take_message(client::Service::Wmi, None) {
            return Ok(Some(event));
        }
        if !self.receive_message()? {
            return Ok(None);
        }
        Ok(self.take_message(client::Service::Wmi, None))
    }

    fn wait_for(&mut self, wanted: u32) -> Result<usize, Failed> {
        let mut quiet = 0;
        while quiet < PATIENCE {
            if let Some((_, length)) = self.take_message(client::Service::Wmi, Some(wanted)) {
                return Ok(length);
            }
            if !self.receive_message()? {
                quiet += 1;
                self.client.pause();
            }
        }
        Err(Failed("an expected event did not come"))
    }

    /// Negotiates HTT through the same queue as WMI, preserving unrelated
    /// events and HTT messages for the protocol integration. Only the observed
    /// HTT 3.44 layout is accepted by this driver.
    fn verify_htt_version(&mut self) -> Result<htt::Version, Failed> {
        self.client
            .send_htt(&htt::VERSION_REQUEST, self.frame)
            .map_err(|_| Failed("cannot request HTT version"))?;
        let start = self.client.now();
        let mut quiet = 0;
        loop {
            if self.client.now().wrapping_sub(start) > 300 || quiet >= PATIENCE {
                return Err(Failed("HTT version negotiation timed out"));
            }
            if let Some((_, length)) = self.take_message(
                client::Service::Htt,
                Some(u32::from(htt::VERSION_RESPONSE)),
            ) {
                let version = htt::parse_version_response(&self.frame[..length])
                    .map_err(|_| Failed("invalid or unsupported HTT version"))?;
                if version != (htt::Version { major: 3, minor: 44 }) {
                    return Err(Failed("unsupported HTT version"));
                }
                return Ok(version);
            }
            if !self.receive_message()? {
                quiet += 1;
                self.client.pause();
            }
        }
    }

    /// Tells the firmware how to hand over received data, as ath10k does
    /// after the version check.
    fn set_up_receive(&mut self) -> Result<(), Failed> {
        let mut ring = [0; htt::RX_RING_CFG_LEN];
        let mut aggregation = [0; htt::AGGR_CFG_LEN];
        htt::build_hl_rx_ring_config(&mut ring).map_err(|_| Failed("receive setup"))?;
        htt::build_aggregation_config(&mut aggregation, MAX_AMPDU, MAX_AMSDU)
            .map_err(|_| Failed("aggregation setup"))?;
        for message in [&ring[..], &aggregation[..]] {
            self.client
                .send_htt(message, self.frame)
                .map_err(|_| Failed("cannot set up receiving"))?;
        }
        Ok(())
    }

    fn initialize(&mut self, log: &mut impl Write) -> Result<(), Failed> {
        let length = self.wait_for(wmi::SERVICE_READY_EVENT)?;
        let (ready, services, _) = validate_service_ready(&self.frame[..length])?;
        let reorder = wmi::has_service(services, 65);
        let _ = writeln!(log, "wifi: firmware build {}", wmi::word(ready, 0));
        let offloaded = if reorder { 4 } else { 0 };
        let mut bytes = [0; 256];
        let mut command = Command::new(&mut bytes, wmi::INIT);
        command.element(wmi::TAG_INIT, 28);
        // Version of the interface, its name space, and no memory for the chip.
        command.words(&[0x0100_0000, 53, 0x5f41_4351, 0x4c4d, 0, 0, 0]);
        command.element(wmi::TAG_RESOURCE_CONFIG, 44 * 4);
        command.words(&[
            4, 15, offloaded, offloaded, 2, 30, 0x10, 7, 7, // vdevs to RX chains
            100, 100, 100, 40, // reorder timeouts
            1, 4, 4, 4, 8, 0, 0, 0, // decapsulation to multicast
            0x400, 0x20, 0, 0, 0, 0, // log, WDS, DMA, delimiters, defrag, VoW
            2, 1056, 2, 1, 0x20, 2, 5, 22, 6, 0, // offloads and TDLS
            1, 1, 0, 0, 0, 0, 1 << 9,
        ]);
        command.element(wmi::ARRAY_STRUCT, 0);
        self.send(command)?;
        let length = self.wait_for(wmi::READY_EVENT)?;
        let ready = wmi::find(&self.frame[..length], wmi::TAG_READY)
            .filter(|ready| ready.len() >= 36)
            .ok_or(Failed("unexpected ready event"))?;
        if wmi::word(ready, 8) != 0 {
            return Err(Failed("the firmware refuses the configuration"));
        }
        self.address.copy_from_slice(&ready[24..30]);
        Ok(())
    }

    /// Tells the firmware which channels exist and creates the station device.
    /// As in the reference driver, the device is not started for a scan.
    pub fn create(&mut self) -> Result<(), Failed> {
        let mut bytes = [0; 1600];
        let mut command = Command::new(&mut bytes, wmi::SCAN_CHANNEL_LIST);
        command.element(wmi::TAG_SCAN_CHANNEL_LIST, 4);
        command.word(CHANNELS.len() as u32);
        command.element(wmi::ARRAY_STRUCT, CHANNELS.len() * 28);
        for (frequency, radar) in CHANNELS {
            command.element(wmi::TAG_CHANNEL, 24);
            channel(&mut command, frequency, radar);
        }
        self.send(command)?;
        let mut bytes = [0; 32];
        let mut command = Command::new(&mut bytes, wmi::VDEV_CREATE);
        command.element(wmi::TAG_VDEV_CREATE, 20);
        command.words(&[VDEV, STATION, 0]);
        command.address(&self.address);
        self.send(command)
    }

    /// Listens on all channels and asks who is there. The reference driver
    /// scans one band at a time and supplies the frequencies explicitly.
    pub fn scan(
        &mut self,
        networks: &mut Networks,
        log: &mut impl Write,
    ) -> Result<(), Failed> {
        for band in 0..2 {
            self.scan_band(band, networks, log)?;
        }
        Ok(())
    }

    fn scan_band(
        &mut self,
        band: usize,
        networks: &mut Networks,
        log: &mut impl Write,
    ) -> Result<(), Failed> {
        let mut bytes = [0; 256];
        let command = start_scan_command(&mut bytes, band);
        self.send(command)?;
        let mut start = self.client.now();
        let (mut beacons, mut others) = (0, 0);
        let mut completed = false;
        while self.client.now().wrapping_sub(start) < SCAN_TIME {
            // Nothing takes HTT messages during a scan; they must not fill the queue.
            while self.take_message(client::Service::Htt, None).is_some() {}
            let Some((id, length)) = self.event()? else {
                // Several transfers wait for the stick meanwhile.
                self.client.pause();
                continue;
            };
            let elements = &self.frame[..length];
            if id == wmi::MGMT_RX_EVENT {
                beacons += 1;
                if let (Some(head), Some(frame)) = (
                    wmi::find(elements, wmi::TAG_MGMT_RX),
                    wmi::find(elements, wmi::ARRAY_BYTE),
                ) {
                    let length = (wmi::word(head, 4) as usize).min(frame.len());
                    networks.add(&frame[..length], wmi::word(head, 0), wmi::word(head, 1));
                }
            } else if id == wmi::SCAN_EVENT {
                let scan = wmi::find(elements, wmi::TAG_SCAN_EVENT)
                    .filter(|scan| scan.len() >= 8)
                    .ok_or(Failed("invalid scan event"))?;
                let event_type = wmi::word(scan, 0);
                if event_type & SCAN_UNEXPECTED != 0 {
                    let _ = writeln!(
                        log,
                        "wifi: band {band}: scan event {event_type:#x}, reason {}",
                        wmi::word(scan, 1)
                    );
                }
                if event_type & SCAN_STARTED != 0 {
                    start = self.client.now();
                }
                if event_type & SCAN_COMPLETED != 0 {
                    let reason = wmi::word(scan, 1);
                    if reason != 0 {
                        let _ = writeln!(log, "wifi: band {band}: scan ended with reason {reason}");
                        return Err(Failed("the scan failed"));
                    }
                    completed = true;
                    break;
                }
            } else {
                others += 1;
            }
        }
        let found = networks
            .list
            .iter()
            .flatten()
            .filter(|network| (network.frequency < 3000) == (band == 0))
            .count();
        if completed {
            let _ = writeln!(log, "wifi: band {band}: scan finished, {found} networks");
            Ok(())
        } else {
            let _ = writeln!(
                log,
                "wifi: band {band}: {found} networks, {beacons} management frames, {others} other events"
            );
            Err(Failed("the scan did not finish"))
        }
    }
}

fn validate_service_ready(elements: &[u8]) -> Result<(&[u8], &[u8], u32), Failed> {
    let ready = wmi::find(elements, wmi::TAG_SERVICE_READY)
        .filter(|ready| ready.len() >= SERVICE_READY_BYTES)
        .ok_or(Failed("unexpected service ready event"))?;
    wmi::find(elements, wmi::TAG_HAL_REG_CAPABILITIES)
        .filter(|capabilities| capabilities.len() >= HAL_REG_CAPABILITIES_BYTES)
        .ok_or(Failed("missing HAL capabilities"))?;
    let memory = wmi::find(elements, wmi::ARRAY_STRUCT)
        .ok_or(Failed("missing host memory requests"))?;
    let mut memory_requests = 0;
    let mut requests = wmi::Elements::new(memory);
    for request in &mut requests {
        let (tag, request) = request.map_err(|_| Failed("truncated host memory requests"))?;
        if tag != wmi::TAG_WLAN_HOST_MEM_REQ || request.len() < WLAN_HOST_MEM_REQ_BYTES {
            return Err(Failed("invalid host memory request"));
        }
        memory_requests += 1;
    }
    if !requests.is_valid() {
        return Err(Failed("truncated host memory requests"));
    }
    // USB firmware can announce requests without supplying host chunks.
    if memory_requests > wmi::word(ready, 18) as usize {
        return Err(Failed("too many host memory requests"));
    }
    let services = wmi::find(elements, wmi::ARRAY_UINT32)
        .filter(|services| services.len() >= SERVICE_MAP_BYTES && services.len() % 4 == 0)
        .ok_or(Failed("missing or truncated service map"))?;
    Ok((ready, services, wmi::word(ready, 18)))
}

fn start_vdev_command<'a>(bytes: &'a mut [u8; 128], frequency: u16) -> Command<'a> {
    let mut command = Command::new(bytes, wmi::VDEV_START_REQUEST);
    command.element(wmi::TAG_VDEV_START_REQUEST, 72);
    // A station has no beacon interval or DTIM period before association.
    command.words(&[VDEV, 0, 0, 0, 0]);
    command.words(&[0; 9]);
    command.words(&[0; 4]);
    command.element(wmi::TAG_CHANNEL, 24);
    channel(&mut command, frequency, false);
    command.element(wmi::ARRAY_STRUCT, 0);
    command
}

fn check_vdev_start_response(elements: &[u8]) -> Result<(), Failed> {
    let response = wmi::find(elements, wmi::TAG_VDEV_START_RESPONSE)
        .filter(|response| response.len() >= 16)
        .ok_or(Failed("unexpected VDEV start response"))?;
    if wmi::word(response, 0) != VDEV || wmi::word(response, 3) != 0 {
        return Err(Failed("the firmware refused to start the station"));
    }
    Ok(())
}

fn start_scan_command<'a>(bytes: &'a mut [u8; 256], band: usize) -> Command<'a> {
    let mut frequencies = [0; CHANNELS.len()];
    for (target, (frequency, _)) in frequencies.iter_mut().zip(CHANNELS) {
        *target = frequency;
    }
    let channels = if band == 0 {
        &frequencies[..13]
    } else {
        &frequencies[13..]
    };
    let mut command = Command::new(bytes, wmi::START_SCAN);
    command.element(wmi::TAG_START_SCAN, 100);
    command.words(&[
        SCAN_ID, SCAN_REQUESTOR_ID, VDEV, 1, // IDs, device, low priority
        0x11f, 50, 150, 50, 500, // events, dwell and rest times
        0, 0, 0, 20_000, 5, 0x31, // times, flags: statistics, passive, probe filter
        0, channels.len() as u32, 1, 0, 0, 3, // burst, channels, addresses, names, IEs, probes
    ]);
    command.address(&[0; 6]);
    command.address(&[0; 6]);
    command.element(wmi::ARRAY_UINT32, channels.len() * 4);
    for frequency in channels {
        command.word(u32::from(*frequency));
    }
    // No SSID: a passive wildcard scan, as in the reference driver.
    command.element(wmi::ARRAY_FIXED_STRUCT, 0);
    command.element(wmi::ARRAY_FIXED_STRUCT, 8);
    command.address(&[0xff; 6]);
    command.element(wmi::ARRAY_BYTE, 0);
    command
}

/// The description of a channel, as scan list and start of a device want it.
fn channel(command: &mut Command, frequency: u16, radar: bool) {
    let mode = if frequency < 3000 { MODE_11G } else { MODE_11A };
    let mut flags = ADHOC_ALLOWED | ALLOW_HT | ALLOW_VHT;
    if radar {
        flags |= PASSIVE | RADAR;
    }
    let frequency = u32::from(frequency);
    // Powers are in half dBm: 20 dBm.
    command.words(&[frequency, frequency, 0, mode | flags, 40 << 8 | 40 << 16, 40 << 8]);
}

#[cfg(test)]
pub(super) mod tests {
    extern crate std;

    use super::*;
    use std::vec;
    use std::vec::Vec;

    struct Mock {
        writes: Vec<(u8, Vec<u8>)>,
        reads: Vec<Vec<u8>>,
        read_index: usize,
        now: u64,
        completion_at: Option<u64>,
        completion: Option<Vec<u8>>,
    }

    impl Mock {
        fn new(reads: Vec<Vec<u8>>) -> Self {
            Self {
                writes: vec![],
                reads,
                read_index: 0,
                now: 0,
                completion_at: None,
                completion: None,
            }
        }
    }

    impl Transport for Mock {
        type Error = ();

        fn control_out(&mut self, _: u8, _: u16, _: u16, data: &[u8]) -> Result<usize, ()> {
            Ok(data.len())
        }
        fn control_in(&mut self, _: u8, _: u16, _: u16, _: &mut [u8]) -> Result<usize, ()> {
            Ok(0)
        }
        fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize, ()> {
            self.writes.push((endpoint, data.to_vec()));
            Ok(data.len())
        }
        fn bulk_in(&mut self, _: u8, data: &mut [u8]) -> Result<usize, ()> {
            if self.read_index == self.reads.len() {
                self.now += 100;
                return Ok(0);
            }
            let response = &self.reads[self.read_index];
            self.read_index += 1;
            let length = core::cmp::min(response.len(), data.len());
            data[..length].copy_from_slice(&response[..length]);
            Ok(length)
        }
        fn try_bulk_in(&mut self, endpoint: u8, data: &mut [u8]) -> Result<Option<usize>, ()> {
            if self.read_index == self.reads.len() {
                if let Some(at) = self.completion_at {
                    if self.now < at {
                        self.now += 100;
                        return Ok(None);
                    }
                    if let Some(response) = self.completion.clone() {
                        self.reads.push(response);
                    }
                } else {
                    self.now += 100;
                    return Ok(None);
                }
            }
            self.bulk_in(endpoint, data).map(Some)
        }
        fn pause(&mut self) {
            self.now += 10;
        }
        fn now(&mut self) -> u64 {
            self.now
        }
    }

    pub(super) fn frame(endpoint: u8, payload: &[u8]) -> Vec<u8> {
        let mut frame = vec![0; super::super::htc::HEADER_LEN + payload.len()];
        frame[0] = endpoint;
        frame[2..4].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        frame[super::super::htc::HEADER_LEN..].copy_from_slice(payload);
        frame
    }

    pub(super) fn connected(service: u16, endpoint: u8) -> Vec<u8> {
        let mut response = [0; 8];
        response[0..2].copy_from_slice(&super::super::htc::MSG_CONNECT_SERVICE_RESPONSE.to_le_bytes());
        response[2..4].copy_from_slice(&service.to_le_bytes());
        response[5] = endpoint;
        response[6..8].copy_from_slice(&512u16.to_le_bytes());
        frame(endpoint, &response)
    }

    pub(super) fn ready() -> Vec<u8> {
        let mut response = [0; 8];
        response[0..2].copy_from_slice(&super::super::htc::MSG_READY.to_le_bytes());
        response[2..4].copy_from_slice(&16u16.to_le_bytes());
        response[4..6].copy_from_slice(&256u16.to_le_bytes());
        response[6] = 9;
        frame(0, &response)
    }

    fn service_ready_elements(memory: &[u8], services: &[u8]) -> Vec<u8> {
        let mut elements = Vec::new();
        elements.extend(element(wmi::TAG_SERVICE_READY, &[0; SERVICE_READY_BYTES]));
        elements.extend(element(
            wmi::TAG_HAL_REG_CAPABILITIES,
            &[0; HAL_REG_CAPABILITIES_BYTES],
        ));
        elements.extend(element(wmi::ARRAY_STRUCT, memory));
        elements.extend(element(wmi::ARRAY_UINT32, services));
        elements
    }

    fn service_ready_frame(elements: &[u8]) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&wmi::SERVICE_READY_EVENT.to_le_bytes());
        payload.extend_from_slice(elements);
        frame(2, &payload)
    }

    pub(super) fn service_ready() -> Vec<u8> {
        service_ready_frame(&service_ready_elements(&[], &[0; SERVICE_MAP_BYTES]))
    }

    pub(super) fn ready_event() -> Vec<u8> {
        let mut payload = vec![0; 4];
        payload[0..4].copy_from_slice(&wmi::READY_EVENT.to_le_bytes());
        payload.extend_from_slice(&36u16.to_le_bytes());
        payload.extend_from_slice(&wmi::TAG_READY.to_le_bytes());
        payload.extend_from_slice(&[0; 36]);
        frame(2, &payload)
    }

    fn scan_event(event_type: u32, reason: u32) -> Vec<u8> {
        let mut payload = vec![0; 4];
        payload[0..4].copy_from_slice(&wmi::SCAN_EVENT.to_le_bytes());
        payload.extend_from_slice(&24u16.to_le_bytes());
        payload.extend_from_slice(&wmi::TAG_SCAN_EVENT.to_le_bytes());
        payload.extend_from_slice(&event_type.to_le_bytes());
        payload.extend_from_slice(&reason.to_le_bytes());
        payload.extend_from_slice(&[0; 16]);
        frame(2, &payload)
    }

    pub(super) fn wmi_event(id: u32, elements: &[u8]) -> Vec<u8> {
        let mut payload = Vec::new();
        payload.extend_from_slice(&id.to_le_bytes());
        payload.extend_from_slice(elements);
        frame(2, &payload)
    }

    pub(super) fn element(tag: u16, value: &[u8]) -> Vec<u8> {
        let mut element = Vec::new();
        element.extend_from_slice(&(value.len() as u16).to_le_bytes());
        element.extend_from_slice(&tag.to_le_bytes());
        element.extend_from_slice(value);
        element
    }

    #[test]
    fn vdev_start_matches_the_reference_layout_and_checks_its_response() {
        let mut bytes = [0; 128];
        let command = start_vdev_command(&mut bytes, 2412).finish().unwrap();
        assert_eq!(wmi::word(command, 0), wmi::VDEV_START_REQUEST);
        let elements: Vec<_> = wmi::Elements::new(&command[4..])
            .map(Result::unwrap)
            .collect();
        assert_eq!(elements.len(), 3);
        assert_eq!(elements[0].0, wmi::TAG_VDEV_START_REQUEST);
        assert_eq!(elements[0].1.len(), 72);
        assert_eq!(wmi::word(elements[0].1, 0), VDEV);
        assert_eq!(wmi::word(elements[0].1, 1), 0);
        assert_eq!(wmi::word(elements[0].1, 2), 0);
        assert_eq!(wmi::word(elements[0].1, 3), 0);
        assert_eq!(elements[1].0, wmi::TAG_CHANNEL);
        assert_eq!(elements[1].1.len(), 24);
        assert_eq!(wmi::word(elements[1].1, 0), 2412);
        assert_eq!(elements[2].0, wmi::ARRAY_STRUCT);
        assert_eq!(elements[2].1, []);

        let mut response = [0; 20];
        response[0..2].copy_from_slice(&16u16.to_le_bytes());
        response[2..4].copy_from_slice(&wmi::TAG_VDEV_START_RESPONSE.to_le_bytes());
        response[4..8].copy_from_slice(&VDEV.to_le_bytes());
        assert!(check_vdev_start_response(&response).is_ok());
        response[16..20].copy_from_slice(&1u32.to_le_bytes());
        assert!(check_vdev_start_response(&response).is_err());
        assert!(check_vdev_start_response(&response[..16]).is_err());
    }

    #[test]
    fn channels_match_the_reference_flags_and_power_layout() {
        let mut bytes = [0; 28];
        let mut command = Command::new(&mut bytes, wmi::SCAN_CHANNEL_LIST);
        channel(&mut command, 2412, false);
        let value = command.finish().unwrap();
        assert_eq!(value.len(), 28);
        assert_eq!(wmi::word(&value[4..], 0), 2412);
        assert_eq!(wmi::word(&value[4..], 3), MODE_11G | ADHOC_ALLOWED | ALLOW_HT | ALLOW_VHT);
        assert_eq!(&value[20..24], &[0, 40, 40, 0]);
        assert_eq!(&value[24..28], &[0, 40, 0, 0]);

        let mut bytes = [0; 28];
        let mut command = Command::new(&mut bytes, wmi::SCAN_CHANNEL_LIST);
        channel(&mut command, 5260, true);
        let value = command.finish().unwrap();
        assert_eq!(wmi::word(&value[4..], 3), MODE_11A | ADHOC_ALLOWED | ALLOW_HT | ALLOW_VHT | PASSIVE | RADAR);
    }

    #[test]
    fn scan_uses_reference_ids_and_explicit_band_channels() {
        for (band, count, first, last) in [(0usize, 13usize, 2412, 2472), (1, 19, 5180, 5700)] {
            let mut bytes = [0; 256];
            let command = start_scan_command(&mut bytes, band).finish().unwrap();
            let scan = wmi::find(&command[4..], wmi::TAG_START_SCAN).unwrap();
            assert_eq!(scan.len(), 100);
            assert_eq!(wmi::word(scan, 0), SCAN_ID);
            assert_eq!(wmi::word(scan, 1), SCAN_REQUESTOR_ID);
            assert_eq!(wmi::word(scan, 4), 0x11f);
            assert_eq!(wmi::word(scan, 14), 0x31);
            assert_eq!(wmi::word(scan, 16), count as u32);
            // One address and no name, matching the two arrays that follow.
            assert_eq!(wmi::word(scan, 17), 1);
            assert_eq!(wmi::word(scan, 18), 0);
            assert_eq!(wmi::word(scan, 19), 0);
            assert_eq!(wmi::word(scan, 20), 3);
            let elements: Vec<_> = wmi::Elements::new(&command[4..])
                .map(Result::unwrap)
                .collect();
            assert_eq!(elements.len(), 5);
            assert_eq!(elements[1].1.len(), count * 4);
            assert_eq!(wmi::word(elements[1].1, 0), first);
            assert_eq!(wmi::word(elements[1].1, count - 1), last);
            assert_eq!(command.len(), 132 + count * 4);
            assert!(elements[2].1.is_empty());
            assert_eq!(elements[3].1.len(), 8);
            assert_eq!(elements[4].1.len(), 0);
        }
    }

    #[test]
    fn scan_waits_for_completion_on_each_band() {
        let mut transport = Mock::new(vec![
            ready(),
            connected(SERVICE_HTT_DATA, 3),
            connected(SERVICE_WMI_CONTROL, 2),
            service_ready(),
            ready_event(),
            frame(3, &[htt::VERSION_RESPONSE, 44, 3, 0]),
        ]);
        transport.completion_at = Some(3100);
        transport.completion = Some(scan_event(SCAN_COMPLETED | 0x4, 0));
        transport.now = 1500;
        let mut frame = [0; FRAME_BYTES];
        let mut messages = [[0; MESSAGE_BYTES]; MESSAGE_QUEUE];
        let mut message_services = [client::Service::Other(0); MESSAGE_QUEUE];
        let mut message_lengths = [0; MESSAGE_QUEUE];
        let mut log = std::string::String::new();
        let mut station = Station::start(
            &mut transport,
            &mut frame,
            &mut messages,
            &mut message_services,
            &mut message_lengths,
            |_| {},
            &mut log,
        )
        .unwrap();
        let mut networks = Networks::new();
        station.scan(&mut networks, &mut log).unwrap();
        let scans: Vec<_> = transport
            .writes
            .iter()
            .filter_map(|(_, frame)| {
                let payload = &frame[super::super::htc::HEADER_LEN..];
                wmi::find(payload.get(4..)?, wmi::TAG_START_SCAN)
            })
            .collect();
        // After the version check, the firmware is told how to receive.
        let data: Vec<_> = transport
            .writes
            .iter()
            .filter(|(endpoint, _)| *endpoint == client::USB_DATA_LP_OUT)
            .map(|(_, frame)| (frame[super::super::htc::HEADER_LEN], frame.len()))
            .collect();
        assert_eq!(
            data[1..],
            [
                (htt::HTT_H2T_MSG_TYPE_RX_RING_CFG, 8 + htt::RX_RING_CFG_LEN),
                (htt::HTT_H2T_MSG_TYPE_AGGR_CFG, 8 + htt::AGGR_CFG_LEN),
            ]
        );
        assert_eq!(scans.len(), 2);
        assert_eq!(wmi::word(scans[0], 16), 13);
        assert_eq!(wmi::word(scans[1], 16), 19);
    }

    #[test]
    fn scan_times_out_without_a_completion_event() {
        let mut transport = Mock::new(vec![
            ready(),
            connected(SERVICE_HTT_DATA, 3),
            connected(SERVICE_WMI_CONTROL, 2),
            service_ready(),
            ready_event(),
            frame(3, &[htt::VERSION_RESPONSE, 44, 3, 0]),
        ]);
        transport.now = 1500;
        let mut frame = [0; FRAME_BYTES];
        let mut messages = [[0; MESSAGE_BYTES]; MESSAGE_QUEUE];
        let mut message_services = [client::Service::Other(0); MESSAGE_QUEUE];
        let mut message_lengths = [0; MESSAGE_QUEUE];
        let mut log = std::string::String::new();
        let mut station = Station::start(
            &mut transport,
            &mut frame,
            &mut messages,
            &mut message_services,
            &mut message_lengths,
            |_| {},
            &mut log,
        )
        .unwrap();
        let mut networks = Networks::new();
        assert!(station.scan(&mut networks, &mut log).is_err());
        assert!(log.contains("band 0: 0 networks"));
    }

    #[test]
    fn service_ready_accepts_empty_memory_and_rejects_bad_nested_data() {
        let valid = service_ready_elements(&[], &[0; SERVICE_MAP_BYTES]);
        assert!(validate_service_ready(&valid).is_ok());

        let mut truncated = valid.clone();
        truncated.pop();
        assert!(validate_service_ready(&truncated).is_err());

        let mut nested = service_ready_elements(&[4, 0], &[0; SERVICE_MAP_BYTES]);
        nested.truncate(nested.len() - SERVICE_MAP_BYTES - 4);
        assert!(validate_service_ready(&nested).is_err());

        let short_map = service_ready_elements(&[], &[0; SERVICE_MAP_BYTES - 4]);
        assert!(validate_service_ready(&short_map).is_err());

        let wrong_tag = service_ready_elements(
            &element(wmi::TAG_READY, &[0; 16]),
            &[0; SERVICE_MAP_BYTES],
        );
        assert!(validate_service_ready(&wrong_tag).is_err());

        let short_request = service_ready_elements(
            &element(wmi::TAG_WLAN_HOST_MEM_REQ, &[0; 8]),
            &[0; SERVICE_MAP_BYTES],
        );
        assert!(validate_service_ready(&short_request).is_err());

        let truncated_request = service_ready_elements(
            &[16, 0, 0x22, 0, 1, 2],
            &[0; SERVICE_MAP_BYTES],
        );
        assert!(validate_service_ready(&truncated_request).is_err());
    }

    #[test]
    fn version_wait_preserves_unrelated_wmi_and_htt_messages() {
        let unrelated_wmi = wmi_event(0x7777, &element(wmi::TAG_READY, &[1, 2, 3, 4]));
        let unrelated_htt = frame(3, &[9, 8, 7, 6, 5]);
        let version = frame(3, &[htt::VERSION_RESPONSE, 44, 3, 0]);
        let mut transport = Mock::new(vec![
            ready(),
            connected(SERVICE_HTT_DATA, 3),
            connected(SERVICE_WMI_CONTROL, 2),
            service_ready(),
            ready_event(),
            unrelated_wmi,
            unrelated_htt,
            version,
        ]);
        let mut frame = [0; FRAME_BYTES];
        let mut messages = [[0; MESSAGE_BYTES]; MESSAGE_QUEUE];
        let mut message_services = [client::Service::Other(0); MESSAGE_QUEUE];
        let mut message_lengths = [0; MESSAGE_QUEUE];
        let mut log = std::string::String::new();
        let mut station = Station::start(
            &mut transport,
            &mut frame,
            &mut messages,
            &mut message_services,
            &mut message_lengths,
            |_| {},
            &mut log,
        )
        .unwrap();
        assert_eq!(station.message_count, 2);
        let (id, length) = station
            .take_message(client::Service::Wmi, Some(0x7777))
            .unwrap();
        assert_eq!(id, 0x7777);
        assert_eq!(length, 8);
        assert_eq!(&station.frame[..length], &[4, 0, 35, 0, 1, 2, 3, 4]);
        let (_, length) = station
            .take_message(client::Service::Htt, Some(9))
            .unwrap();
        assert_eq!(&station.frame[..length], &[9, 8, 7, 6, 5]);
        assert_eq!(station.message_count, 0);
    }

    #[test]
    fn the_queue_keeps_its_order_and_drops_other_services() {
        let event = |id: u32| wmi_event(id, &element(wmi::TAG_READY, &id.to_le_bytes()));
        let mut transport = Mock::new(vec![
            ready(),
            connected(SERVICE_HTT_DATA, 3),
            connected(SERVICE_WMI_CONTROL, 2),
            service_ready(),
            ready_event(),
            frame(3, &[htt::VERSION_RESPONSE, 44, 3, 0]),
            frame(5, &[1, 2, 3, 4]),
            event(0x71),
            event(0x72),
            event(0x73),
            event(0x74),
            event(0x75),
        ]);
        let mut frame = [0; FRAME_BYTES];
        let mut messages = [[0; MESSAGE_BYTES]; MESSAGE_QUEUE];
        let mut message_services = [client::Service::Other(0); MESSAGE_QUEUE];
        let mut message_lengths = [0; MESSAGE_QUEUE];
        let mut log = std::string::String::new();
        let mut station = Station::start(
            &mut transport,
            &mut frame,
            &mut messages,
            &mut message_services,
            &mut message_lengths,
            |_| {},
            &mut log,
        )
        .unwrap();
        assert!(station.receive_message().unwrap());
        assert_eq!(station.message_count, 0);
        for _ in 0..MESSAGE_QUEUE {
            assert!(station.receive_message().unwrap());
        }
        assert!(station.receive_message().is_err());
        let wmi_service = client::Service::Wmi;
        assert_eq!(station.take_message(wmi_service, Some(0x72)).unwrap().0, 0x72);
        assert!(station.receive_message().unwrap());
        for id in [0x71, 0x73, 0x74, 0x75] {
            let (found, length) = station.take_message(wmi_service, None).unwrap();
            assert_eq!(found, id);
            assert_eq!(&station.frame[4..length], &id.to_le_bytes());
        }
        assert!(station.take_message(wmi_service, None).is_none());
    }

    #[test]
    fn version_wait_rejects_unsupported_versions() {
        let mut transport = Mock::new(vec![
            ready(),
            connected(SERVICE_HTT_DATA, 3),
            connected(SERVICE_WMI_CONTROL, 2),
            service_ready(),
            ready_event(),
            frame(3, &[htt::VERSION_RESPONSE, 1, 3, 0]),
        ]);
        let mut frame = [0; FRAME_BYTES];
        let mut messages = [[0; MESSAGE_BYTES]; MESSAGE_QUEUE];
        let mut message_services = [client::Service::Other(0); MESSAGE_QUEUE];
        let mut message_lengths = [0; MESSAGE_QUEUE];
        let mut log = std::string::String::new();
        assert_eq!(
            Station::start(
                &mut transport,
                &mut frame,
                &mut messages,
                &mut message_services,
                &mut message_lengths,
                |_| {},
                &mut log,
            )
                .err()
                .map(|error| error.0),
            Some("unsupported HTT version")
        );
    }

    #[test]
    fn scan_completion_reason_is_checked() {
        for (reason, expected) in [(0, None), (7, Some("the scan failed"))] {
            let mut transport = Mock::new(vec![
                ready(),
                connected(SERVICE_HTT_DATA, 3),
                connected(SERVICE_WMI_CONTROL, 2),
                service_ready(),
                ready_event(),
                frame(3, &[htt::VERSION_RESPONSE, 44, 3, 0]),
                scan_event(SCAN_COMPLETED, reason),
                scan_event(SCAN_COMPLETED, reason),
            ]);
            let mut frame = [0; FRAME_BYTES];
            let mut messages = [[0; MESSAGE_BYTES]; MESSAGE_QUEUE];
            let mut message_services = [client::Service::Other(0); MESSAGE_QUEUE];
            let mut message_lengths = [0; MESSAGE_QUEUE];
            let mut log = std::string::String::new();
            let mut station = Station::start(
                &mut transport,
                &mut frame,
                &mut messages,
                &mut message_services,
                &mut message_lengths,
                |_| {},
                &mut log,
            )
            .unwrap();
            let mut networks = Networks::new();
            let result = station.scan(&mut networks, &mut log);
            match expected {
                Some(error) => assert_eq!(result.unwrap_err().0, error),
                None => assert!(result.is_ok()),
            }
        }
    }

    #[test]
    fn truncated_scan_completion_is_not_success() {
        let mut transport = Mock::new(vec![
            ready(),
            connected(SERVICE_HTT_DATA, 3),
            connected(SERVICE_WMI_CONTROL, 2),
            service_ready(),
            ready_event(),
            frame(3, &[htt::VERSION_RESPONSE, 44, 3, 0]),
            wmi_event(wmi::SCAN_EVENT, &element(wmi::TAG_SCAN_EVENT, &[2, 0, 0, 0])),
        ]);
        let mut frame = [0; FRAME_BYTES];
        let mut messages = [[0; MESSAGE_BYTES]; MESSAGE_QUEUE];
        let mut message_services = [client::Service::Other(0); MESSAGE_QUEUE];
        let mut message_lengths = [0; MESSAGE_QUEUE];
        let mut log = std::string::String::new();
        let mut station = Station::start(
            &mut transport,
            &mut frame,
            &mut messages,
            &mut message_services,
            &mut message_lengths,
            |_| {},
            &mut log,
        )
        .unwrap();
        let mut networks = Networks::new();
        assert_eq!(
            station.scan(&mut networks, &mut log).unwrap_err().0,
            "invalid scan event"
        );
    }

    #[test]
    fn a_beacon_names_its_network() {
        let mut frame = Vec::from([0u8; 36]);
        frame[0] = 0x80;
        frame[16..22].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
        frame.extend_from_slice(&[0, 4]);
        frame.extend_from_slice(b"home");
        let mut networks = Networks::new();
        networks.add(&frame, 6, 30);
        let found = networks.list[0].unwrap();
        assert_eq!(&found.ssid[..found.ssid_length], b"home");
        assert_eq!(found.frequency, 2437);
        networks.add(&frame, 6, 31);
        assert!(networks.list[1].is_none());
    }
}
