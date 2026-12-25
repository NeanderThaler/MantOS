//! The stick as a station: starts the firmware's interface and looks for
//! networks.

use core::fmt::Write;

use super::client::{self, Client};
use super::htc::{SERVICE_HTT_DATA, SERVICE_WMI_CONTROL};
use super::transport::Transport;
use super::wmi_tlv::{self as wmi, Command};

const FRAME_BYTES: usize = 4096;
/// The one virtual device.
const VDEV: u32 = 0;
const STATION: u32 = 2;
const SCAN_ID: u32 = 0xa000;
const SCAN_REQUESTOR_ID: u32 = 0xa001;

const SCAN_COMPLETED: u32 = 2;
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
const MODE_11A: u32 = 0;
const MODE_11G: u32 = 1;
const PASSIVE: u32 = 1 << 7;
const RADAR: u32 = 1 << 10;

pub struct Station<'a, T: Transport> {
    client: Client<'a, T>,
    frame: &'a mut [u8; FRAME_BYTES],
    pub address: [u8; 6],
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
}

pub const MAX_NETWORKS: usize = 32;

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
        let (mut ssid, mut ssid_length) = ([0; 32], 0);
        let mut elements = &frame[36..];
        while let [id, length, rest @ ..] = elements {
            let Some(value) = rest.get(..usize::from(*length)) else { break };
            if *id == 0 && value.len() <= 32 {
                ssid[..value.len()].copy_from_slice(value);
                ssid_length = value.len();
                break;
            }
            elements = &rest[value.len()..];
        }
        let frequency = match channel {
            1..=13 => 2407 + 5 * channel as u16,
            36..=177 => 5000 + 5 * channel as u16,
            _ => channel as u16,
        };
        let network = Network { ssid, ssid_length, bssid, frequency, snr };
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
    /// Connects the services of the started firmware and initializes it.
    pub fn start(
        transport: &'a mut T,
        frame: &'a mut [u8; FRAME_BYTES],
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
        let mut station = Self { client, frame, address: [0; 6] };
        station.initialize(log)?;
        Ok(station)
    }

    /// Sends a command. Without credits the messages of the firmware are read
    /// until it has given some back; events among them are passed over.
    fn send(&mut self, command: Command) -> Result<(), Failed> {
        let command = command.finish().ok_or(Failed("command too long"))?;
        let mut unused = [0; 2048];
        let mut quiet = 0;
        loop {
            match self.client.send_wmi(command, self.frame) {
                Ok(()) => return Ok(()),
                Err(client::Error::NoCredits) if quiet < PATIENCE => {
                    if self.event(&mut unused)?.is_none() {
                        quiet += 1;
                        self.client.pause();
                    }
                }
                Err(error) => {
                    let _ = writeln!(
                        crate::fault::Console,
                        "wifi: sending {} bytes: {error:?}",
                        command.len()
                    );
                    return Err(Failed("cannot send a command"));
                }
            }
        }
    }

    /// The next WMI event, if one has arrived: its ID and length. It is at the
    /// front of `event` then. Messages for HTC and HTT are dealt with here.
    fn event(&mut self, event: &mut [u8]) -> Result<Option<(u32, usize)>, Failed> {
        let Some(payload) = self
            .client
            .try_receive_wmi(self.frame)
            .map_err(|_| Failed("cannot receive"))?
        else {
            return Ok(None);
        };
        if payload.len() < 4 || payload.len() - 4 > event.len() {
            return Ok(None);
        }
        let id = wmi::word(payload, 0) & 0x00ff_ffff;
        event[..payload.len() - 4].copy_from_slice(&payload[4..]);
        Ok(Some((id, payload.len() - 4)))
    }

    fn wait_for(&mut self, wanted: u32, event: &mut [u8]) -> Result<usize, Failed> {
        let mut quiet = 0;
        while quiet < PATIENCE {
            match self.event(event)? {
                Some((id, length)) if id == wanted => return Ok(length),
                Some(_) => {}
                None => {
                    quiet += 1;
                    self.client.pause();
                }
            }
        }
        Err(Failed("an expected event did not come"))
    }

    fn initialize(&mut self, log: &mut impl Write) -> Result<(), Failed> {
        let mut event = [0; 1600];
        let length = self.wait_for(wmi::SERVICE_READY_EVENT, &mut event)?;
        let elements = &event[..length];
        let ready = wmi::find(elements, wmi::TAG_SERVICE_READY)
            .ok_or(Failed("unexpected service ready event"))?;
        let services = wmi::find(elements, wmi::ARRAY_UINT32).unwrap_or(&[]);
        // Services RX_FULL_REORDER and MGMT_TX_WMI.
        let reorder = wmi::has_service(services, 65);
        let memory_requests = wmi::word(ready, 18);
        let _ = writeln!(
            log,
            "wifi: firmware build {}, management by WMI {}, full reorder {reorder}, {memory_requests} memory requests",
            wmi::word(ready, 0),
            wmi::has_service(services, 76),
        );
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
        let length = self.wait_for(wmi::READY_EVENT, &mut event)?;
        let ready = wmi::find(&event[..length], wmi::TAG_READY)
            .filter(|ready| ready.len() >= 36)
            .ok_or(Failed("unexpected ready event"))?;
        if wmi::word(ready, 8) != 0 {
            return Err(Failed("the firmware refuses the configuration"));
        }
        self.address.copy_from_slice(&ready[24..30]);
        Ok(())
    }

    /// Creates the station device and tells the firmware which channels exist.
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

    /// Listens on all channels and asks who is there.
    pub fn scan(
        &mut self,
        networks: &mut Networks,
        log: &mut impl Write,
    ) -> Result<(), Failed> {
        let mut bytes = [0; 256];
        self.send(start_scan_command(&mut bytes))?;
        let mut event = [0; 2048];
        let start = self.client.now();
        let (mut beacons, mut others) = (0, 0);
        while self.client.now().wrapping_sub(start) < SCAN_TIME {
            let Some((id, length)) = self.event(&mut event)? else {
                self.client.pause();
                continue;
            };
            let elements = &event[..length];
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
                let scan = wmi::find(elements, wmi::TAG_SCAN_EVENT).unwrap_or(&[]);
                let _ = writeln!(
                    log,
                    "wifi: scan event {:#x}, reason {}",
                    wmi::word(scan, 0),
                    wmi::word(scan, 1)
                );
                if wmi::word(scan, 0) == SCAN_COMPLETED {
                    return Ok(());
                }
            } else {
                others += 1;
                if others <= 3 {
                    let _ = writeln!(log, "wifi: event {id:#x} of {length} bytes");
                }
            }
        }
        let _ = writeln!(
            log,
            "wifi: {beacons} management frames, {others} other events"
        );
        Err(Failed("the scan did not finish"))
    }
}

fn start_scan_command<'a>(bytes: &'a mut [u8; 256]) -> Command<'a> {
    let mut command = Command::new(bytes, wmi::START_SCAN);
    command.element(wmi::TAG_START_SCAN, 100);
    command.words(&[
        SCAN_ID, SCAN_REQUESTOR_ID, VDEV, 1, // IDs, device, low priority
        0x1f, 50, 150, 50, 500, // events, dwell and rest times
        0, 0, 0, 20_000, 5, 0x32, // times, flags: statistics, probe requests
        0, 0, 1, 1, 0, 3, // burst, channels, addresses, names, IEs, probes
    ]);
    command.address(&[0; 6]);
    command.address(&[0; 6]);
    command.element(wmi::ARRAY_UINT32, 0);
    // One empty name: any network.
    command.element(wmi::ARRAY_FIXED_STRUCT, 36);
    command.words(&[0; 9]);
    command.element(wmi::ARRAY_FIXED_STRUCT, 8);
    command.address(&[0xff; 6]);
    command.element(wmi::ARRAY_BYTE, 0);
    command
}

/// The description of a channel, as scan list and start of a device want it.
fn channel(command: &mut Command, frequency: u16, radar: bool) {
    let mode = if frequency < 3000 { MODE_11G } else { MODE_11A };
    let flags = if radar { PASSIVE | RADAR } else { 0 };
    let frequency = u32::from(frequency);
    // Powers are in half dBm: 20 dBm.
    command.words(&[frequency, frequency, 0, mode | flags, 40 << 8 | 40 << 16, 40 << 8]);
}

#[cfg(test)]
mod tests {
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
                    if let Some(response) = self.completion.take() {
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

    fn frame(endpoint: u8, payload: &[u8]) -> Vec<u8> {
        let mut frame = vec![0; super::super::htc::HEADER_LEN + payload.len()];
        frame[0] = endpoint;
        frame[2..4].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        frame[super::super::htc::HEADER_LEN..].copy_from_slice(payload);
        frame
    }

    fn connected(service: u16, endpoint: u8) -> Vec<u8> {
        let mut response = [0; 8];
        response[0..2].copy_from_slice(&super::super::htc::MSG_CONNECT_SERVICE_RESPONSE.to_le_bytes());
        response[2..4].copy_from_slice(&service.to_le_bytes());
        response[5] = endpoint;
        response[6..8].copy_from_slice(&512u16.to_le_bytes());
        frame(endpoint, &response)
    }

    fn ready() -> Vec<u8> {
        let mut response = [0; 8];
        response[0..2].copy_from_slice(&super::super::htc::MSG_READY.to_le_bytes());
        response[2..4].copy_from_slice(&16u16.to_le_bytes());
        response[4..6].copy_from_slice(&256u16.to_le_bytes());
        response[6] = 9;
        frame(0, &response)
    }

    fn service_ready() -> Vec<u8> {
        let mut payload = vec![0; 4];
        payload[0..4].copy_from_slice(&wmi::SERVICE_READY_EVENT.to_le_bytes());
        payload.extend_from_slice(&76u16.to_le_bytes());
        payload.extend_from_slice(&wmi::TAG_SERVICE_READY.to_le_bytes());
        payload.extend_from_slice(&[0; 76]);
        payload.extend_from_slice(&0u16.to_le_bytes());
        payload.extend_from_slice(&wmi::ARRAY_UINT32.to_le_bytes());
        frame(2, &payload)
    }

    fn ready_event() -> Vec<u8> {
        let mut payload = vec![0; 4];
        payload[0..4].copy_from_slice(&wmi::READY_EVENT.to_le_bytes());
        payload.extend_from_slice(&36u16.to_le_bytes());
        payload.extend_from_slice(&wmi::TAG_READY.to_le_bytes());
        payload.extend_from_slice(&[0; 36]);
        frame(2, &payload)
    }

    fn scan_completed() -> Vec<u8> {
        let mut payload = vec![0; 4];
        payload[0..4].copy_from_slice(&wmi::SCAN_EVENT.to_le_bytes());
        payload.extend_from_slice(&24u16.to_le_bytes());
        payload.extend_from_slice(&wmi::TAG_SCAN_EVENT.to_le_bytes());
        payload.extend_from_slice(&SCAN_COMPLETED.to_le_bytes());
        payload.extend_from_slice(&[0; 20]);
        frame(2, &payload)
    }

    #[test]
    fn scan_uses_reference_ids_and_waits_for_a_late_completion() {
        let mut bytes = [0; 256];
        let command = start_scan_command(&mut bytes).finish().unwrap();
        let scan = wmi::find(&command[4..], wmi::TAG_START_SCAN).unwrap();
        assert_eq!(wmi::word(scan, 0), SCAN_ID);
        assert_eq!(wmi::word(scan, 1), SCAN_REQUESTOR_ID);

        let mut transport = Mock::new(vec![
            ready(),
            connected(SERVICE_HTT_DATA, 3),
            connected(SERVICE_WMI_CONTROL, 2),
            service_ready(),
            ready_event(),
        ]);
        transport.completion_at = Some(3100);
        transport.completion = Some(scan_completed());
        transport.now = 1500;
        let mut frame = [0; FRAME_BYTES];
        let mut log = std::string::String::new();
        let mut station = Station::start(&mut transport, &mut frame, &mut log).unwrap();
        let mut networks = Networks::new();
        station.scan(&mut networks, &mut log).unwrap();
        let sent = &transport.writes.last().unwrap().1;
        let payload = &sent[super::super::htc::HEADER_LEN..];
        let scan = wmi::find(&payload[4..], wmi::TAG_START_SCAN).unwrap();
        assert_eq!(wmi::word(scan, 0), SCAN_ID);
        assert_eq!(wmi::word(scan, 1), SCAN_REQUESTOR_ID);
    }

    #[test]
    fn scan_times_out_without_a_completion_event() {
        let mut transport = Mock::new(vec![
            ready(),
            connected(SERVICE_HTT_DATA, 3),
            connected(SERVICE_WMI_CONTROL, 2),
            service_ready(),
            ready_event(),
        ]);
        transport.now = 1500;
        let mut frame = [0; FRAME_BYTES];
        let mut log = std::string::String::new();
        let mut station = Station::start(&mut transport, &mut frame, &mut log).unwrap();
        let mut networks = Networks::new();
        assert!(station.scan(&mut networks, &mut log).is_err());
        assert!(log.contains("the scan did not finish") || log.contains("management frames"));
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
