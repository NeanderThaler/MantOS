use crate::discovery::{control_raw, DeviceInfo};
use crate::usb::{Device, Error, Host, Route, Speed};
use rtl8188cus::baseband;
use rtl8188cus::beacon::parse_beacon;
use rtl8188cus::efuse::{BoardType, ReadMap};
use rtl8188cus::firmware::{Image, Progress, Registers, Upload};
#[cfg(rtl8188cus_join)]
use rtl8188cus::join;
#[cfg(rtl8188cus_wpa)]
mod data_trial;
#[cfg(rtl8188cus_wpa)]
mod handshake;
use rtl8188cus::mac::Llt;
use rtl8188cus::power::PowerUp;
use rtl8188cus::receive;
use rtl8188cus::rx::RxPacket;
use rtl8188cus::usb::endpoints;
#[cfg(rtl8188cus_active_probe)]
use rtl8188cus::{active_probe, tx};

#[cfg(rtl8188cus_join)]
const SSID: &[u8] = include_bytes!(env!("RTL8188CUS_JOIN_SSID"));
#[cfg(rtl8188cus_join)]
const FIRST_KEY_TIMEOUT_MS: u64 = 2_000;

#[cfg(rtl8188cus_join)]
enum Join {
    #[cfg(rtl8188cus_wpa)]
    WaitSecret,
    Discover,
    Authenticate([u8; 6]),
    Associate([u8; 6]),
    WaitKey { ap: [u8; 6], until: u64, rx: KeyRx },
    #[cfg(rtl8188cus_wpa)]
    Exchange([u8; 6], handshake::Handshake),
    #[cfg(rtl8188cus_wpa)]
    Protected(data_trial::Trial),
    Done,
}

#[cfg(rtl8188cus_join)]
#[derive(Default)]
struct KeyRx {
    assoc_sequence: [u8; 2],
    assoc_retries: u16,
    malformed: u16,
    trailing: u16,
    bad_data: u16,
    clean_data: u16,
    eapol: u16,
}

#[cfg(rtl8188cus_join)]
impl KeyRx {
    fn observe(&mut self, bytes: &[u8], own: [u8; 6], ap: [u8; 6]) {
        let Ok((packet, tail)) = RxPacket::parse_prefix(bytes) else {
            self.malformed = self.malformed.saturating_add(1);
            return;
        };
        let frame = packet.frame;
        let count = if !tail.is_empty() {
            &mut self.trailing
        } else if !packet.has_frame_error()
            && join::retried_association(frame, own, ap, self.assoc_sequence)
        {
            &mut self.assoc_retries
        } else if frame.len() < 24 || frame[0] & 0x0c != 8
            || frame[4..10] != own || frame[10..16] != ap
        {
            return;
        } else if packet.has_frame_error() {
            &mut self.bad_data
        } else if join::eapol_payload(frame, own, ap).is_some() {
            &mut self.eapol
        } else {
            &mut self.clean_data
        };
        *count = count.saturating_add(1);
    }

    fn report(&self) {
        report(format_args!(
            "rtl8188cus key RX malformed={} trailing={} peer bad={} other={} eapol={}",
            self.malformed, self.trailing, self.bad_data, self.clean_data, self.eapol
        ));
        report(format_args!("rtl8188cus association response retries={}", self.assoc_retries));
    }
}
use rtl8188cus::{phy, profile, rf_init, rf_read};

#[cfg(not(rtl8188cus_join))]
const TEST_CHANNEL: u8 = 6;
const SYS_CFG: u16 = 0x00f0;
const UNSUPPORTED_CHIP: u32 = (1 << 27) | (1 << 23) | (1 << 19);
#[cfg(rtl8188cus_active_probe)]
const TX_SETUP: &[(u16, &[u8])] = &[
    (0x0214, &[0]),                // No normal-priority pages on this two-pipe chip.
    (0x0200, &[9, 8, 0xe7, 0x80]), // High, low, public and load.
    (0x0424, &[0xf9]),
    (0x0425, &[0xf9]),
    (0x045d, &[0xf9]),
    (0x0114, &[0xf9]),
    (0x0209, &[0xf9]),
];

const FIRMWARE: &[u8] = include_bytes!(env!("RTL8188CUS_PROBE_FIRMWARE"));

struct Port<'a, H> {
    host: &'a mut H,
    route: Route,
    address: u8,
}

impl<H: Host> Registers for Port<'_, H> {
    type Error = Error;

    fn read(&mut self, register: u16, data: &mut [u8]) -> Result<(), Error> {
        self.transfer(0xc0, register, data)
    }

    fn write(&mut self, register: u16, data: &[u8]) -> Result<(), Error> {
        let mut buffer = [0; 64];
        let output = buffer.get_mut(..data.len()).ok_or(Error::Buffer)?;
        output.copy_from_slice(data);
        self.transfer(0x40, register, output)
    }
}

impl<H: Host> Port<'_, H> {
    fn transfer(&mut self, kind: u8, register: u16, data: &mut [u8]) -> Result<(), Error> {
        self.host.renew();
        let size = control_raw(
            self.host,
            self.route,
            self.address,
            kind,
            5,
            register,
            0,
            data,
        )?;
        if size != data.len() {
            return Err(Error::Transfer);
        }
        Ok(())
    }
}

enum Stage {
    Power(PowerUp, Image<'static>),
    Queues(Llt, Image<'static>),
    Upload(Upload<'static>),
    Baseband(baseband::Enable),
    Factory(ReadMap),
    Profile(usize),
    Radio(rf_init::Init<'static>),
    ChannelRead(rf_read::ChannelRead),
    Tune(phy::Tuner),
    ReceiveSetup(receive::Setup),
    #[cfg(rtl8188cus_active_probe)]
    TxPrepare(usize),
    Receive {
        until: u64,
        packets: u32,
        good: u32,
        beacons: u32,
        responses: u32,
    },
    Done,
}

pub(super) enum StartError {
    Speed,
    Endpoints(rtl8188cus::usb::Error),
    Firmware(rtl8188cus::firmware::Error),
}

impl core::fmt::Display for StartError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Speed => f.write_str("expected a high-speed device"),
            Self::Endpoints(error) => write!(f, "endpoint selection: {error:?}"),
            Self::Firmware(error) => write!(f, "invalid firmware: {error:?}"),
        }
    }
}

pub(super) struct Probe {
    pub port: u8,
    route: Route,
    device: Device,
    buffer: [u8; 2048],
    stage: Stage,
    wait_until: u64,
    #[cfg(rtl8188cus_active_probe)]
    station: [u8; 6],
    #[cfg(rtl8188cus_join)]
    join: Join,
    #[cfg(rtl8188cus_join)]
    scan_channel: u8,
    #[cfg(rtl8188cus_join)]
    channel_bits: u32,
    #[cfg(rtl8188cus_join)]
    scan_until: u64,
    #[cfg(rtl8188cus_wpa)]
    key: Option<TrialPmk>,
    #[cfg(rtl8188cus_wpa)]
    data_endpoint: u8,
}

#[cfg(rtl8188cus_wpa)]
struct TrialPmk([u8; 32]);

#[cfg(rtl8188cus_wpa)]
impl Drop for TrialPmk {
    fn drop(&mut self) {
        mantos_core::net::wpa::wipe(&mut self.0);
    }
}

impl Probe {
    #[cfg(rtl8188cus_http)]
    pub(super) fn application_link(&self) -> bool {
        matches!(&self.join, Join::Protected(trial) if trial.online)
    }
    pub fn new(info: &DeviceInfo, port: u8) -> Result<Self, StartError> {
        if info.route.speed != Speed::High {
            return Err(StartError::Speed);
        }
        let endpoints = endpoints(&info.configuration[..info.configuration_len])
            .map_err(StartError::Endpoints)?;
        let image = Image::parse(FIRMWARE).map_err(StartError::Firmware)?;
        Ok(Self {
            port,
            route: info.route,
            device: Device {
                address: info.address,
                bulk_in: endpoints.bulk_in,
                bulk_out: endpoints.bulk_out[0],
            },
            buffer: [0; 2048],
            stage: Stage::Power(PowerUp::new(), image),
            wait_until: 0,
            #[cfg(rtl8188cus_active_probe)]
            station: [0; 6],
            #[cfg(rtl8188cus_join)]
            join: if cfg!(rtl8188cus_wpa) {
                #[cfg(rtl8188cus_wpa)]
                {
                    Join::WaitSecret
                }
                #[cfg(not(rtl8188cus_wpa))]
                {
                    unreachable!()
                }
            } else {
                Join::Discover
            },
            #[cfg(rtl8188cus_join)]
            scan_channel: 1,
            #[cfg(rtl8188cus_join)]
            channel_bits: 0,
            #[cfg(rtl8188cus_join)]
            scan_until: 0,
            #[cfg(rtl8188cus_wpa)]
            key: None,
            #[cfg(rtl8188cus_wpa)]
            data_endpoint: endpoints.bulk_out[1],
        })
    }

    pub fn step(&mut self, host: &mut impl Host, now: u64) -> Result<(), Error> {
        if now < self.wait_until || matches!(self.stage, Stage::Done) {
            return Ok(());
        }
        let mut io = Port {
            host,
            route: self.route,
            address: self.device.address,
        };
        let stage = core::mem::replace(&mut self.stage, Stage::Done);
        match stage {
            Stage::Power(mut power, image) => match power.step(&mut io) {
                Ok(Progress::Ready) => {
                    report(format_args!("rtl8188cus power ready"));
                    self.stage = Stage::Queues(Llt::new(), image);
                }
                Ok(progress) => {
                    self.wait(now, progress);
                    self.stage = Stage::Power(power, image);
                }
                Err(error) => report(format_args!("rtl8188cus power failed: {error:?}")),
            },
            Stage::Queues(mut queues, image) => match queues.step(&mut io) {
                Ok(Progress::Ready) => {
                    report(format_args!(
                        "rtl8188cus LLT ready; firmware version {:04x}",
                        image.version
                    ));
                    self.stage = Stage::Upload(Upload::new(image));
                }
                Ok(progress) => {
                    self.wait(now, progress);
                    self.stage = Stage::Queues(queues, image);
                }
                Err(error) => report(format_args!("rtl8188cus LLT failed: {error:?}")),
            },
            Stage::Upload(mut upload) => match upload.step(&mut io) {
                Ok(Progress::Ready) => {
                    report(format_args!("rtl8188cus firmware ready"));
                    self.stage = Stage::Baseband(baseband::Enable::default());
                }
                Ok(progress) => {
                    self.wait(now, progress);
                    self.stage = Stage::Upload(upload);
                }
                Err(error) => report(format_args!("rtl8188cus firmware failed: {error:?}")),
            },
            Stage::Baseband(mut enable) => match enable.step(&mut io) {
                Ok(Progress::Ready) => {
                    report(format_args!(
                        "rtl8188cus baseband clock/reset preamble complete"
                    ));
                    self.stage = Stage::Factory(ReadMap::new());
                }
                Ok(progress) => {
                    self.wait(now, progress);
                    self.stage = Stage::Baseband(enable);
                }
                Err(error) => report(format_args!("rtl8188cus baseband failed: {error:?}")),
            },
            Stage::Factory(mut factory) => match factory.step(&mut io) {
                Ok(Progress::Ready) => match factory.map().map(|map| (map, map.board_type())) {
                    Some((_map, Ok(board))) => {
                        #[cfg(rtl8188cus_active_probe)]
                        self.station.copy_from_slice(&_map.bytes()[0x16..0x1c]);
                        report(format_args!("rtl8188cus factory board: {board:?}"));
                        let mut config = [0; 4];
                        match io.read(SYS_CFG, &mut config) {
                            Ok(())
                                if board == BoardType::Dongle
                                    && u32::from_le_bytes(config) & UNSUPPORTED_CHIP == 0
                                    && config != [0; 4] =>
                            {
                                self.stage = Stage::Profile(0)
                            }
                            Ok(()) => report(format_args!(
                                "rtl8188cus radio failed: unsupported chip/board profile"
                            )),
                            Err(error) => {
                                report(format_args!("rtl8188cus radio failed: SYS_CFG {error:?}"))
                            }
                        }
                    }
                    Some((_, Err(error))) => {
                        report(format_args!("rtl8188cus factory map rejected: {error:?}"))
                    }
                    None => report(format_args!(
                        "rtl8188cus factory read finished without a map"
                    )),
                },
                Ok(progress) => {
                    self.wait(now, progress);
                    self.stage = Stage::Factory(factory);
                }
                Err(error) => report(format_args!("rtl8188cus factory read failed: {error:?}")),
            },
            Stage::Profile(index) => {
                let entry = profile::BASEBAND_WRITES.get(index).or_else(|| {
                    index
                        .checked_sub(profile::BASEBAND_WRITES.len())
                        .and_then(|offset| profile::AGC_WRITES.get(offset))
                });
                if let Some(&(register, value)) = entry {
                    match io.write(register, &value.to_le_bytes()) {
                        Ok(()) => self.stage = Stage::Profile(index + 1),
                        Err(error) => report(format_args!(
                            "rtl8188cus radio failed: baseband {register:04x}: {error:?}"
                        )),
                    }
                } else if let Some(radio) = rf_init::Init::new(profile::RF_PATH_A) {
                    self.stage = Stage::Radio(radio);
                } else {
                    report(format_args!("rtl8188cus radio failed: empty RF profile"));
                }
            }
            Stage::Radio(mut radio) => match radio.step(&mut io) {
                Ok(Progress::Ready) => self.stage = Stage::ChannelRead(rf_read::ChannelRead::new()),
                Ok(progress) => {
                    self.wait(now, progress);
                    self.stage = Stage::Radio(radio);
                }
                Err(error) => report(format_args!("rtl8188cus radio failed: RF setup {error:?}")),
            },
            Stage::ChannelRead(mut read) => match read.step(&mut io) {
                Ok(rf_read::Outcome::Value(value)) if !matches!(value, 0 | 0x000f_ffff) => {
                    #[cfg(rtl8188cus_join)]
                    let channel = {
                        self.channel_bits = value;
                        self.scan_channel
                    };
                    #[cfg(not(rtl8188cus_join))]
                    let channel = TEST_CHANNEL;
                    match phy::Tuner::new(channel, value) {
                        Ok(tune) => self.stage = Stage::Tune(tune),
                        Err(error) => report(format_args!(
                            "rtl8188cus radio failed: channel setup {error:?}"
                        )),
                    }
                }
                Ok(rf_read::Outcome::Value(value)) => report(format_args!(
                    "rtl8188cus radio failed: invalid RF channel readback {value:05x}"
                )),
                Ok(outcome) => {
                    if let rf_read::Outcome::WaitMillis(delay) = outcome {
                        self.wait(now, Progress::WaitMillis(delay));
                    }
                    self.stage = Stage::ChannelRead(read);
                }
                Err(error) => report(format_args!(
                    "rtl8188cus radio failed: channel read {error:?}"
                )),
            },
            Stage::Tune(mut tune) => match tune.step(&mut io) {
                Ok(Progress::Ready) => {
                    report(format_args!("rtl8188cus initial radio tune complete"));
                    let setup = if cfg!(rtl8188cus_join) {
                        receive::Setup::with_association()
                    } else if cfg!(rtl8188cus_active_probe) {
                        receive::Setup::with_probe_responses()
                    } else {
                        receive::Setup::new()
                    };
                    self.stage = Stage::ReceiveSetup(setup);
                }
                Ok(progress) => {
                    self.wait(now, progress);
                    self.stage = Stage::Tune(tune);
                }
                Err(error) => report(format_args!("rtl8188cus radio failed: tune {error:?}")),
            },
            Stage::ReceiveSetup(mut setup) => match setup.step(&mut io) {
                Ok(Progress::Ready) => {
                    report(format_args!(
                        "rtl8188cus receive filters ready; polling ep {}",
                        self.device.bulk_in
                    ));
                    #[cfg(rtl8188cus_active_probe)]
                    {
                        self.stage = Stage::TxPrepare(0);
                    }
                    #[cfg(not(rtl8188cus_active_probe))]
                    {
                        self.stage = receive_window(now);
                    }
                }
                Ok(progress) => {
                    self.wait(now, progress);
                    self.stage = Stage::ReceiveSetup(setup);
                }
                Err(error) => report(format_args!("rtl8188cus receive setup failed: {error:?}")),
            },
            #[cfg(rtl8188cus_active_probe)]
            Stage::TxPrepare(index) => {
                if self.station[0] & 1 != 0 || self.station == [0; 6] {
                    report(format_args!(
                        "rtl8188cus TX failed: invalid factory station address"
                    ));
                } else if let Some(&(register, data)) = TX_SETUP.get(index) {
                    match io.write(register, data) {
                        Ok(()) => self.stage = Stage::TxPrepare(index + 1),
                        Err(error) => report(format_args!(
                            "rtl8188cus TX failed: setup {register:04x}: {error:?}"
                        )),
                    }
                } else if index == TX_SETUP.len() {
                    let mut dma = [0; 2];
                    let setup = io.read(0x010c, &mut dma).and_then(|()| {
                        // Management/high/voice/video high, BE/BK low. Preserve RX settings.
                        io.write(0x010c, &[(dma[0] & 7) | 0xf0, 0xf5])
                    });
                    match setup {
                        Ok(()) => self.stage = Stage::TxPrepare(index + 1),
                        Err(error) => report(format_args!(
                            "rtl8188cus TX failed: queue mapping: {error:?}"
                        )),
                    }
                } else if index == TX_SETUP.len() + 1 {
                    match io
                        .write(0x0610, &self.station[..4])
                        .and_then(|()| io.write(0x0614, &self.station[4..]))
                    {
                        Ok(()) => self.stage = Stage::TxPrepare(index + 1),
                        Err(error) => report(format_args!(
                            "rtl8188cus TX failed: station address: {error:?}"
                        )),
                    }
                } else {
                    let mut bytes = [0; 72];
                    let params = tx::TxParams {
                        kind: tx::TxKind::Management,
                        rate: 0,
                        sequence: 0,
                        rate_id: 6,
                        mac_id: 0,
                        group_address: true,
                    };
                    match tx::encode_packet(
                        &active_probe::request(self.station),
                        params,
                        &mut bytes,
                    ) {
                        Ok(size) => {
                            host.renew();
                            // A short transfer terminates this request at the USB level (the
                            // high-speed bulk endpoint has a 512-byte maximum packet size).
                            match host.bulk_out(self.device, &bytes[..size]) {
                                Ok(()) => {
                                    report(format_args!("rtl8188cus probe request submitted"));
                                    self.stage = receive_window(now);
                                }
                                Err(error) => report(format_args!(
                                    "rtl8188cus TX failed: bulk OUT: {error:?}"
                                )),
                            }
                        }
                        Err(error) => {
                            report(format_args!("rtl8188cus TX failed: descriptor: {error:?}"))
                        }
                    }
                }
            }
            Stage::Receive {
                until,
                mut packets,
                mut good,
                mut beacons,
                responses,
            } => {
                #[cfg(rtl8188cus_active_probe)]
                let mut responses = responses;
                #[cfg(rtl8188cus_wpa)]
                if matches!(self.join, Join::WaitSecret) && now < until {
                    match handshake::load_key() {
                        Ok(Some(key)) => {
                            self.key = Some(TrialPmk(key));
                            self.join = Join::Discover;
                            self.scan_until = 0;
                            self.stage = receive_window(now);
                            return Ok(());
                        }
                        Ok(None) => {}
                        Err(error) => {
                            report(format_args!(
                                "rtl8188cus WPA2 trial key rejected: {error:?}"
                            ));
                            return Ok(());
                        }
                    }
                }
                #[cfg(rtl8188cus_join)]
                if let Join::WaitKey { until: key_until, ref rx, .. } = self.join {
                    if now >= key_until && now < until && self.scan_channel < 11 {
                        rx.report();
                        report(format_args!(
                            "rtl8188cus WPA2 message 1 timeout on channel {}; continuing scan",
                            self.scan_channel
                        ));
                        self.join = Join::Discover;
                        self.scan_until = now;
                    }
                }
                #[cfg(rtl8188cus_join)]
                if self.scan_until == 0 {
                    self.scan_until = now + 650;
                } else if now >= self.scan_until
                    && matches!(self.join, Join::Discover)
                    && self.scan_channel < 11
                {
                    self.scan_channel += 1;
                    let mut tune = phy::Tuner::new(self.scan_channel, self.channel_bits)
                        .map_err(|_| Error::Descriptor)?;
                    match tune.step(&mut io) {
                        Ok(Progress::WaitMillis(delay)) => {
                            self.wait(now, Progress::WaitMillis(delay))
                        }
                        _ => {
                            report(format_args!(
                                "rtl8188cus association failed: channel retune"
                            ));
                            return if host.controller_failed() {
                                Err(Error::Transfer)
                            } else {
                                Ok(())
                            };
                        }
                    }
                    self.scan_until = self.wait_until + 650;
                    self.stage = Stage::Receive {
                        until,
                        packets,
                        good,
                        beacons,
                        responses,
                    };
                    return Ok(());
                }
                if now >= until {
                    #[cfg(rtl8188cus_join)]
                    if let Join::WaitKey { ref rx, .. } = self.join {
                        rx.report();
                    }
                    #[cfg(rtl8188cus_wpa)]
                    if matches!(self.join, Join::Protected(_)) {
                        handshake::clear_keys(host, self.route, self.device.address);
                        self.join = Join::Done;
                    }
                    #[cfg(rtl8188cus_join)]
                    if !matches!(self.join, Join::Done) {
                        let waiting = match self.join {
                            #[cfg(rtl8188cus_wpa)]
                            Join::WaitSecret => "sealed WPA2 key not supplied",
                            Join::Discover => "scan ended without a usable WPA2-PSK access point",
                            Join::Authenticate(_) => "authentication response timeout",
                            Join::Associate(_) => "association response timeout",
                            Join::WaitKey { .. } => "WPA2 message 1 timeout",
                            #[cfg(rtl8188cus_wpa)]
                            Join::Exchange(..) => "WPA2 message 3 timeout",
                            #[cfg(rtl8188cus_wpa)]
                            Join::Protected(..) => "protected receive window incomplete",
                            Join::Done => "complete",
                        };
                        report(format_args!("rtl8188cus association failed: {waiting}"));
                        self.join = Join::Done;
                        #[cfg(rtl8188cus_wpa)]
                        {
                            self.key = None;
                        }
                    }
                    report(format_args!(
                        "rtl8188cus receive window packets={packets} clean={good} beacons={beacons} responses={responses}"
                    ));
                } else {
                    #[cfg(rtl8188cus_wpa)]
                    if let Join::Protected(ref mut trial) = self.join {
                        if let Err(error) = trial.poll(
                            host,
                            Device {
                                bulk_out: self.data_endpoint,
                                ..self.device
                            },
                            self.station,
                            now,
                        ) {
                            handshake::clear_keys(host, self.route, self.device.address);
                            self.join = Join::Done;
                            report(format_args!("rtl8188cus Wi-Fi data failed: {error:?}"));
                            return if host.controller_failed() {
                                Err(Error::Transfer)
                            } else {
                                Ok(())
                            };
                        }
                    }
                    host.renew();
                    match host.bulk_in(self.device, &mut self.buffer) {
                        Ok(size) => {
                            if size != 0 {
                                packets += 1;
                                #[cfg(rtl8188cus_join)]
                                if let (Join::WaitKey { ap, ref mut rx, .. }, Some(bytes)) =
                                    (&mut self.join, self.buffer.get(..size))
                                {
                                    rx.observe(bytes, self.station, *ap);
                                }
                                if let Some(packet) = self
                                    .buffer
                                    .get(..size)
                                    .and_then(|data| RxPacket::parse(data).ok())
                                    .filter(|packet| !packet.has_frame_error())
                                {
                                    good += 1;
                                    if parse_beacon(packet.frame).is_ok() {
                                        beacons += 1;
                                    }
                                    #[cfg(rtl8188cus_active_probe)]
                                    if active_probe::is_response(packet.frame, self.station) {
                                        responses += 1;
                                    }
                                    #[cfg(rtl8188cus_join)]
                                    if let Err(error) = join_step(
                                        host,
                                        self.device,
                                        self.station,
                                        &mut self.join,
                                        &packet,
                                        self.scan_channel,
                                        #[cfg(rtl8188cus_wpa)]
                                        &mut self.key,
                                        #[cfg(rtl8188cus_wpa)]
                                        self.data_endpoint,
                                        self.route,
                                        now,
                                    ) {
                                        report(format_args!(
                                            "rtl8188cus association failed: {error:?}"
                                        ));
                                        self.join = Join::Done;
                                    }
                                }
                            }
                            self.stage = Stage::Receive {
                                until,
                                packets,
                                good,
                                beacons,
                                responses,
                            };
                            self.wait_until = now + 10;
                        }
                        Err(error) => {
                            #[cfg(rtl8188cus_wpa)]
                            if matches!(self.join, Join::Protected(..)) {
                                handshake::clear_keys(host, self.route, self.device.address);
                            }
                            report(format_args!("rtl8188cus bulk receive failed: {error:?}"))
                        }
                    }
                }
            }
            Stage::Done => {}
        }
        if host.controller_failed() {
            Err(Error::Transfer)
        } else {
            Ok(())
        }
    }

    fn wait(&mut self, now: u64, progress: Progress) {
        if let Progress::WaitMillis(delay) = progress {
            self.wait_until = now + u64::from(delay);
        }
    }
}

fn receive_window(now: u64) -> Stage {
    Stage::Receive {
        until: now + if cfg!(rtl8188cus_join) { 16_000 } else { 3_000 },
        packets: 0,
        good: 0,
        beacons: 0,
        responses: 0,
    }
}

#[cfg(rtl8188cus_join)]
fn join_step(
    host: &mut impl Host,
    device: Device,
    own: [u8; 6],
    state: &mut Join,
    packet: &RxPacket<'_>,
    channel: u8,
    #[cfg(rtl8188cus_wpa)] key: &mut Option<TrialPmk>,
    #[cfg(rtl8188cus_wpa)] data_endpoint: u8,
    route: Route,
    now: u64,
) -> Result<(), Error> {
    let frame = packet.frame;
    fn send(
        host: &mut impl Host,
        device: Device,
        frame: &[u8],
        sequence: u16,
    ) -> Result<(), Error> {
        let mut bytes = [0; 152];
        let params = tx::TxParams {
            kind: tx::TxKind::Management,
            rate: 0,
            sequence,
            rate_id: 6,
            mac_id: 0,
            group_address: false,
        };
        let len = tx::encode_packet(frame, params, &mut bytes).map_err(|_| Error::Buffer)?;
        host.renew();
        host.bulk_out(device, &bytes[..len])
    }
    match *state {
        #[cfg(rtl8188cus_wpa)]
        Join::WaitSecret => {}
        Join::Discover => {
            if let Some(ap) = join::candidate(frame, SSID, channel) {
                let rates = join::basic_response_rates(&frame[rtl8188cus::beacon::BEACON_FIXED_LEN..]);
                let mut port = Port { host, route, address: device.address };
                port.write(0x0440, &rates.to_le_bytes())?;
                // Legacy, non-HT SIFS at the six timing controls used by RTL8192CU.
                for register in [0x0515, 0x0517, 0x0429, 0x063b, 0x063d, 0x063f] {
                    port.write(register, &[10])?;
                }
                let mut actual = [0; 2];
                port.read(0x0440, &mut actual)?;
                if u16::from_le_bytes(actual) != rates {
                    report(format_args!("rtl8188cus response-rate register readback mismatch"));
                    return Err(Error::Transfer);
                }
                report(format_args!("rtl8188cus legacy response rates={rates:04x} SIFS=10"));
                send(host, device, &join::authentication(own, ap), 1)?;
                report(format_args!(
                    "rtl8188cus authentication request submitted on channel {channel}"
                ));
                *state = Join::Authenticate(ap);
            }
        }
        Join::Authenticate(ap) => {
            if let Some(status) = join::response(frame, own, ap, true) {
                if status != 0 {
                    report(format_args!(
                        "rtl8188cus association failed: authentication status {status}"
                    ));
                    *state = Join::Done;
                } else {
                    report(format_args!("rtl8188cus authentication accepted"));
                    let mut request = [0; 100];
                    let len =
                        join::association(own, ap, SSID, &mut request).ok_or(Error::Buffer)?;
                    send(host, device, &request[..len], 2)?;
                    *state = Join::Associate(ap);
                }
            }
        }
        Join::Associate(ap) => {
            if let Some(status) = join::response(frame, own, ap, false) {
                if status == 0 {
                    #[cfg(rtl8188cus_wpa)]
                    {
                        let aid = u16::from_le_bytes([frame[28], frame[29]]) & 0x3fff;
                        if !(1..=2007).contains(&aid) {
                            report(format_args!("rtl8188cus invalid association ID"));
                            return Err(Error::Transfer);
                        }
                        let mut port = Port {
                            host,
                            route,
                            address: device.address,
                        };
                        let mut media = [0];
                        let (config_before, data_before) = receive::filter_state(&mut port)?;
                        port.read(0x0102, &mut media)?;
                        port.write(0x0102, &[(media[0] & !3) | 2])?;
                        port.write(0x06a8, &(0xc000 | aid).to_le_bytes())?;
                        let (config_after, data_after) = receive::filter_state(&mut port)?;
                        report(format_args!(
                            "rtl8188cus RX filters cfg={config_before:08x}/{config_after:08x} data={data_before:04x}/{data_after:04x}"
                        ));
                    }
                    report(format_args!(
                        "rtl8188cus association accepted; WPA2 keys not negotiated"
                    ));
                    *state = Join::WaitKey {
                        ap,
                        until: now + FIRST_KEY_TIMEOUT_MS,
                        rx: KeyRx {
                            assoc_sequence: [frame[22], frame[23]],
                            ..KeyRx::default()
                        },
                    };
                } else {
                    report(format_args!(
                        "rtl8188cus association failed: status {status}"
                    ));
                    *state = Join::Done;
                }
            }
        }
        Join::WaitKey { ap, ref rx, .. } => {
            if join::starts_four_way_handshake(frame, own, ap) {
                rx.report();
                report(format_args!("rtl8188cus WPA2 message 1 received"));
                #[cfg(rtl8188cus_wpa)]
                {
                    let key = key.take().ok_or(Error::Transfer)?;
                    let mut session = handshake::Handshake::new(key.0, own, ap)?;
                    let eapol = join::eapol_payload(frame, own, ap).ok_or(Error::Transfer)?;
                    session.step(
                        host,
                        Device {
                            bulk_out: data_endpoint,
                            ..device
                        },
                        route,
                        own,
                        ap,
                        eapol,
                    )?;
                    *state = Join::Exchange(ap, session);
                }
                #[cfg(not(rtl8188cus_wpa))]
                {
                    *state = Join::Done;
                }
            }
        }
        #[cfg(rtl8188cus_wpa)]
        Join::Exchange(ap, ref mut session) => {
            if let Some(eapol) = join::eapol_payload(frame, own, ap) {
                if let Some(group) = session.step(
                    host,
                    Device {
                        bulk_out: data_endpoint,
                        ..device
                    },
                    route,
                    own,
                    ap,
                    eapol,
                )? {
                    *state = Join::Protected(data_trial::Trial::start(ap, own, group, now));
                }
            }
        }
        #[cfg(rtl8188cus_wpa)]
        Join::Protected(ref mut trial) => trial.receive(own, packet, now),
        Join::Done => {}
    }
    Ok(())
}

pub(super) fn report(message: core::fmt::Arguments<'_>) {
    crate::usb_diagnosis::with_log(|log| log.event(crate::usb_diagnosis::time_ms(), message));
}
