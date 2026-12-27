//! WMI commands used to associate a station and install its WPA2 keys.
//!
//! The fixed layouts and element order follow the AVM ath10k TLV driver.

use super::wmi_tlv::{self as wmi, Command};

pub const PEER_TYPE_DEFAULT: u32 = 0;
pub const PEER_TYPE_BSS: u32 = 1;
pub const KEY_GROUP: u32 = 1;
pub const KEY_TX_USAGE: u32 = 2;
pub const CIPHER_NONE: u32 = 0;
pub const CIPHER_AES_CCM: u32 = 4;
pub const PEER_AUTHORIZE: u32 = 3;
pub const PEER_AMPDU: u32 = 2;
pub const PEER_CHAN_WIDTH: u32 = 4;
pub const PEER_NSS: u32 = 5;
pub const PEER_PHYMODE: u32 = 13;

pub fn peer_create(
    command: &mut Command,
    vdev_id: u32,
    address: &[u8; 6],
    peer_type: u32,
) {
    command.element(wmi::TAG_PEER_CREATE, 16);
    command.word(vdev_id);
    command.address(address);
    command.word(peer_type);
}

pub fn peer_delete(command: &mut Command, vdev_id: u32, address: &[u8; 6]) {
    command.element(wmi::TAG_PEER_DELETE, 12);
    command.word(vdev_id);
    command.address(address);
}

/// Stopping a device and taking it down name only the device.
pub fn vdev_only(command: &mut Command, tag: u16, vdev_id: u32) {
    command.element(tag, 4);
    command.word(vdev_id);
}

pub fn peer_set_param(
    command: &mut Command,
    vdev_id: u32,
    address: &[u8; 6],
    param_id: u32,
    param_value: u32,
) {
    command.element(wmi::TAG_PEER_SET_PARAM, 20);
    command.word(vdev_id);
    command.address(address);
    command.word(param_id);
    command.word(param_value);
}

pub fn vdev_up(command: &mut Command, vdev_id: u32, aid: u32, bssid: &[u8; 6]) {
    command.element(wmi::TAG_VDEV_UP, 16);
    command.word(vdev_id);
    command.word(aid);
    command.address(bssid);
}

pub fn vdev_set_param(command: &mut Command, vdev_id: u32, param_id: u32, value: u32) {
    command.element(wmi::TAG_VDEV_SET_PARAM, 12);
    command.words(&[vdev_id, param_id, value]);
}

/// Writes a CCMP key command. The key data element is padded to a word.
pub fn install_key(
    command: &mut Command,
    vdev_id: u32,
    peer: Option<&[u8; 6]>,
    key_index: u32,
    flags: u32,
    cipher: u32,
    key: &[u8],
) -> bool {
    if key.len() > 32 {
        return false;
    }
    let padded = (key.len() + 3) & !3;
    command.element(wmi::TAG_VDEV_INSTALL_KEY, 92);
    command.word(vdev_id);
    if let Some(peer) = peer {
        command.address(peer);
    } else {
        command.raw(&[0; 8]);
    }
    command.words(&[key_index, flags, cipher]);
    // Three sequence counters and two WPI counters are zero for CCMP.
    command.words(&[0; 6]);
    command.raw(&[0; 32]);
    command.words(&[key.len() as u32, 0, 0]);
    command.element(wmi::ARRAY_BYTE, padded);
    command.raw(key);
    command.raw(&[0; 4][..padded - key.len()]);
    true
}

/// The peer capabilities needed by the firmware's association command.
pub struct PeerAssoc<'a> {
    pub vdev_id: u32,
    pub new_assoc: bool,
    pub assoc_id: u32,
    pub flags: u32,
    pub caps: u32,
    pub listen_interval: u32,
    pub ht_caps: u32,
    pub max_mpdu: u32,
    pub mpdu_density: u32,
    pub rate_caps: u32,
    pub nss: u32,
    pub vht_caps: u32,
    pub phy_mode: u32,
    pub ht_info: [u32; 2],
    pub legacy_rates: &'a [u8],
    pub ht_rates: &'a [u8],
    pub vht_rates: [u32; 4],
}

fn rates(command: &mut Command, values: &[u8]) {
    let padded = (values.len() + 3) & !3;
    command.element(wmi::ARRAY_BYTE, padded);
    command.raw(values);
    command.raw(&[0; 4][..padded - values.len()]);
}

pub fn peer_assoc(command: &mut Command, address: &[u8; 6], info: PeerAssoc<'_>) -> bool {
    if info.mpdu_density > 16 || info.legacy_rates.len() > 128 || info.ht_rates.len() > 128 {
        return false;
    }
    command.element(wmi::TAG_PEER_ASSOC, 76);
    command.address(address);
    command.words(&[
        info.vdev_id,
        u32::from(info.new_assoc),
        info.assoc_id,
        info.flags,
        info.caps,
        info.listen_interval,
        info.ht_caps,
        info.max_mpdu,
        info.mpdu_density,
        info.rate_caps,
        info.nss,
        info.vht_caps,
        info.phy_mode,
        info.ht_info[0],
        info.ht_info[1],
        info.legacy_rates.len() as u32,
        info.ht_rates.len() as u32,
    ]);
    rates(command, info.legacy_rates);
    rates(command, info.ht_rates);
    command.element(wmi::TAG_VHT_RATE_SET, 16);
    command.words(&info.vht_rates);
    true
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    const AP: [u8; 6] = [2, 0, 0, 0, 0, 2];

    #[test]
    fn peer_and_vdev_commands_have_the_reference_layouts() {
        let mut bytes = [0; 64];
        let mut command = Command::new(&mut bytes, wmi::PEER_CREATE);
        peer_create(&mut command, 0, &AP, PEER_TYPE_DEFAULT);
        let sent = command.finish().unwrap();
        let value = wmi::find(&sent[4..], wmi::TAG_PEER_CREATE).unwrap();
        assert_eq!(value.len(), 16);
        assert_eq!(wmi::word(value, 0), 0);
        assert_eq!(&value[4..12], &[2, 0, 0, 0, 0, 2, 0, 0]);
        assert_eq!(wmi::word(value, 3), PEER_TYPE_DEFAULT);

        let mut bytes = [0; 64];
        let mut command = Command::new(&mut bytes, wmi::VDEV_UP);
        vdev_up(&mut command, 0, 7, &AP);
        let sent = command.finish().unwrap();
        let value = wmi::find(&sent[4..], wmi::TAG_VDEV_UP).unwrap();
        assert_eq!(value.len(), 16);
        assert_eq!(wmi::word(value, 0), 0);
        assert_eq!(wmi::word(value, 1), 7);
        assert_eq!(&value[8..16], &[2, 0, 0, 0, 0, 2, 0, 0]);

        let mut bytes = [0; 64];
        let mut command = Command::new(&mut bytes, wmi::PEER_SET_PARAM);
        peer_set_param(&mut command, 0, &AP, PEER_AUTHORIZE, 1);
        let sent = command.finish().unwrap();
        let value = wmi::find(&sent[4..], wmi::TAG_PEER_SET_PARAM).unwrap();
        assert_eq!(value.len(), 20);
        assert_eq!(wmi::word(value, 0), 0);
        assert_eq!(&value[4..12], &[2, 0, 0, 0, 0, 2, 0, 0]);
        assert_eq!(wmi::word(value, 3), PEER_AUTHORIZE);
        assert_eq!(wmi::word(value, 4), 1);
    }

    #[test]
    fn key_data_is_padded_without_changing_its_length() {
        let mut bytes = [0; 256];
        let mut command = Command::new(&mut bytes, wmi::VDEV_INSTALL_KEY);
        assert!(install_key(
            &mut command,
            0,
            Some(&AP),
            0,
            KEY_GROUP,
            CIPHER_AES_CCM,
            &[0x11; 15],
        ));
        let sent = command.finish().unwrap();
        let fixed = wmi::find(&sent[4..], wmi::TAG_VDEV_INSTALL_KEY).unwrap();
        assert_eq!(fixed.len(), 92);
        assert_eq!(wmi::word(fixed, 3), 0);
        assert_eq!(wmi::word(fixed, 4), KEY_GROUP);
        assert_eq!(wmi::word(fixed, 5), CIPHER_AES_CCM);
        assert_eq!(wmi::word(fixed, 20), 15);
        assert_eq!(wmi::word(fixed, 21), 0);
        assert_eq!(wmi::word(fixed, 22), 0);
        let data = wmi::find(&sent[4..], wmi::ARRAY_BYTE).unwrap();
        assert_eq!(data.len(), 16);
        assert_eq!(&data[..15], &[0x11; 15]);
        assert_eq!(data[15], 0);

        let mut bytes = [0; 256];
        let mut command = Command::new(&mut bytes, wmi::VDEV_INSTALL_KEY);
        assert!(!install_key(
            &mut command,
            0,
            None,
            0,
            KEY_GROUP,
            CIPHER_AES_CCM,
            &[0; 33],
        ));
    }

    #[test]
    fn association_contains_rates_and_vht_rates_in_order() {
        let mut bytes = [0; 512];
        let mut command = Command::new(&mut bytes, wmi::PEER_ASSOC);
        let info = PeerAssoc {
            vdev_id: 0,
            new_assoc: true,
            assoc_id: 7,
            flags: 0,
            caps: 0x431,
            listen_interval: 10,
            ht_caps: 0x1e,
            max_mpdu: 3,
            mpdu_density: 0,
            rate_caps: 0,
            nss: 1,
            vht_caps: 0,
            phy_mode: 1,
            ht_info: [0x1234, 0x5678],
            legacy_rates: &[0x82, 0x84, 0x8b, 0x96],
            ht_rates: &[0x0c],
            vht_rates: [1, 2, 3, 4],
        };
        assert!(peer_assoc(&mut command, &AP, info));
        let sent = command.finish().unwrap();
        let fixed = wmi::find(&sent[4..], wmi::TAG_PEER_ASSOC).unwrap();
        assert_eq!(fixed.len(), 76);
        assert_eq!(&fixed[..8], &[2, 0, 0, 0, 0, 2, 0, 0]);
        assert_eq!(wmi::word(fixed, 2), 0);
        assert_eq!(wmi::word(fixed, 3), 1);
        assert_eq!(wmi::word(fixed, 4), 7);
        assert_eq!(wmi::word(fixed, 15), 0x1234);
        assert_eq!(wmi::word(fixed, 16), 0x5678);
        assert_eq!(wmi::word(fixed, 17), 4);
        assert_eq!(wmi::word(fixed, 18), 1);

        let mut elements = wmi::Elements::new(&sent[4..]);
        let (tag, legacy) = elements.next().unwrap().unwrap();
        assert_eq!(tag, wmi::TAG_PEER_ASSOC);
        assert_eq!(legacy.len(), 76);
        let (tag, legacy) = elements.next().unwrap().unwrap();
        assert_eq!(tag, wmi::ARRAY_BYTE);
        assert_eq!(legacy, &[0x82, 0x84, 0x8b, 0x96]);
        let (tag, ht) = elements.next().unwrap().unwrap();
        assert_eq!(tag, wmi::ARRAY_BYTE);
        assert_eq!(ht, &[0x0c, 0, 0, 0]);
        let (tag, vht) = elements.next().unwrap().unwrap();
        assert_eq!(tag, wmi::TAG_VHT_RATE_SET);
        assert_eq!(vht.len(), 16);
        assert_eq!(wmi::word(vht, 0), 1);
        assert_eq!(wmi::word(vht, 3), 4);
        assert!(elements.next().is_none());
    }

    #[test]
    fn invalid_association_parameters_are_refused() {
        let mut bytes = [0; 512];
        let mut command = Command::new(&mut bytes, wmi::PEER_ASSOC);
        let info = PeerAssoc {
            vdev_id: 0,
            new_assoc: true,
            assoc_id: 7,
            flags: 0,
            caps: 0,
            listen_interval: 0,
            ht_caps: 0,
            max_mpdu: 0,
            mpdu_density: 17,
            rate_caps: 0,
            nss: 1,
            vht_caps: 0,
            phy_mode: 1,
            ht_info: [0; 2],
            legacy_rates: &[],
            ht_rates: &[],
            vht_rates: [0; 4],
        };
        assert!(!peer_assoc(&mut command, &AP, info));
    }
}
