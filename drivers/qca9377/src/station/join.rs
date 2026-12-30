//! Joining a network: the access point's channel, authentication and
//! association. The key handshake follows in `handshake`.
//!
//! The order of the firmware commands is that of ath10k with mac80211. This
//! firmware has no management transmit command, so ath10k sends such frames
//! over HTT with the management transmit mode (`ath10k_htt_tx_hl`).

use core::fmt::Write;

use super::{Failed, Handshake, Network, Station, CHANNELS, VDEV};
use crate::association::{self, PeerAssoc};
use crate::client;
use crate::htt;
use crate::ieee80211::{self, AssociationRequest};
use crate::transport::Transport;
use crate::wmi_tlv::{self as wmi, Command};

/// Flags of a transmit descriptor: management frame, with its header, not
/// encrypted by the firmware.
const TX_MANAGEMENT: u8 = 3 << 5 | 1 << 2 | 1;
/// Traffic class of management frames, and the mark of the frame numbers which
/// ath10k uses over USB.
const TX_MANAGEMENT_CLASS: u16 = 17 << 6;
const TX_POSTPONED: u16 = 1 << 11;

const AUTHENTICATION: u8 = 0xb0;
const ASSOCIATION_REQUEST: u8 = 0x00;
const ASSOCIATION_RESPONSE: u8 = 0x10;
pub(super) const DEAUTHENTICATION: u8 = 0xc0;
pub(super) const DISASSOCIATION: u8 = 0xa0;
/// Reason of a deauthentication: the station leaves.
const LEAVING: u16 = 3;

/// How long one answer of the access point is waited for, and how often the
/// question is repeated.
const ANSWER_TIME: u64 = 50;
const ATTEMPTS: u32 = 3;
/// How long the firmware may take.
const FIRMWARE_TIME: u64 = 300;
const LISTEN_INTERVAL: u16 = 10;

/// Rates in units of 500 kbit/s; the top bit marks the required ones.
const RATES_2_GHZ: [u8; 12] = [
    0x82, 0x84, 0x8b, 0x96, 0x0c, 0x12, 0x18, 0x24, 0x30, 0x48, 0x60, 0x6c,
];
const RATES_5_GHZ: [u8; 8] = [0x8c, 0x12, 0x98, 0x24, 0xb0, 0x48, 0x60, 0x6c];
const EXTENDED_RATES: u8 = 50;

const PEER_FLAG_AUTHENTICATED: u32 = 0x1;
const PEER_FLAG_NEEDS_HANDSHAKE: u32 = 0x4;
const PHY_11A: u32 = 0;
const PHY_11G: u32 = 1;

/// The largest frame which is sent here.
const MANAGEMENT_BYTES: usize = 256;

/// What is set up at the firmware and at the access point.
pub(super) struct State {
    started: bool,
    pub(super) peer: Option<[u8; 6]>,
    /// The number of the access point in the data messages of the firmware.
    pub(super) peer_id: u16,
    /// The access point knows the station.
    pub(super) authenticated: bool,
    up: bool,
    /// Which keys the firmware has: the pairwise key, and one bit for each
    /// number of a group key.
    pub(super) pairwise: bool,
    pub(super) groups: u8,
    /// The keys are installed and the access point's data is let through.
    pub(super) connected: bool,
    pub(super) data: super::data::Protection,
    sequence: u16,
    frame_number: u16,
}

impl State {
    pub(super) const fn new() -> Self {
        Self {
            started: false,
            peer: None,
            peer_id: 0,
            authenticated: false,
            up: false,
            pairwise: false,
            groups: 0,
            connected: false,
            data: super::data::Protection::new(),
            sequence: 0,
            frame_number: 0,
        }
    }
}

/// Why a network was not joined.
#[derive(Debug, PartialEq, Eq)]
pub enum JoinError {
    /// The access point did not answer.
    NoAnswer,
    /// It answered with this status, or ended the connection with this reason.
    Refused(u16),
    /// It did not accept the proof of the password.
    WrongPassword,
    /// The stick or its firmware did not do what was asked.
    Failed(&'static str),
}

impl From<Failed> for JoinError {
    fn from(failed: Failed) -> Self {
        Self::Failed(failed.0)
    }
}

pub struct Association {
    /// The number which the access point gave the station.
    pub aid: u16,
}

/// The start of a management frame; enough for the fields which are read.
pub(super) struct Answer {
    pub(super) bytes: [u8; 32],
    pub(super) length: usize,
}

/// Whether a station may transmit on this frequency without looking for radar.
pub fn may_transmit(frequency: u16) -> bool {
    CHANNELS.iter().any(|&(known, radar)| known == frequency && !radar)
}

impl<T: Transport> Station<'_, T>
where
    T::Error: core::fmt::Debug,
{
    /// Connects to the access point: authentication, association and the key
    /// handshake, after which `handshake` has the keys. What an earlier try has
    /// set up is taken back first, and also if this one fails.
    pub fn join(
        &mut self,
        network: &Network,
        rsne: &[u8],
        handshake: &mut dyn Handshake,
        log: &mut impl Write,
    ) -> Result<Association, JoinError> {
        self.leave(log);
        let joined = self.associate(network, rsne, log).and_then(|association| {
            let _ = writeln!(log, "wifi: associated, number {}", association.aid);
            self.exchange_keys(handshake, log)?;
            Ok(association)
        });
        if joined.is_err() {
            self.leave(log);
        }
        joined
    }

    /// Ends the connection, or what there is of one. Errors are only reported,
    /// so that everything else is still taken back.
    pub fn leave(&mut self, log: &mut impl Write) {
        // What has piled up would otherwise fill the queue.
        while self.message_count != 0 {
            self.remove_message(0);
        }
        let mut failed = false;
        self.joined.connected = false;
        // Keys which stay behind can upset the firmware, so they go first.
        for index in 0..4 {
            if self.joined.groups & 1 << index != 0 {
                failed |= self.remove_key(index, association::KEY_GROUP, log).is_err();
            }
        }
        self.joined.groups = 0;
        if core::mem::take(&mut self.joined.pairwise) {
            failed |= self.remove_key(0, 0, log).is_err();
        }
        if let Some(peer) = self.joined.peer {
            if core::mem::take(&mut self.joined.authenticated) {
                let mut frame = [0; 26];
                self.header(&mut frame, DEAUTHENTICATION, &peer);
                frame[24..26].copy_from_slice(&LEAVING.to_le_bytes());
                failed |= self.transmit(&frame, TX_MANAGEMENT, TX_MANAGEMENT_CLASS).is_err();
            }
            if core::mem::take(&mut self.joined.up) {
                let mut bytes = [0; 32];
                let mut command = Command::new(&mut bytes, wmi::VDEV_DOWN);
                association::vdev_only(&mut command, wmi::TAG_VDEV_DOWN, VDEV);
                failed |= self.send(command).is_err();
            }
            let mut bytes = [0; 32];
            let mut command = Command::new(&mut bytes, wmi::PEER_DELETE);
            association::peer_delete(&mut command, VDEV, &peer);
            failed |= self.send(command).is_err();
            self.joined.peer = None;
        }
        self.joined.data = super::data::Protection::new();
        if core::mem::take(&mut self.joined.started) {
            let mut bytes = [0; 32];
            let mut command = Command::new(&mut bytes, wmi::VDEV_STOP);
            association::vdev_only(&mut command, wmi::TAG_VDEV_STOP, VDEV);
            failed |= self.send(command).is_err()
                || self.event_within(wmi::VDEV_STOPPED_EVENT, log).is_err();
        }
        if failed {
            let _ = writeln!(log, "wifi: leaving the network did not finish");
        }
    }

    fn associate(
        &mut self,
        network: &Network,
        rsne: &[u8],
        log: &mut impl Write,
    ) -> Result<Association, JoinError> {
        if !may_transmit(network.frequency) {
            return Err(JoinError::Failed("the channel is reserved for radar"));
        }
        let bssid = network.bssid;

        let mut bytes = [0; 128];
        let command = super::start_vdev_command(&mut bytes, network.frequency);
        // Stopping a device which did not start does no harm.
        self.joined.started = true;
        self.send(command)?;
        let length = self.event_within(wmi::VDEV_START_RESP_EVENT, log)?;
        super::check_vdev_start_response(&self.frame[..length])?;

        let mut bytes = [0; 64];
        let mut command = Command::new(&mut bytes, wmi::PEER_CREATE);
        association::peer_create(&mut command, VDEV, &bssid, association::PEER_TYPE_DEFAULT);
        self.joined.peer = Some(bssid);
        self.send(command)?;
        let peer_id = self.peer_number(&bssid, log)?;

        // Open system authentication: the first of two steps.
        let mut frame = [0; 30];
        self.header(&mut frame, AUTHENTICATION, &bssid);
        frame[26] = 1;
        let answer = self.ask(&frame, &bssid, AUTHENTICATION, log)?;
        if answer.length < 30 || answer.bytes[24..28] != [0, 0, 2, 0] {
            return Err(JoinError::Failed("unexpected authentication answer"));
        }
        let status = u16::from_le_bytes([answer.bytes[28], answer.bytes[29]]);
        if status != 0 {
            return Err(JoinError::Refused(status));
        }
        self.joined.authenticated = true;
        let _ = writeln!(log, "wifi: authenticated");

        let (rates, extended): (&[u8], &[u8]) = if network.frequency < 3000 {
            RATES_2_GHZ.split_at(8)
        } else {
            (&RATES_5_GHZ, &[])
        };
        let mut extra = [0; 6];
        let extra: &[u8] = if extended.is_empty() {
            &[]
        } else {
            extra[0] = EXTENDED_RATES;
            extra[1] = extended.len() as u8;
            extra[2..2 + extended.len()].copy_from_slice(extended);
            &extra[..2 + extended.len()]
        };
        let mut frame = [0; MANAGEMENT_BYTES];
        let request = AssociationRequest {
            ssid: &network.ssid[..network.ssid_length],
            rates,
            rsne,
            // Infrastructure, privacy, short preamble and short slot time, as
            // far as the network has them.
            capabilities: network.capabilities & 0x0431,
            listen_interval: LISTEN_INTERVAL,
            extra,
        };
        let sequence = self.next_sequence();
        let length = ieee80211::write_association_request(
            &mut frame,
            &self.address,
            &bssid,
            sequence,
            request,
        )
        .map_err(|_| JoinError::Failed("cannot write the association request"))?;
        debug_assert_eq!(frame[0], ASSOCIATION_REQUEST);
        let answer = self.ask(&frame[..length], &bssid, ASSOCIATION_RESPONSE, log)?;
        let response = ieee80211::parse_association_response(&answer.bytes[..answer.length])
            .map_err(|error| match error {
                ieee80211::Error::AssociationRejected(status) => JoinError::Refused(status),
                _ => JoinError::Failed("unexpected association answer"),
            })?;

        let mut bytes = [0; 256];
        let mut command = Command::new(&mut bytes, wmi::PEER_ASSOC);
        let described = association::peer_assoc(
            &mut command,
            &bssid,
            PeerAssoc {
                vdev_id: VDEV,
                new_assoc: true,
                assoc_id: u32::from(response.aid),
                flags: PEER_FLAG_AUTHENTICATED | PEER_FLAG_NEEDS_HANDSHAKE,
                caps: u32::from(response.capabilities),
                listen_interval: u32::from(LISTEN_INTERVAL),
                ht_caps: 0,
                max_mpdu: 0,
                mpdu_density: 0,
                rate_caps: 0,
                nss: 1,
                vht_caps: 0,
                phy_mode: if network.frequency < 3000 { PHY_11G } else { PHY_11A },
                ht_info: [0; 2],
                legacy_rates: if network.frequency < 3000 { &RATES_2_GHZ } else { &RATES_5_GHZ },
                ht_rates: &[],
                vht_rates: [0; 4],
            },
        );
        if !described {
            return Err(JoinError::Failed("cannot describe the access point"));
        }
        self.send(command)?;

        let mut bytes = [0; 64];
        let mut command = Command::new(&mut bytes, wmi::VDEV_UP);
        association::vdev_up(&mut command, VDEV, u32::from(response.aid), &bssid);
        self.joined.up = true;
        self.send(command)?;
        self.joined.peer_id = peer_id;
        Ok(Association { aid: response.aid })
    }

    pub(super) fn next_sequence(&mut self) -> u16 {
        self.joined.sequence = (self.joined.sequence + 1) & 0x0fff;
        self.joined.sequence
    }

    /// The header of a management frame to the access point.
    fn header(&mut self, frame: &mut [u8], kind: u8, bssid: &[u8; 6]) {
        frame[0] = kind;
        frame[4..10].copy_from_slice(bssid);
        frame[10..16].copy_from_slice(&self.address);
        frame[16..22].copy_from_slice(bssid);
        let sequence = self.next_sequence() << 4;
        frame[22..24].copy_from_slice(&sequence.to_le_bytes());
    }

    /// Gives the firmware a frame to send and returns the number under which
    /// it reports about it.
    pub(super) fn transmit(&mut self, frame: &[u8], flags: u8, class: u16) -> Result<u16, Failed> {
        let mut message = [0; htt::TX_FRAME_PREFIX_LEN + super::data::MAX_NATIVE_DATA];
        self.joined.frame_number = self.joined.frame_number.wrapping_add(1) & 0x3ff;
        let descriptor = htt::TxDescriptor {
            flags0: flags,
            flags1: VDEV as u16 | class | TX_POSTPONED,
            len: u16::try_from(frame.len()).map_err(|_| Failed("frame too long"))?,
            id: self.joined.frame_number,
            frags_paddr: 0,
            peerid: htt::HTT_INVALID_PEERID,
        };
        let length = htt::build_hl_tx_frame(&mut message, descriptor, frame)
            .map_err(|_| Failed("frame too long"))?;
        self.client
            .send_htt(&message[..length], self.frame)
            .map_err(|_| Failed("cannot send a frame"))?;
        Ok(descriptor.id)
    }

    /// The oldest queued message, events first.
    pub(super) fn queued(&mut self) -> Option<(client::Service, u32, usize)> {
        [client::Service::Wmi, client::Service::Htt].into_iter().find_map(|service| {
            self.take_message(service, None).map(|(id, length)| (service, id, length))
        })
    }

    /// The next message of the firmware, if one has arrived: its service, its
    /// event number and its length in `frame`. Waits a while otherwise. Taking
    /// them one by one keeps the queue from filling up.
    pub(super) fn incoming(&mut self) -> Result<Option<(client::Service, u32, usize)>, Failed> {
        if let Some(message) = self.queued() {
            return Ok(Some(message));
        }
        if !self.receive_message()? {
            self.client.pause();
        }
        Ok(None)
    }

    /// Reports what the firmware says about a sent frame.
    pub(super) fn report_transmission(&self, length: usize, log: &mut impl Write) {
        if let Ok(completion) = htt::parse_tx_completion(&self.frame[..length]) {
            let status = completion.flags & 7;
            if status != 0 {
                let _ = writeln!(log, "wifi: frame not sent, status {status}");
            }
        }
    }

    /// Waits for this event of the firmware.
    pub(super) fn event_within(&mut self, wanted: u32, log: &mut impl Write) -> Result<usize, Failed> {
        let start = self.client.now();
        while self.client.now().wrapping_sub(start) < FIRMWARE_TIME {
            match self.incoming()? {
                Some((client::Service::Wmi, id, length)) if id == wanted => return Ok(length),
                Some((client::Service::Htt, _, length)) => self.note_htt(length, log),
                _ => {}
            }
        }
        Err(Failed("an expected event did not come"))
    }

    /// The firmware reports the number of a new peer.
    fn peer_number(&mut self, bssid: &[u8; 6], log: &mut impl Write) -> Result<u16, Failed> {
        let start = self.client.now();
        while self.client.now().wrapping_sub(start) < FIRMWARE_TIME {
            if let Some((client::Service::Htt, _, length)) = self.incoming()? {
                match htt::parse_peer_map(&self.frame[..length]) {
                    Ok(map) if u32::from(map.vdev_id) == VDEV
                        && map.addr == *bssid
                        && u32::from(map.peer_id) != htt::HTT_INVALID_PEERID =>
                    {
                        return Ok(map.peer_id);
                    }
                    _ => self.report_transmission(length, log),
                }
            }
        }
        Err(Failed("the firmware did not add the access point"))
    }

    /// Sends a management frame until the access point answers with one of this
    /// kind.
    fn ask(
        &mut self,
        frame: &[u8],
        bssid: &[u8; 6],
        answer: u8,
        log: &mut impl Write,
    ) -> Result<Answer, JoinError> {
        for _ in 0..ATTEMPTS {
            self.transmit(frame, TX_MANAGEMENT, TX_MANAGEMENT_CLASS)?;
            let start = self.client.now();
            while self.client.now().wrapping_sub(start) < ANSWER_TIME {
                match self.incoming()? {
                    Some((client::Service::Wmi, wmi::MGMT_RX_EVENT, length)) => {
                        if let Some(found) = self.from_access_point(length, bssid) {
                            match found.bytes[0] {
                                kind if kind == answer => return Ok(found),
                                DEAUTHENTICATION | DISASSOCIATION if found.length >= 26 => {
                                    return Err(JoinError::Refused(u16::from_le_bytes([
                                        found.bytes[24],
                                        found.bytes[25],
                                    ])));
                                }
                                _ => {}
                            }
                        }
                    }
                    Some((client::Service::Htt, _, length)) => {
                        self.report_transmission(length, log)
                    }
                    _ => {}
                }
            }
        }
        Err(JoinError::NoAnswer)
    }

    /// The management frame in this receive event, if it is from the access
    /// point to this station.
    pub(super) fn from_access_point(&self, length: usize, bssid: &[u8; 6]) -> Option<Answer> {
        let elements = &self.frame[..length];
        let head = wmi::find(elements, wmi::TAG_MGMT_RX).filter(|head| head.len() >= 24)?;
        let frame = wmi::find(elements, wmi::ARRAY_BYTE)?;
        let frame = &frame[..(wmi::word(head, 4) as usize).min(frame.len())];
        if frame.len() < 24 || frame[4..10] != self.address || frame[10..16] != *bssid {
            return None;
        }
        let mut answer = Answer { bytes: [0; 32], length: frame.len().min(32) };
        answer.bytes[..answer.length].copy_from_slice(&frame[..answer.length]);
        Some(answer)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::super::tests::*;
    use super::super::Lost;
    use super::*;
    use mantos_core::net::wpa::{self, Response};
    use crate::htc::{self, SERVICE_HTT_DATA, SERVICE_WMI_CONTROL};
    use std::collections::VecDeque;
    use std::string::String;
    use std::vec;
    use std::vec::Vec;

    const AP: [u8; 6] = [2, 0, 0, 0, 0, 2];
    const OWN: [u8; 6] = [0; 6];
    const RSNE: [u8; 22] = [
        48, 20, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2, 0, 0,
    ];

    #[derive(Clone, Copy, PartialEq)]
    enum Behaviour {
        Accepts,
        Refuses,
        Silent,
        /// It does not accept the answer to the first key message.
        BadPassword,
        /// Another station sends a first key message before it does.
        Intruder,
    }

    /// Key information of the messages of the access point.
    const MESSAGE_1: u16 = 0x008a;
    const MESSAGE_3: u16 = 0x13ca;
    const GROUP_1: u16 = 0x1382;

    /// Answers like the supplicant: the reply names the message's number.
    struct Keys;

    impl Handshake for Keys {
        fn receive(&mut self, frame: &[u8], reply: &mut [u8]) -> Result<Response, wpa::Error> {
            let info = u16::from_be_bytes([frame[5], frame[6]]);
            let group = |index| Some(wpa::GroupKey { key: [index; 16], index, transmit: false, rsc: if index == 2 { 4 } else { 0 } });
            let (number, pairwise, group) = match info {
                MESSAGE_1 => (2, None, None),
                MESSAGE_3 => (4, Some([1; 16]), group(1)),
                GROUP_1 => (6, None, group(2)),
                _ => return Err(wpa::Error::BadMic),
            };
            reply[0] = number;
            Ok(Response { reply_length: 10, pairwise, group })
        }
    }

    /// The firmware and an access point, which answer what is sent to them.
    struct AccessPoint {
        replies: VecDeque<Vec<u8>>,
        behaviour: Behaviour,
        now: u64,
        /// The commands and the kinds of the sent frames, in order.
        commands: Vec<u32>,
        frames: Vec<u8>,
        /// The numbers and descriptor flags of the sent key messages.
        key_messages: Vec<(u8, u8)>,
        data_messages: Vec<Vec<u8>>,
        fail_data: bool,
        rx_security: bool,
    }

    /// The buffers which a station borrows.
    struct Buffers {
        frame: [u8; super::super::FRAME_BYTES],
        messages: [super::super::MessageBuffer; super::super::MESSAGE_QUEUE],
        services: [client::Service; super::super::MESSAGE_QUEUE],
        lengths: [usize; super::super::MESSAGE_QUEUE],
    }

    impl Buffers {
        fn new() -> Self {
            Self {
                frame: [0; super::super::FRAME_BYTES],
                messages: [[0; super::super::MESSAGE_BYTES]; super::super::MESSAGE_QUEUE],
                services: [client::Service::Other(0); super::super::MESSAGE_QUEUE],
                lengths: [0; super::super::MESSAGE_QUEUE],
            }
        }

        fn station<'a>(
            &'a mut self,
            transport: &'a mut AccessPoint,
            log: &mut String,
        ) -> Station<'a, AccessPoint> {
            Station::start(
                transport,
                &mut self.frame,
                &mut self.messages,
                &mut self.services,
                &mut self.lengths,
                |_| {},
                log,
            )
            .unwrap()
        }
    }

    impl AccessPoint {
        fn new(behaviour: Behaviour) -> Self {
            // The mock gives no credits back, so it grants enough at once.
            let mut ready = ready();
            ready[htc::HEADER_LEN + 2] = 200;
            Self {
                replies: [
                    ready,
                    connected(SERVICE_HTT_DATA, 3),
                    connected(SERVICE_WMI_CONTROL, 2),
                    service_ready(),
                    ready_event(),
                    frame(3, &[htt::VERSION_RESPONSE, 44, 3, 0]),
                ]
                .into(),
                behaviour,
                now: 0,
                commands: vec![],
                frames: vec![],
                key_messages: vec![],
                data_messages: vec![],
                fail_data: false,
                rx_security: true,
            }
        }

        /// A data message of the firmware with a key message of this station.
        fn key_message(&mut self, from: [u8; 6], info: u16) {
            let mut message = vec![0; 56];
            message[0] = htt::HTT_T2H_MSG_TYPE_RX_IND;
            message[2] = 7; // The number of the access point.
            message[7] = 1; // One range of frames.
            message[50] = 4; // Only the information word of the descriptor.
            message[53] = 1; // The range is good.
            message.extend_from_slice(&[0; 4]);
            let mut frame = vec![0; 24];
            frame[0] = 0x08;
            frame[1] = 0x02;
            frame[4..10].copy_from_slice(&OWN);
            frame[10..16].copy_from_slice(&from);
            frame.extend_from_slice(&ieee80211::LLC_SNAP_EAPOL);
            let mut eapol = [0; 99];
            eapol[5..7].copy_from_slice(&info.to_be_bytes());
            frame.extend_from_slice(&eapol);
            message.extend(frame);
            self.replies.push_back(super::super::tests::frame(3, &message));
        }

        fn key_reply(&mut self, frame: &[u8], flags: u8) {
            let number = frame[32];
            self.key_messages.push((number, flags));
            match (self.behaviour, number) {
                (Behaviour::BadPassword, 2) if self.key_messages.len() < 4 => {
                    self.key_message(AP, MESSAGE_1);
                }
                (Behaviour::BadPassword, 2) => self.management(DEAUTHENTICATION, &[15, 0]),
                (_, 2) => self.key_message(AP, MESSAGE_3),
                _ => {}
            }
        }

        fn management(&mut self, kind: u8, body: &[u8]) {
            let mut frame = vec![0; 24];
            frame[0] = kind;
            frame[4..10].copy_from_slice(&OWN);
            frame[10..16].copy_from_slice(&AP);
            frame[16..22].copy_from_slice(&AP);
            frame.extend_from_slice(body);
            let mut head = [0; 24];
            head[16..20].copy_from_slice(&(frame.len() as u32).to_le_bytes());
            while frame.len() % 4 != 0 {
                frame.push(0);
            }
            let mut elements = element(wmi::TAG_MGMT_RX, &head);
            elements.extend(element(wmi::ARRAY_BYTE, &frame));
            self.replies.push_back(wmi_event(wmi::MGMT_RX_EVENT, &elements));
        }

        fn security(&mut self, unicast: bool, kind: u8) {
            let mut indication = [0; 28];
            indication[0] = htt::HTT_T2H_MSG_TYPE_SEC_IND;
            indication[1] = kind | if unicast { 0x80 } else { 0 };
            indication[2] = 7;
            self.replies.push_back(frame(3, &indication));
        }
    }

    impl Transport for AccessPoint {
        type Error = ();

        fn control_out(&mut self, _: u8, _: u16, _: u16, data: &[u8]) -> Result<usize, ()> {
            Ok(data.len())
        }
        fn control_in(&mut self, _: u8, _: u16, _: u16, _: &mut [u8]) -> Result<usize, ()> {
            Ok(0)
        }
        fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize, ()> {
            let payload = &data[htc::HEADER_LEN..];
            if endpoint == 0x01 {
                if data[0] != 2 {
                    return Ok(data.len());
                }
                let command = wmi::word(payload, 0);
                self.commands.push(command);
                if command == wmi::VDEV_START_REQUEST {
                    let response = element(wmi::TAG_VDEV_START_RESPONSE, &[0; 16]);
                    self.replies
                        .push_back(wmi_event(wmi::VDEV_START_RESP_EVENT, &response));
                } else if command == wmi::VDEV_STOP {
                    self.replies.push_back(wmi_event(wmi::VDEV_STOPPED_EVENT, &[]));
                } else if command == wmi::VDEV_UP {
                    if self.behaviour == Behaviour::Intruder {
                        self.key_message([2, 0, 0, 0, 0, 9], MESSAGE_1);
                    }
                    self.key_message(AP, MESSAGE_1);
                } else if command == wmi::VDEV_INSTALL_KEY {
                    let key = wmi::find(&payload[4..], wmi::TAG_VDEV_INSTALL_KEY).unwrap();
                    let group = wmi::word(key, 4) & association::KEY_GROUP != 0;
                    let cipher = wmi::word(key, 5);
                    if self.rx_security {
                        self.security(!group, if cipher == association::CIPHER_AES_CCM { 6 } else { 0 });
                    }
                    let event = element(wmi::TAG_VDEV_INSTALL_KEY_COMPLETE, &[0; 24]);
                    self.replies
                        .push_back(wmi_event(wmi::VDEV_INSTALL_KEY_COMPLETE_EVENT, &event));
                } else if command == wmi::PEER_CREATE {
                    let mut map = [0; 12];
                    map[0] = htt::HTT_T2H_MSG_TYPE_PEER_MAP;
                    map[2] = 7;
                    map[4..10].copy_from_slice(&AP);
                    self.replies.push_back(frame(3, &map));
                }
            } else if payload[0] == htt::HTT_H2T_MSG_TYPE_TX_FRM {
                let sent = &payload[htt::TX_FRAME_PREFIX_LEN..];
                if sent[0] == 0x08 {
                    if sent[24..32] == ieee80211::LLC_SNAP_EAPOL {
                        self.key_reply(sent, payload[1]);
                    } else if self.fail_data {
                        return Ok(data.len() - 1);
                    } else {
                        self.data_messages.push(payload.to_vec());
                    }
                    return Ok(data.len());
                }
                assert_eq!(payload[1], TX_MANAGEMENT);
                self.frames.push(sent[0]);
                match (self.behaviour, sent[0]) {
                    (Behaviour::Silent, _) => {}
                    (_, AUTHENTICATION) => self.management(AUTHENTICATION, &[0, 0, 2, 0, 0, 0]),
                    (
                        Behaviour::Accepts | Behaviour::BadPassword | Behaviour::Intruder,
                        ASSOCIATION_REQUEST,
                    ) => {
                        self.management(ASSOCIATION_RESPONSE, &[0x31, 4, 0, 0, 5, 0xc0]);
                    }
                    (Behaviour::Refuses, ASSOCIATION_REQUEST) => {
                        self.management(ASSOCIATION_RESPONSE, &[0x31, 4, 17, 0, 0, 0]);
                    }
                    _ => {}
                }
            }
            Ok(data.len())
        }
        fn bulk_in(&mut self, _: u8, data: &mut [u8]) -> Result<usize, ()> {
            let reply = self.replies.pop_front().ok_or(())?;
            data[..reply.len()].copy_from_slice(&reply);
            Ok(reply.len())
        }
        fn try_bulk_in(&mut self, endpoint: u8, data: &mut [u8]) -> Result<Option<usize>, ()> {
            if self.replies.is_empty() {
                return Ok(None);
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

    fn network(frequency: u16) -> Network {
        let mut ssid = [0; 32];
        ssid[..4].copy_from_slice(b"test");
        Network {
            ssid,
            ssid_length: 4,
            bssid: AP,
            frequency,
            snr: 30,
            capabilities: 0x0431,
            rsne: [0; 64],
            rsne_length: 0,
        }
    }

    /// Joins twice: the second try shows that the first one was taken back.
    fn join_twice(behaviour: Behaviour) -> (Vec<Result<u16, JoinError>>, AccessPoint) {
        let mut transport = AccessPoint::new(behaviour);
        let mut buffers = Buffers::new();
        let mut log = String::new();
        let mut station = buffers.station(&mut transport, &mut log);
        let results = (0..2)
            .map(|_| {
                station
                    .join(&network(2437), &RSNE, &mut Keys, &mut log)
                    .map(|joined| joined.aid)
            })
            .collect();
        drop(station);
        (results, transport)
    }

    #[test]
    fn ethernet_tx_uses_protected_native_wifi_and_bounds_pending_usb_sends() {
        let mut buffers = Buffers::new();
        let mut transport = AccessPoint::new(Behaviour::Accepts);
        transport.rx_security = false;
        let mut log = String::new();
        let mut station = buffers.station(&mut transport, &mut log);
        let mut ethernet = vec![0; ieee80211::MAX_ETHERNET_FRAME];
        ethernet[..6].fill(0xff);
        ethernet[6..12].copy_from_slice(&OWN);
        ethernet[12..14].copy_from_slice(&[0x08, 0x00]);
        assert!(!station.ethernet_tx_ready());
        assert!(station.send_ethernet(&ethernet).is_err());
        station.join(&network(2437), &RSNE, &mut Keys, &mut log).unwrap();
        assert!(station.ethernet_tx_ready());
        station.transport().now += 200;
        station.transport().fail_data = true;
        assert!(station.send_ethernet(&ethernet).is_err());
        station.transport().fail_data = false;
        for _ in 0..8 {
            assert!(station.ethernet_tx_ready());
            station.send_ethernet(&ethernet).unwrap();
        }
        assert!(!station.ethernet_tx_ready());
        assert!(station.send_ethernet(&ethernet).is_err());
        let message = &station.transport().data_messages[0];
        assert_eq!(&message[..6], &[1, 0x21, 0, 0x0c, 0xfc, 5]);
        assert_eq!(&message[8..16], &[0, 0, 0, 0, 0xff, 0xff, 0, 0]);
        let native = &message[htt::TX_FRAME_PREFIX_LEN..];
        assert_eq!(&native[..2], &[0x08, 0x41]);
        assert_eq!(&native[4..10], &AP);
        assert_eq!(&native[16..22], &[0xff; 6]);
        assert_eq!(&native[24..32], &[0xaa, 0xaa, 3, 0, 0, 0, 8, 0]);
        // This firmware's completion IDs are unrelated to the host's IDs.
        station.transport().replies.push_back(frame(3, &[7, 0, 1, 0, 10, 0]));
        assert!(!station.ethernet_tx_ready());
        station.listen(Some(&mut Keys), &mut log).unwrap();
        assert!(station.ethernet_tx_ready());
        station.send_ethernet(&ethernet).unwrap();
        assert!(!station.ethernet_tx_ready());
        station.transport().now += 199;
        assert!(!station.ethernet_tx_ready());
        station.transport().now += 1;
        assert!(station.ethernet_tx_ready());
        station.leave(&mut log);
        assert!(!station.ethernet_tx_ready());
    }

    fn protected_rx(pn: u64, group: bool, key: u8, tid: u8) -> Vec<u8> {
        let mut message = vec![0; 68];
        message[0] = htt::HTT_T2H_MSG_TYPE_RX_IND;
        message[1] = tid;
        message[2] = 7;
        message[7] = 1;
        message[50..54].copy_from_slice(&[12, 3, 1, htt::MPDU_OK]);
        let info = 0x1000u32 | (u32::from(group) << 16) | (u32::from(0x20 | key << 6) << 17);
        message[56..60].copy_from_slice(&info.to_le_bytes());
        message[60..68].copy_from_slice(&pn.to_le_bytes());
        let mut native = [0; 24];
        native[..2].copy_from_slice(&[0x08, 0x42]);
        native[4..10].copy_from_slice(if group { &[0xff; 6] } else { &OWN });
        native[10..16].copy_from_slice(&AP);
        native[16..22].copy_from_slice(&[4; 6]);
        message.extend_from_slice(&native);
        message.extend_from_slice(&[0xaa, 0xaa, 3, 0, 0, 0, 8, 0, pn as u8]);
        message
    }

    #[test]
    fn protected_rx_requires_ccmp_and_rejects_replay_without_resetting_on_sec_ind() {
        let mut buffers = Buffers::new();
        let mut transport = AccessPoint::new(Behaviour::Accepts);
        let mut log = String::new();
        let mut station = buffers.station(&mut transport, &mut log);
        station.join(&network(2437), &RSNE, &mut Keys, &mut log).unwrap();
        let tid = htt::NON_QOS_TID;
        let mut plaintext = protected_rx(80, false, 0, tid);
        plaintext[69] &= !0x40;
        let mut short_descriptor = protected_rx(90, false, 0, tid);
        short_descriptor[50] = 8;
        short_descriptor.drain(64..68);
        let mut failed = protected_rx(91, false, 0, tid);
        failed[53] = 10; // DECRYPT_ERR
        let mut wrong_peer = protected_rx(92, false, 0, tid);
        wrong_peer[2] = 9;
        let mut to_ds = protected_rx(93, false, 0, tid);
        to_ds[69] = 0x41;
        let mut no_encrypted_bit = protected_rx(94, false, 0, tid);
        no_encrypted_bit[57] &= !0x10;
        let mut unknown_version = protected_rx(95, false, 0, tid);
        unknown_version[49] = 1;
        let mut ok = protected_rx(0x1_0000_0003, false, 0, tid);
        ok[69] |= 0x08; // Retry alone does not invalidate a fresh PN.
        for message in [plaintext, short_descriptor, failed, wrong_peer, to_ds, no_encrypted_bit, unknown_version, ok] {
            station.transport().replies.push_back(frame(3, &message));
        }
        station.transport().security(true, 6);
        for message in [
            protected_rx(0x1_0000_0003, false, 0, tid),
            protected_rx(4, false, 0, tid),
            protected_rx(4, false, 0, 5),
            protected_rx(5, true, 2, tid),
            protected_rx(6, true, 1, tid),
        ] {
            station.transport().replies.push_back(frame(3, &message));
        }
        let mut received = vec![];
        assert_eq!(station.poll_ethernet(Some(&mut Keys), &mut log, |data| {
            received.push(data.to_vec());
        }).unwrap(), None);
        assert_eq!(received, [
            [&OWN[..], &[4; 6], &[8, 0, 3]].concat(),
            [&OWN[..], &[4; 6], &[8, 0, 4]].concat(),
            [&[0xff; 6][..], &[4; 6], &[8, 0, 6]].concat(),
        ]);
    }

    #[test]
    fn private_numeric_trial_rejects_fragments_replay_and_stops_at_rekey() {
        let mut buffers = Buffers::new();
        let mut transport = AccessPoint::new(Behaviour::Accepts);
        let mut log = String::new();
        let mut station = buffers.station(&mut transport, &mut log);
        station.join(&network(2437), &RSNE, &mut Keys, &mut log).unwrap();
        station.private_rx_trial(true);
        for (pn, group, slot, fragment) in [(8, false, 0, true), (8, false, 0, false),
            (8, false, 0, false), (9, true, 2, false), (9, true, 1, false)] {
            let mut message = protected_rx(pn, group, 0, 18);
            let word = u32::from_le_bytes(message[56..60].try_into().unwrap());
            let word = (word & !0x03fe_0000) | ((slot as u32) << 18) | (u32::from(fragment) << 17);
            message[56..60].copy_from_slice(&word.to_le_bytes());
            station.transport().replies.push_back(frame(3, &message));
        }
        station.transport().key_message(AP, GROUP_1);
        let mut seen = vec![];
        assert!(matches!(station.poll_ethernet(Some(&mut Keys), &mut log, |f| seen.push(f[14])).unwrap(), Some(Lost::NewKeys)));
        assert_eq!(seen, [8, 9]);
    }

    #[test]
    fn rekey_replaces_group_floor_without_resetting_pairwise_replay() {
        let mut buffers = Buffers::new();
        let mut transport = AccessPoint::new(Behaviour::Accepts);
        let mut log = String::new();
        let mut station = buffers.station(&mut transport, &mut log);
        station.join(&network(2437), &RSNE, &mut Keys, &mut log).unwrap();
        let tid = 18; // Last extended HL RX replay slot.
        for message in [protected_rx(9, false, 0, tid), protected_rx(8, true, 1, tid)] {
            station.transport().replies.push_back(frame(3, &message));
        }
        station.transport().key_message(AP, GROUP_1);
        let mut received = vec![];
        station.poll_ethernet(Some(&mut Keys), &mut log, |data| received.push(data[14])).unwrap();
        for message in [
            protected_rx(9, false, 0, tid),
            protected_rx(9, true, 1, tid),
            protected_rx(4, true, 2, tid),
            protected_rx(5, true, 2, tid),
            protected_rx(10, false, 0, 19),
            protected_rx(9, false, 0, htt::NON_QOS_TID),
        ] {
            station.transport().replies.push_back(frame(3, &message));
        }
        station.poll_ethernet(Some(&mut Keys), &mut log, |data| received.push(data[14])).unwrap();
        assert_eq!(received, [9, 8, 5, 9]);
    }

    #[test]
    fn join_connects_and_a_second_join_takes_the_first_back() {
        let (results, transport) = join_twice(Behaviour::Accepts);
        assert_eq!(results, [Ok(5), Ok(5)]);
        let first = [
            wmi::VDEV_START_REQUEST,
            wmi::PEER_CREATE,
            wmi::PEER_ASSOC,
            wmi::VDEV_UP,
            wmi::VDEV_INSTALL_KEY,
            wmi::VDEV_INSTALL_KEY,
            wmi::PEER_SET_PARAM,
        ];
        // The group key and the pairwise key are taken away first.
        let left = [
            wmi::VDEV_INSTALL_KEY,
            wmi::VDEV_INSTALL_KEY,
            wmi::VDEV_DOWN,
            wmi::PEER_DELETE,
            wmi::VDEV_STOP,
        ];
        // The commands of the start come first.
        let sent = &transport.commands[transport.commands.len() - 19..];
        assert_eq!(sent, [&first[..], &left[..], &first[..]].concat());
        assert_eq!(
            transport.frames,
            [0xb0, 0x00, DEAUTHENTICATION, 0xb0, 0x00]
        );
        // Key messages are data frames which the firmware does not encrypt.
        let unencrypted = 1 << 5 | 1 << 2 | 1;
        assert_eq!(
            transport.key_messages,
            [(2, unencrypted), (4, unencrypted), (2, unencrypted), (4, unencrypted)]
        );
    }

    #[test]
    fn a_wrong_password_is_told_apart_from_a_refusal() {
        let (results, transport) = join_twice(Behaviour::BadPassword);
        assert_eq!(results[0], Err(JoinError::WrongPassword));
        assert!(!transport.commands.contains(&wmi::VDEV_INSTALL_KEY));
        assert_eq!(transport.commands.last(), Some(&wmi::VDEV_STOP));
    }

    #[test]
    fn a_key_message_of_another_station_is_not_answered() {
        let (results, transport) = join_twice(Behaviour::Intruder);
        assert_eq!(results, [Ok(5), Ok(5)]);
        assert_eq!(transport.key_messages.len(), 4);
    }

    #[test]
    fn a_new_group_key_is_installed_and_answered_encrypted() {
        let mut transport = AccessPoint::new(Behaviour::Accepts);
        let mut buffers = Buffers::new();
        let mut log = String::new();
        let mut station = buffers.station(&mut transport, &mut log);
        station.join(&network(2437), &RSNE, &mut Keys, &mut log).unwrap();
        station.client.transport_mut().key_message(AP, GROUP_1);
        assert_eq!(station.listen(Some(&mut Keys), &mut log).unwrap(), None);
        assert!(station.is_connected());
        drop(station);
        assert_eq!(transport.key_messages.last(), Some(&(6, 1 << 5 | 1)));
        assert_eq!(transport.commands.last(), Some(&wmi::VDEV_INSTALL_KEY));
    }

    #[test]
    fn a_lost_connection_is_noticed_and_taken_back() {
        for (lost, event) in [
            (Lost::Ended(3), None),
            (Lost::Silence, Some((wmi::ROAM_EVENT, [0, 0, 0, 0, 2, 0, 0, 0]))),
            (Lost::Silence, Some((wmi::PEER_STA_KICKOUT_EVENT, [2, 0, 0, 0, 0, 2, 0, 0]))),
            (Lost::NewKeys, Some((0, [0; 8]))),
        ] {
            let mut transport = AccessPoint::new(Behaviour::Accepts);
            let mut buffers = Buffers::new();
            let mut log = String::new();
            let mut station = buffers.station(&mut transport, &mut log);
            station.join(&network(2437), &RSNE, &mut Keys, &mut log).unwrap();
            assert!(station.is_connected());
            let transport_now = station.client.transport_mut();
            match event {
                None => transport_now.management(DEAUTHENTICATION, &[3, 0]),
                Some((0, _)) => transport_now.key_message(AP, MESSAGE_1),
                Some((id, value)) => {
                    let value = element(wmi::TAG_MGMT_RX, &value);
                    transport_now.replies.push_back(wmi_event(id, &value));
                }
            }
            assert_eq!(station.listen(Some(&mut Keys), &mut log).unwrap(), Some(lost));
            assert!(!station.is_connected());
            drop(station);
            assert_eq!(transport.commands.last(), Some(&wmi::VDEV_STOP));
        }
    }

    #[test]
    fn listening_takes_a_connection_back_which_the_access_point_ends() {
        let mut transport = AccessPoint::new(Behaviour::Accepts);
        let mut buffers = Buffers::new();
        let mut log = String::new();
        let mut station = buffers.station(&mut transport, &mut log);
        station.join(&network(2437), &RSNE, &mut Keys, &mut log).unwrap();
        // More than the queue holds arrives while nobody waits for it.
        for _ in 0..12 {
            station.client.transport_mut().management(0x80, &[0; 12]);
        }
        assert_eq!(station.listen(None, &mut log).unwrap(), None);
        station.client.transport_mut().management(DEAUTHENTICATION, &[15, 0]);
        assert_eq!(station.listen(None, &mut log).unwrap(), Some(Lost::Ended(15)));
        assert_eq!(station.listen(None, &mut log).unwrap(), None);
        drop(station);
        assert_eq!(transport.commands.last(), Some(&wmi::VDEV_STOP));
        // The access point ended it, so nothing is said to it.
        assert_eq!(transport.frames, [0xb0, 0x00]);
    }

    #[test]
    fn a_refused_join_gives_the_status_and_takes_everything_back() {
        let (results, transport) = join_twice(Behaviour::Refuses);
        assert_eq!(results, [Err(JoinError::Refused(17)), Err(JoinError::Refused(17))]);
        assert_eq!(
            transport.commands[transport.commands.len() - 4..],
            [wmi::VDEV_START_REQUEST, wmi::PEER_CREATE, wmi::PEER_DELETE, wmi::VDEV_STOP]
        );
        assert_eq!(transport.frames.last(), Some(&DEAUTHENTICATION));
    }

    #[test]
    fn a_silent_access_point_is_asked_three_times() {
        let (results, transport) = join_twice(Behaviour::Silent);
        assert_eq!(results, [Err(JoinError::NoAnswer), Err(JoinError::NoAnswer)]);
        assert_eq!(transport.frames, [0xb0; 6]);
    }

    #[test]
    fn radar_channels_are_not_used_to_transmit() {
        assert!(may_transmit(2437));
        assert!(may_transmit(5240));
        assert!(!may_transmit(5260));
        assert!(!may_transmit(5700));
        assert!(!may_transmit(1000));
    }
}
