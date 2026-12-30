//! Protected native Wi-Fi data over the AVM USB firmware's HL HTT path.

use core::fmt::Write;

use super::{Failed, Station};
use crate::{htt, ieee80211, transport::Transport};

pub(super) const MAX_NATIVE_DATA: usize = ieee80211::MAX_ETHERNET_FRAME
    - ieee80211::ETHERNET_HEADER + ieee80211::QOS_DATA_HEADER + 8;
const EAPOL_TYPE: [u8; 2] = [0x88, 0x8e];
const PROTECTED: u8 = 0x40;

// Native Wi-Fi with a MAC header and firmware encryption, non-QoS TID.
const TX_DATA: u8 = 1 << 5 | 1;
const TX_UNENCRYPTED: u8 = 1 << 2;
const TX_DATA_CLASS: u16 = (htt::NON_QOS_TID as u16) << 6;
const DATA_PENDING_LIMIT: u8 = 8;
const DATA_PENDING_TIME: u64 = 200;
// AVM ath10k indexes 19 independent HL replay slots
// (ATH10K_TXRX_NUM_EXT_TIDS). This is the RX range, not the TX non-QoS TID.
const RX_TIDS: usize = 19;

/// Station-lifetime counts. Completion buckets include all observed HTT
/// completions: the firmware's MSDU IDs cannot correlate an individual send.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DataDiagnostics {
    pub submitted: u32,
    pub submit_failed: u32,
    pub completion: [u32; 8],
    pub accepted: u32,
    pub descriptor: u32,
    pub missing_pn: u32,
    pub header: u32,
    pub non_rx: u32,
    pub sec: [u32; 4], // CCMP unicast/group, other cipher, other peer
    pub qos_tid: u32,
    pub no_ccmp: [u32; 2], // unicast/group
    pub no_gtk: u32,
    pub key_octet: [u32; 2], // unicast/group
    pub gtk_octet: [u16; 4], // first rejected descriptor octet + 1, indexed by installed GTK slot
    pub gtk_shadow: [u32; 5], // pass, other slot, PN at/below floor, decap failure, invalid TID
    pub qcacld: [[u32; 4]; 2], // candidate pass, fragment, key mismatch, other gate; pairwise/group
    pub qcacld_sample: [Option<(u8, u8, u8)>; 2], // legacy octet, Qualcomm octet, expected slot
    pub gtk_pn_sample: [Option<(u8, u8, bool, u64, u64, Option<u64>)>; 4],
    pub replay_slot: u32,
    pub replay: u32,
    pub decap: u32,
}

#[derive(Debug, PartialEq, Eq)]
enum Reject { Descriptor, MissingPn, Header, QosTid, NoCcmp(bool), NoGtk, KeyOctet(bool), ReplaySlot, Replay, Decap }

fn is_rx_indication(message: &[u8]) -> bool {
    message.first() == Some(&htt::HTT_T2H_MSG_TYPE_RX_IND)
}

fn qcacld_shadow_slot(fragment: bool, byte: u8, expected: u8) -> Result<(), usize> {
    if fragment { return Err(1); }
    if expected >= 4 || byte != expected { return Err(2); }
    Ok(())
}

// Observation only: these firmware values correlate with the installed GTK
// slot, but do not establish which key authenticated the decrypted frame.
fn observed_avm_slot(octet: u8) -> Option<u8> {
    match octet {
        0x01 | 0x02 | 0x04 | 0x08 => Some(octet.trailing_zeros() as u8),
        _ => None,
    }
}

pub(super) struct Protection {
    pairwise_ccmp: bool,
    group_ccmp: bool,
    pairwise_pn: [u64; RX_TIDS],
    group: Option<(u8, [u64; RX_TIDS])>,
    shadow_group_pn: [u64; RX_TIDS],
    shadow_rsc: u64,
    pending: u8,
    last_pending: u64,
}

impl Protection {
    pub(super) const fn new() -> Self {
        Self {
            pairwise_ccmp: false,
            group_ccmp: false,
            pairwise_pn: [0; RX_TIDS],
            group: None,
            shadow_group_pn: [0; RX_TIDS],
            shadow_rsc: 0,
            pending: 0,
            last_pending: 0,
        }
    }

    pub(super) fn installed_group(&mut self, key: u8, rsc: u64) {
        self.group = Some((key, [rsc; RX_TIDS]));
        self.shadow_group_pn = [rsc; RX_TIDS];
        self.shadow_rsc = rsc;
    }

    pub(super) fn installing_group(&mut self) {
        self.group_ccmp = false;
    }

    fn expire_pending(&mut self, now: u64) {
        if now.wrapping_sub(self.last_pending) >= DATA_PENDING_TIME {
            self.pending = 0;
        }
    }

    fn shadow_floor(&mut self, octet: u8, tid: u8, pn: u64) -> Result<&mut u64, usize> {
        let slot = observed_avm_slot(octet).ok_or(1usize)?;
        if !self.group_ccmp || self.group.as_ref().map(|(slot, _)| *slot) != Some(slot) {
            return Err(1);
        }
        let floor = self.shadow_group_pn.get_mut(usize::from(tid)).ok_or(4usize)?;
        if pn <= *floor {
            return Err(2);
        }
        Ok(floor)
    }

    fn replay_floor(&mut self, group: bool, key_octet: u8, tid: u8) -> Result<&mut u64, Reject> {
        if group {
            let (key, pn) = self.group.as_mut().ok_or(Reject::NoGtk)?;
            // Only the currently installed GTK is accepted. A CCMP key octet
            // contains ExtIV, the two key-ID bits and no other set bits.
            if !self.group_ccmp {
                return Err(Reject::NoCcmp(true));
            }
            if key_octet != (0x20 | (*key << 6)) {
                return Err(Reject::KeyOctet(true));
            }
            pn.get_mut(usize::from(tid)).ok_or(Reject::ReplaySlot)
        } else {
            if !self.pairwise_ccmp {
                return Err(Reject::NoCcmp(false));
            }
            if key_octet != 0x20 {
                return Err(Reject::KeyOctet(false));
            }
            self.pairwise_pn.get_mut(usize::from(tid)).ok_or(Reject::ReplaySlot)
        }
    }
}

impl<T: Transport> Station<'_, T>
where
    T::Error: core::fmt::Debug,
{
    pub fn data_diagnostics(&self) -> DataDiagnostics {
        self.data_diagnostics
    }

    /// Only for an explicitly armed RAM trial of the pinned firmware and board.
    /// Firmware integrity offload is assumed, not independently verified.
    pub fn private_rx_trial(&mut self, enabled: bool) {
        self.private_rx_trial = enabled;
    }

    pub(crate) fn ethernet_tx_ready(&mut self) -> bool {
        // The controlled port opens only after WMI confirms the pairwise CCMP
        // key. HTT SEC_IND describes RX security, not the TX encryption path.
        if !self.joined.connected || !self.joined.pairwise || self.joined.peer.is_none() {
            return false;
        }
        let now = self.client.now();
        self.joined.data.expire_pending(now);
        self.joined.data.pending < DATA_PENDING_LIMIT
    }

    /// Returns after the USB bulk transfer, not after an over-the-air ACK.
    pub(crate) fn send_ethernet(&mut self, ethernet: &[u8]) -> Result<(), Failed> {
        if !self.ethernet_tx_ready() {
            return Err(Failed("no protected transmit slot; poll and try again"));
        }
        if ethernet.get(12..14) == Some(&EAPOL_TYPE) {
            return Err(Failed("EAPOL belongs to the key exchange"));
        }
        let peer = self.joined.peer.ok_or(Failed("not associated"))?;
        let mut frame = [0; MAX_NATIVE_DATA];
        let sequence = self.next_sequence();
        let length = ieee80211::write_ethernet_data(
            &mut frame,
            ethernet,
            &self.address,
            &peer,
            sequence,
            false,
        )
        .map_err(|_| Failed("invalid Ethernet frame"))?;
        let result = self.transmit_data(&mut frame[..length], true).map(|_| ());
        let count = if result.is_ok() {
            &mut self.data_diagnostics.submitted
        } else {
            &mut self.data_diagnostics.submit_failed
        };
        *count = count.saturating_add(1);
        result
    }

    pub(super) fn transmit_data(
        &mut self,
        frame: &mut [u8],
        encrypted: bool,
    ) -> Result<u16, Failed> {
        let now = self.client.now();
        self.joined.data.expire_pending(now);
        let flags = if encrypted {
            frame[1] |= PROTECTED;
            TX_DATA
        } else {
            TX_DATA | TX_UNENCRYPTED
        };
        let id = self.transmit(frame, flags, TX_DATA_CLASS)?;
        let data = &mut self.joined.data;
        data.last_pending = now;
        data.pending = data.pending.saturating_add(1);
        Ok(id)
    }

    pub(super) fn note_htt(&mut self, length: usize, log: &mut impl Write) {
        let message = &self.frame[..length];
        if let Ok(indication) = htt::parse_security_indication(message) {
            let bucket;
            if self.joined.peer.is_some() && indication.peer_id == self.joined.peer_id {
                let ccmp = indication.security_type() == htt::SECURITY_AES_CCMP;
                bucket = if ccmp { usize::from(!indication.is_unicast()) } else { 2 };
                if indication.is_unicast() {
                    self.joined.data.pairwise_ccmp = ccmp;
                } else {
                    self.joined.data.group_ccmp = ccmp;
                }
            } else {
                bucket = 3;
            }
            let count = &mut self.data_diagnostics.sec[bucket];
            *count = count.saturating_add(1);
        } else if let Ok(completion) = htt::parse_tx_completion(message) {
            // AVM reuses bogus MSDU IDs. Its data completions are in order;
            // use their count for backpressure, never to acknowledge an individual send.
            let data = &mut self.joined.data;
            data.pending = data.pending.saturating_sub(completion.num_msdus);
            let count = &mut self.data_diagnostics.completion[usize::from(completion.flags & 7)];
            *count = count.saturating_add(u32::from(completion.num_msdus));
            self.report_transmission(length, log);
        }
    }

    pub(super) fn receive_ethernet(&mut self, length: usize, output: &mut [u8]) -> Option<usize> {
        if !is_rx_indication(&self.frame[..length]) {
            self.data_diagnostics.non_rx = self.data_diagnostics.non_rx.saturating_add(1);
            return None;
        }
        let result = self.checked_ethernet(length, output);
        let count = match result {
            Ok(_) => &mut self.data_diagnostics.accepted,
            Err(Reject::Descriptor) => &mut self.data_diagnostics.descriptor,
            Err(Reject::MissingPn) => &mut self.data_diagnostics.missing_pn,
            Err(Reject::Header) => &mut self.data_diagnostics.header,
            Err(Reject::QosTid) => &mut self.data_diagnostics.qos_tid,
            Err(Reject::NoCcmp(group)) => &mut self.data_diagnostics.no_ccmp[usize::from(group)],
            Err(Reject::NoGtk) => &mut self.data_diagnostics.no_gtk,
            Err(Reject::KeyOctet(group)) => &mut self.data_diagnostics.key_octet[usize::from(group)],
            Err(Reject::ReplaySlot) => &mut self.data_diagnostics.replay_slot,
            Err(Reject::Replay) => &mut self.data_diagnostics.replay,
            Err(Reject::Decap) => &mut self.data_diagnostics.decap,
        };
        *count = count.saturating_add(1);
        result.ok()
    }

    fn checked_ethernet(&mut self, length: usize, output: &mut [u8]) -> Result<usize, Reject> {
        let peer = self.joined.peer.ok_or(Reject::Descriptor)?;
        let rx = htt::parse_hl_rx_ind(&self.frame[..length]).map_err(|_| Reject::Descriptor)?;
        let range = htt::MpduRange { mpdu_count: 1, mpdu_range_status: htt::MPDU_OK };
        if rx.peer_id != self.joined.peer_id
            || rx.num_mpdu_ranges() != 1
            || rx.ranges().next() != Some(range)
            || rx.fw_desc.info0 & !0x02 != 0
            || !rx.last_msdu()
            || rx.fw_desc.version != 0
            || !matches!(
                (rx.fw_desc.len, rx.channel_info_present()),
                (12 | 20, false) | (20 | 28, true)
            )
            || rx.frame.len() > MAX_NATIVE_DATA
        {
            return Err(Reject::Descriptor);
        }
        let pn = rx.ccmp_pn().ok_or(Reject::MissingPn)?;
        let control = *rx.frame.get(1).ok_or(Reject::Header)?;
        if control & (PROTECTED | 3) != PROTECTED | 2 {
            return Err(Reject::Header);
        }
        let group = rx.frame.get(4).ok_or(Reject::Header)? & 1 != 0;
        if group != rx.multicast_broadcast() {
            return Err(Reject::Header);
        }
        let tid = rx.extended_tid();
        match rx.frame[0] {
            0x08 => (), // HL can strip the QoS header and retain the TID.
            0x88 if tid < htt::NON_QOS_TID && rx.frame.get(24).ok_or(Reject::QosTid)? & 0x0f == tid => (),
            _ => return Err(Reject::QosTid),
        }
        let key_octet = if self.private_rx_trial {
            let (fragment, byte) = rx.qcacld_key_metadata();
            let expected = if group { self.joined.data.group.as_ref().map_or(255, |(slot, _)| *slot) } else { 0 };
            qcacld_shadow_slot(fragment, byte, expected).map_err(|_| Reject::KeyOctet(group))?;
            0x20 | (expected << 6)
        } else {
            rx.key_id_octets()
        };
        let decap = |output: &mut [u8]| {
            let mut frame = [0; MAX_NATIVE_DATA];
            frame[..rx.frame.len()].copy_from_slice(rx.frame);
            frame[1] &= !PROTECTED;
            let length = ieee80211::read_ethernet_data(
                output, &frame[..rx.frame.len()], &self.address, &peer,
            ).map_err(|_| Reject::Decap)?;
            if output[12..14] == EAPOL_TYPE {
                return Err(Reject::Decap);
            }
            Ok(length)
        };
        let floor = match self.joined.data.replay_floor(group, key_octet, tid) {
            Ok(floor) => floor,
            Err(reason) => {
                if matches!(reason, Reject::KeyOctet(_)) {
                    let d = &mut self.data_diagnostics;
                    let cast = usize::from(group);
                    let (fragment, byte) = rx.qcacld_key_metadata();
                    let expected = if group { self.joined.data.group.as_ref().map_or(255, |(slot, _)| *slot) } else { 0 };
                    if !fragment && d.qcacld_sample[cast].is_none() {
                        d.qcacld_sample[cast] = Some((key_octet, byte, expected));
                    }
                    let bucket = match qcacld_shadow_slot(fragment, byte, expected) {
                        Err(bucket) => bucket,
                        Ok(()) if (if group {
                            self.joined.data.shadow_group_pn.get(usize::from(tid)).is_some_and(|floor| pn > *floor)
                        } else {
                            self.joined.data.replay_floor(false, 0x20, tid).is_ok_and(|floor| pn > *floor)
                        }) && decap(output).is_ok() => 0,
                        Ok(()) => 3,
                    };
                    d.qcacld[cast][bucket] = d.qcacld[cast][bucket].saturating_add(1);
                }
                if reason == Reject::KeyOctet(true) {
                    if let Some((key, _)) = self.joined.data.group.as_ref() {
                        if let Some(sample) = self.data_diagnostics.gtk_octet.get_mut(usize::from(*key)) {
                            if *sample == 0 {
                                *sample = u16::from(key_octet) + 1;
                            }
                            if let Some(sample) = self.data_diagnostics.gtk_pn_sample.get_mut(usize::from(*key)) {
                                if sample.is_none() && observed_avm_slot(key_octet) == Some(*key) {
                                    *sample = Some((tid, rx.fw_desc.len, rx.channel_info_present(), pn,
                                        self.joined.data.shadow_rsc,
                                        self.joined.data.shadow_group_pn.get(usize::from(tid)).copied()));
                                }
                            }
                            let bucket = match self.joined.data.shadow_floor(key_octet, tid, pn) {
                                Ok(shadow) if decap(output).is_ok() => {
                                    *shadow = pn;
                                    0
                                }
                                Ok(_) => 3,
                                Err(bucket) => bucket,
                            };
                            let count = &mut self.data_diagnostics.gtk_shadow[bucket];
                            *count = count.saturating_add(1);
                        }
                    }
                }
                return Err(reason);
            }
        };
        if pn <= *floor {
            return Err(Reject::Replay);
        }

        // The firmware returns a decrypted body without a CCMP IV or MIC, but
        // leaves Protected set. Only clear it after checking the HTT metadata.
        let length = decap(output)?;
        *floor = pn;
        Ok(length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn qcacld_shadow_checks_literal_numeric_slot_and_fragment() {
        assert_eq!(qcacld_shadow_slot(false, 0, 0), Ok(()));
        assert_eq!(qcacld_shadow_slot(false, 1, 1), Ok(()));
        assert_eq!(qcacld_shadow_slot(false, 2, 2), Ok(()));
        assert_eq!(qcacld_shadow_slot(true, 2, 2), Err(1));
        assert_eq!(qcacld_shadow_slot(false, 1, 2), Err(2));
        assert_eq!(qcacld_shadow_slot(false, 0x82, 2), Err(2));
    }

    #[test]
    fn non_rx_is_not_a_descriptor_rejection() {
        assert!(!is_rx_indication(&[htt::HTT_T2H_MSG_TYPE_TX_COMPL_IND]));
        assert!(!is_rx_indication(&[htt::HTT_T2H_MSG_TYPE_SEC_IND]));
        assert!(!is_rx_indication(&[]));
        assert!(is_rx_indication(&[htt::HTT_T2H_MSG_TYPE_RX_IND]));
    }

    #[test]
    fn hypothetical_slot_mapping_is_strict_and_never_updates_live_replay() {
        let mut p = Protection::new();
        p.installed_group(1, 9);
        assert_eq!(p.shadow_floor(2, 0, 10), Err(1));
        p.group_ccmp = true;
        for octet in [0, 1, 3, 4, 0x10, 0x60, 0x82] {
            assert_eq!(p.shadow_floor(octet, 0, 10), Err(1));
        }
        assert_eq!(p.shadow_floor(2, 19, 10), Err(4));
        assert_eq!(p.shadow_floor(2, 31, 10), Err(4));
        assert_eq!(p.shadow_floor(2, 16, 10), Ok(&mut 9));
        *p.shadow_floor(2, 18, 12).unwrap() = 12;
        assert_eq!(p.shadow_floor(2, 18, 12), Err(2));
        assert_eq!(p.shadow_floor(2, 16, 12), Ok(&mut 9));
        assert_eq!(p.shadow_floor(2, 0, 9), Err(2));
        *p.shadow_floor(2, 0, 10).unwrap() = 10;
        assert_eq!(p.shadow_floor(2, 0, 10), Err(2));
        assert_eq!(p.replay_floor(true, 2, 0), Err(Reject::KeyOctet(true)));
        assert_eq!(p.replay_floor(true, 0x60, 0), Ok(&mut 9));
        p.installing_group();
        p.installed_group(2, 4);
        assert_eq!(p.shadow_floor(4, 0, 5), Err(1));
        p.group_ccmp = true;
        assert_eq!(p.shadow_floor(2, 0, 11), Err(1));
        assert_eq!(p.shadow_floor(4, 0, 4), Err(2));
        assert_eq!(p.shadow_floor(4, 0, 5), Ok(&mut 4));
    }

    #[test]
    fn replay_floor_reasons_preserve_ccmp_key_and_tid_requirements() {
        let mut p = Protection::new();
        assert_eq!(p.replay_floor(false, 0x20, 0), Err(Reject::NoCcmp(false)));
        assert_eq!(p.replay_floor(true, 0x60, 0), Err(Reject::NoGtk));
        p.installed_group(1, 9);
        assert_eq!(p.replay_floor(true, 0x60, 0), Err(Reject::NoCcmp(true)));
        p.group_ccmp = true;
        p.pairwise_ccmp = true;
        assert_eq!(p.replay_floor(true, 1, 0), Err(Reject::KeyOctet(true)));
        assert_eq!(p.replay_floor(false, 0, 0), Err(Reject::KeyOctet(false)));
        assert_eq!(p.replay_floor(false, 0x20, 19), Err(Reject::ReplaySlot));
        assert_eq!(p.replay_floor(true, 0x60, 0), Ok(&mut 9));
        assert_eq!(p.replay_floor(false, 0x20, 16), Ok(&mut 0));
    }
}
