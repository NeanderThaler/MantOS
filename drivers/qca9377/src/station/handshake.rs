//! The WPA2 key handshake, and what happens while connected: group rekeys and
//! the end of the connection.
//!
//! The messages are those of the shared supplicant, which the caller owns with
//! its secrets. The key frames go as data frames over HTT, and the keys to the
//! firmware over WMI, in the order of ath10k with mac80211.

use core::fmt::Write;

use mantos_core::net::wpa::{self, wipe, GroupKey, Response, Supplicant, MAX_REPLY};

use super::join::{JoinError, DEAUTHENTICATION, DISASSOCIATION};
use super::{Failed, Station, VDEV};
use crate::association;
use crate::client;
use crate::htt;
use crate::ieee80211;
use crate::transport::Transport;
use crate::wmi_tlv::{self as wmi, Command};

/// Answers the key messages of the access point.
pub trait Handshake {
    fn receive(&mut self, frame: &[u8], reply: &mut [u8]) -> Result<Response, wpa::Error>;
}

impl<R: FnMut(&mut [u8])> Handshake for Supplicant<R> {
    fn receive(&mut self, frame: &[u8], reply: &mut [u8]) -> Result<Response, wpa::Error> {
        Supplicant::receive(self, frame, reply)
    }
}

/// Why a connection ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Lost {
    /// The access point ended it, with this reason.
    Ended(u16),
    /// The firmware no longer hears the access point.
    Silence,
    /// The access point started the handshake again, which is not supported.
    NewKeys,
}

const HANDSHAKE_TIME: u64 = 700;
/// How long the report about the last handshake message is waited for; the
/// keys must not be installed before it is on the air.
const SEND_TIME: u64 = 20;

const ROAM_BEACON_MISS: u32 = 2;
/// Bits of the key information of an EAPOL-Key frame.
const KEY_PAIRWISE: u16 = 1 << 3;
const KEY_MIC: u16 = 1 << 8;

/// The largest key message which is taken.
const EAPOL_BYTES: usize = 512;

/// What a failed handshake shows. An access point which does not accept the
/// second message, made with the password, asks the first one again and gives
/// up. That means a wrong password only if our answers left the stick.
fn verdict(answered: u32, unsent: bool, reason: Option<u16>) -> JoinError {
    match reason {
        _ if answered >= 2 && !unsent => JoinError::WrongPassword,
        Some(reason) => JoinError::Refused(reason),
        None => JoinError::NoAnswer,
    }
}

impl<T: Transport> Station<'_, T>
where
    T::Error: core::fmt::Debug,
{
    /// Runs the 4-way handshake after the association and installs the keys.
    pub(super) fn exchange_keys(
        &mut self,
        handshake: &mut dyn Handshake,
        log: &mut impl Write,
    ) -> Result<(), JoinError> {
        let Some(peer) = self.joined.peer else {
            return Err(JoinError::Failed("not associated"));
        };
        let (mut answered, mut last, mut unsent) = (0, None, false);
        let start = self.client.now();
        while self.client.now().wrapping_sub(start) < HANDSHAKE_TIME {
            match self.incoming()? {
                Some((client::Service::Htt, _, length)) => {
                    let mut eapol = [0; EAPOL_BYTES];
                    let Some(size) = self.key_message(length, &mut eapol) else {
                        if last.and_then(|id| self.sent_status(length, id)).is_some_and(|s| s != 0)
                        {
                            unsent = true;
                        }
                        self.note_htt(length, log);
                        continue;
                    };
                    let mut reply = [0; MAX_REPLY];
                    let response = match handshake.receive(&eapol[..size], &mut reply) {
                        Ok(response) => response,
                        Err(error) => {
                            let _ = writeln!(log, "wifi: key message ignored: {error:?}");
                            continue;
                        }
                    };
                    let id = self.send_key_message(&reply[..response.reply_length], false)?;
                    if response.pairwise.is_none() && response.group.is_none() {
                        answered += 1;
                        last = Some(id);
                        let _ = writeln!(log, "wifi: key message 1 answered");
                    } else {
                        let _ = writeln!(log, "wifi: key message 3 answered");
                        self.wait_sent(id, log)?;
                        self.install_keys(response, log)?;
                        return Ok(());
                    }
                }
                Some((client::Service::Wmi, wmi::MGMT_RX_EVENT, length)) => {
                    if let Some(reason) = self.ended(length, &peer) {
                        let _ = writeln!(log, "wifi: the access point ends it, reason {reason}");
                        self.joined.authenticated = false;
                        return Err(verdict(answered, unsent, Some(reason)));
                    }
                }
                _ => {}
            }
        }
        Err(verdict(answered, unsent, None))
    }

    /// Reads what the firmware has sent meanwhile; without this it stops after
    /// a while. Answers a group rekey with `handshake`. Says why if the
    /// connection ended, which is then taken back.
    pub fn listen(
        &mut self,
        handshake: Option<&mut dyn Handshake>,
        log: &mut impl Write,
    ) -> Result<Option<Lost>, Failed> {
        self.poll_ethernet(handshake, log, |_| {})
    }

    pub(crate) fn poll_ethernet(
        &mut self,
        mut handshake: Option<&mut dyn Handshake>,
        log: &mut impl Write,
        mut receive: impl FnMut(&[u8]),
    ) -> Result<Option<Lost>, Failed> {
        // Bounded, so that a busy network does not keep the caller.
        for _ in 0..64 {
            let Some((service, id, length)) = self.queued() else {
                if !self.receive_message()? {
                    break;
                }
                continue;
            };
            let Some(peer) = self.joined.peer else { continue };
            let lost = match (service, id) {
                (client::Service::Wmi, wmi::MGMT_RX_EVENT) => {
                    self.ended(length, &peer).map(|reason| {
                        self.joined.authenticated = false;
                        Lost::Ended(reason)
                    })
                }
                (client::Service::Wmi, wmi::ROAM_EVENT) => {
                    let missed = wmi::Elements::new(&self.frame[..length])
                        .next()
                        .and_then(Result::ok)
                        .is_some_and(|(_, value)| {
                            value.len() >= 8 && wmi::word(value, 1) == ROAM_BEACON_MISS
                        });
                    missed.then_some(Lost::Silence)
                }
                (client::Service::Wmi, wmi::PEER_STA_KICKOUT_EVENT) => {
                    let named = wmi::Elements::new(&self.frame[..length])
                        .next()
                        .and_then(Result::ok)
                        .is_some_and(|(_, value)| value.starts_with(&peer));
                    named.then_some(Lost::Silence)
                }
                (client::Service::Htt, _)
                    if htt::parse_peer_unmap(&self.frame[..length])
                        .is_ok_and(|unmap| unmap.peer_id == self.joined.peer_id) =>
                {
                    Some(Lost::Silence)
                }
                (client::Service::Htt, _) if self.joined.connected => {
                    let mut eapol = [0; EAPOL_BYTES];
                    match self.key_message(length, &mut eapol) {
                        Some(size) => match handshake.as_deref_mut() {
                            Some(handshake) => match self.rekey(&eapol[..size], handshake, log) {
                                Ok(lost) => lost,
                                Err(error) => {
                                    let _ = writeln!(log, "wifi: group rekey failed: {}", error.0);
                                    Some(Lost::NewKeys)
                                }
                            },
                            None => None,
                        },
                        None => {
                            self.note_htt(length, log);
                            let mut ethernet = [0; ieee80211::MAX_ETHERNET_FRAME];
                            if let Some(size) = self.receive_ethernet(length, &mut ethernet) {
                                receive(&ethernet[..size]);
                            }
                            None
                        }
                    }
                }
                (client::Service::Htt, _) => {
                    self.note_htt(length, log);
                    None
                }
                _ => None,
            };
            if lost.is_some() {
                self.leave(log);
                return Ok(lost);
            }
        }
        Ok(None)
    }

    pub fn is_connected(&self) -> bool {
        self.joined.connected
    }

    /// Handles a key message while connected: a new group key.
    fn rekey(
        &mut self,
        eapol: &[u8],
        handshake: &mut dyn Handshake,
        log: &mut impl Write,
    ) -> Result<Option<Lost>, Failed> {
        // The first message of a new 4-way handshake is not authenticated; it
        // must not change anything, and new pairwise keys are not supported.
        if eapol.len() >= 7 {
            let info = u16::from_be_bytes([eapol[5], eapol[6]]);
            if info & KEY_PAIRWISE != 0 && info & KEY_MIC == 0 {
                return Ok(Some(Lost::NewKeys));
            }
        }
        let mut reply = [0; MAX_REPLY];
        let Ok(response) = handshake.receive(eapol, &mut reply) else {
            return Ok(None);
        };
        if self.private_rx_trial && response.group.is_some() {
            return Ok(Some(Lost::NewKeys));
        }
        self.send_key_message(&reply[..response.reply_length], true)?;
        if let Some(group) = response.group {
            self.install_group(group, log)?;
            let _ = writeln!(log, "wifi: new group key");
        }
        Ok(None)
    }

    /// The reason if this management frame ends the connection.
    fn ended(&self, length: usize, peer: &[u8; 6]) -> Option<u16> {
        let found = self.from_access_point(length, peer)?;
        (matches!(found.bytes[0], DEAUTHENTICATION | DISASSOCIATION) && found.length >= 26)
            .then(|| u16::from_le_bytes([found.bytes[24], found.bytes[25]]))
    }

    /// Copies the EAPOL frame of the joined access point out of a data message.
    fn key_message(&self, length: usize, output: &mut [u8]) -> Option<usize> {
        let received = htt::parse_hl_rx_ind(&self.frame[..length]).ok()?;
        if received.peer_id != self.joined.peer_id
            || received.mpdu_ranges.get(1) != Some(&htt::MPDU_OK)
        {
            return None;
        }
        let peer = self.joined.peer?;
        let eapol = ieee80211::eapol_payload(received.frame, &self.address, &peer)?;
        output.get_mut(..eapol.len())?.copy_from_slice(eapol);
        Some(eapol.len())
    }

    fn send_key_message(&mut self, eapol: &[u8], encrypted: bool) -> Result<u16, Failed> {
        let peer = self.joined.peer.ok_or(Failed("not associated"))?;
        let mut frame = [0; ieee80211::DATA_HEADER + 8 + MAX_REPLY];
        let sequence = self.next_sequence();
        let length =
            ieee80211::write_eapol_data(&mut frame, &self.address, &peer, sequence, eapol)
                .map_err(|_| Failed("cannot write the key message"))?;
        self.transmit_data(&mut frame[..length], encrypted)
    }

    /// The status which this message reports for the frame of this number.
    fn sent_status(&self, length: usize, id: u16) -> Option<u8> {
        let completion = htt::parse_tx_completion(&self.frame[..length]).ok()?;
        completion.msdu_ids().any(|found| found == id).then_some(completion.flags & 7)
    }

    fn wait_sent(&mut self, id: u16, log: &mut impl Write) -> Result<(), Failed> {
        let start = self.client.now();
        while self.client.now().wrapping_sub(start) < SEND_TIME {
            if let Some((client::Service::Htt, _, length)) = self.incoming()? {
                let status = self.sent_status(length, id);
                self.note_htt(length, log);
                if status.is_some() {
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn install_keys(&mut self, response: Response, log: &mut impl Write) -> Result<(), Failed> {
        let (Some(mut pairwise), Some(group)) = (response.pairwise, response.group) else {
            return Err(Failed("the access point sent no group key"));
        };
        self.joined.pairwise = true;
        let installed = self.set_key(0, 0, association::CIPHER_AES_CCM, &pairwise, log);
        wipe(&mut pairwise);
        if let Err(error) = installed {
            let mut group = group;
            wipe(&mut group.key);
            return Err(error);
        }
        self.install_group(group, log)?;
        let peer = self.joined.peer.ok_or(Failed("not associated"))?;
        let mut bytes = [0; 64];
        let mut command = Command::new(&mut bytes, wmi::PEER_SET_PARAM);
        association::peer_set_param(&mut command, VDEV, &peer, association::PEER_AUTHORIZE, 1);
        self.send(command)?;
        self.joined.connected = true;
        let _ = writeln!(log, "wifi: keys installed, connected");
        Ok(())
    }

    fn install_group(
        &mut self,
        mut group: GroupKey,
        log: &mut impl Write,
    ) -> Result<(), Failed> {
        let index = group.index;
        if index >= 4 || group.rsc > 0xffff_ffff_ffff {
            wipe(&mut group.key);
            return Err(Failed("invalid group key metadata"));
        }
        self.joined.groups |= 1 << index;
        self.joined.data.installing_group();
        let flags = association::KEY_GROUP;
        let installed = self.set_key(
            u32::from(index), flags, association::CIPHER_AES_CCM, &group.key, log,
        );
        wipe(&mut group.key);
        installed?;
        self.joined.data.installed_group(index, group.rsc);
        Ok(())
    }

    /// Takes a key away from the firmware.
    pub(super) fn remove_key(
        &mut self,
        index: u32,
        flags: u32,
        log: &mut impl Write,
    ) -> Result<(), Failed> {
        self.set_key(index, flags, association::CIPHER_NONE, &[], log)
    }

    /// Gives the firmware a key of the access point and waits until it has it.
    fn set_key(
        &mut self,
        index: u32,
        flags: u32,
        cipher: u32,
        key: &[u8],
        log: &mut impl Write,
    ) -> Result<(), Failed> {
        let peer = self.joined.peer.ok_or(Failed("not associated"))?;
        let mut bytes = [0; 160];
        let mut command = Command::new(&mut bytes, wmi::VDEV_INSTALL_KEY);
        if !association::install_key(&mut command, VDEV, Some(&peer), index, flags, cipher, key) {
            return Err(Failed("the key is too long"));
        }
        let sent = self.send(command);
        // The command and the frame which carried it have the key.
        wipe(&mut bytes);
        wipe(self.frame);
        sent?;
        let length = self.event_within(wmi::VDEV_INSTALL_KEY_COMPLETE_EVENT, log)?;
        let event = wmi::find(&self.frame[..length], wmi::TAG_VDEV_INSTALL_KEY_COMPLETE)
            .filter(|event| event.len() >= 24)
            .ok_or(Failed("invalid key install response"))?;
        if wmi::word(event, 5) != 0 {
            return Err(Failed("the firmware refuses the key"));
        }
        Ok(())
    }
}
