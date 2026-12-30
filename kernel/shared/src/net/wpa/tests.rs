extern crate std;

use super::crypto::{self, hex};
use super::*;
use std::vec;
use std::vec::Vec;

const PMK: [u8; 32] = [0x5a; 32];
const STATION: [u8; 6] = [2, 0, 0, 0, 0, 1];
const AP: [u8; 6] = [2, 0, 0, 0, 0, 2];
/// WPA2, CCMP for both keys, pre-shared key.
const RSNE: [u8; 22] = [
    48, 20, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 4, 1, 0, 0, 0x0f, 0xac, 2, 0, 0,
];
const GTK_1: [u8; 16] = [0x11; 16];
const GTK_2: [u8; 16] = [0x22; 16];

const MESSAGE_1: u16 = PAIRWISE | ACK;
const MESSAGE_3: u16 = PAIRWISE | INSTALL | ACK | MIC | SECURE | ENCRYPTED;
const GROUP_1: u16 = ACK | MIC | SECURE | ENCRYPTED;

fn station() -> Supplicant<impl FnMut(&mut [u8])> {
    let mut draws = 0;
    let random = move |nonce: &mut [u8]| {
        draws += 1;
        nonce.fill(draws);
    };
    Supplicant::new(PMK, STATION, AP, &RSNE, random).unwrap()
}

fn station_with_expected(expected: &[u8]) -> Supplicant<impl FnMut(&mut [u8])> {
    let mut draws = 0;
    let random = move |nonce: &mut [u8]| {
        draws += 1;
        nonce.fill(draws);
    };
    Supplicant::new_with_expected(PMK, STATION, AP, &RSNE, expected, random).unwrap()
}

/// The access point's side, built from the primitives alone.
struct AccessPoint {
    counter: u64,
    anonce: [u8; 32],
    ptk: [u8; 48],
}

impl AccessPoint {
    fn new() -> Self {
        Self {
            counter: 0,
            anonce: [0xa0; 32],
            ptk: [0; 48],
        }
    }

    fn kek(&self) -> [u8; 16] {
        self.ptk[16..32].try_into().unwrap()
    }

    fn frame(&mut self, info: u16, nonce: [u8; 32], data: &[u8]) -> Vec<u8> {
        self.counter += 1;
        let mut frame = vec![0; 99 + data.len()];
        frame[..2].copy_from_slice(&[2, 3]);
        frame[2..4].copy_from_slice(&(95 + data.len() as u16).to_be_bytes());
        frame[4] = 2;
        frame[5..7].copy_from_slice(&(info | 2).to_be_bytes());
        frame[7..9].copy_from_slice(&16u16.to_be_bytes());
        frame[9..17].copy_from_slice(&self.counter.to_be_bytes());
        frame[17..49].copy_from_slice(&nonce);
        frame[65..71].copy_from_slice(&[7, 6, 5, 4, 3, 2]);
        frame[97..99].copy_from_slice(&(data.len() as u16).to_be_bytes());
        frame[99..].copy_from_slice(data);
        if info & MIC != 0 {
            self.sign(&mut frame);
        }
        frame
    }

    fn sign(&self, frame: &mut [u8]) {
        frame[81..97].fill(0);
        let mic = crypto::hmac_sha1(&self.ptk[..16], &[frame]);
        frame[81..97].copy_from_slice(&mic[..16]);
    }

    fn message_1(&mut self) -> Vec<u8> {
        let anonce = self.anonce;
        self.frame(MESSAGE_1, anonce, &[])
    }

    /// Takes the SNonce of the second message, derives the keys and checks it.
    fn accept_2(&mut self, reply: &[u8]) {
        let snonce = &reply[17..49];
        let mut data = [&STATION[..], &AP[..], snonce, &self.anonce].concat();
        if AP < STATION {
            data[..12].rotate_left(6);
        }
        if self.anonce[..] < snonce[..] {
            data[12..].rotate_left(32);
        }
        crypto::prf(&PMK, b"Pairwise key expansion", &data, &mut self.ptk);
        self.check(reply, PAIRWISE | MIC, &RSNE);
    }

    fn check(&self, reply: &[u8], info: u16, data: &[u8]) {
        assert_eq!(reply.len(), 99 + data.len());
        assert_eq!(reply[1], 3);
        assert_eq!(reply[2..4], (95 + data.len() as u16).to_be_bytes());
        assert_eq!(reply[4], 2);
        assert_eq!(reply[5..7], (info | 2).to_be_bytes());
        assert_eq!(reply[9..17], self.counter.to_be_bytes());
        assert_eq!(&reply[99..], data);
        let mut signed = reply.to_vec();
        self.sign(&mut signed);
        assert_eq!(signed, reply, "wrong MIC");
    }

    /// Key data with the given group key, padded and wrapped.
    fn key_data(&self, index: u8, gtk: &[u8]) -> Vec<u8> {
        self.key_data_with_rsne(&RSNE, index, gtk)
    }

    fn key_data_with_rsne(&self, rsne: &[u8], index: u8, gtk: &[u8]) -> Vec<u8> {
        let mut data = rsne.to_vec();
        data.extend([0xdd, 6 + gtk.len() as u8, 0, 0x0f, 0xac, 1, index, 0]);
        data.extend(gtk);
        data.push(0xdd);
        while data.len() % 8 != 0 {
            data.push(0);
        }
        crypto::wrap(&self.kek(), &data)
    }

    fn message_3(&mut self) -> Vec<u8> {
        self.message_3_with_rsne(&RSNE)
    }

    fn message_3_with_rsne(&mut self, rsne: &[u8]) -> Vec<u8> {
        let (anonce, data) = (self.anonce, self.key_data_with_rsne(rsne, 1, &GTK_1));
        self.frame(MESSAGE_3, anonce, &data)
    }

    fn group_1(&mut self, index: u8, gtk: &[u8]) -> Vec<u8> {
        let data = self.key_data(index, gtk);
        self.frame(GROUP_1, [0; 32], &data)
    }
}

fn exchange<R: FnMut(&mut [u8])>(
    station: &mut Supplicant<R>,
    frame: &[u8],
) -> Result<(Vec<u8>, Response), Error> {
    let mut reply = [0; MAX_REPLY];
    let response = station.receive(frame, &mut reply)?;
    Ok((reply[..response.reply_length].to_vec(), response))
}

/// Runs the 4-way handshake and returns what the third message brought.
fn connect<R: FnMut(&mut [u8])>(ap: &mut AccessPoint, station: &mut Supplicant<R>) -> Response {
    let (reply, response) = exchange(station, &ap.message_1()).unwrap();
    assert_eq!((response.pairwise, response.group), (None, None));
    ap.accept_2(&reply);
    let (reply, response) = exchange(station, &ap.message_3()).unwrap();
    ap.check(&reply, PAIRWISE | MIC | SECURE, &[]);
    response
}

#[test]
fn derives_the_ptk_of_ieee_802_11_annex_j() {
    let pmk = hex("0dc0d6eb90555ed6419756b9a15ec3e3209b63df707dd508d14581f8982721af");
    let nonce = |text| <[u8; 32]>::try_from(hex(text)).unwrap();
    let station = Supplicant::new(
        pmk.try_into().unwrap(),
        [0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb5],
        [0xa0, 0xa1, 0xa1, 0xa3, 0xa4, 0xa5],
        &RSNE,
        |_: &mut [u8]| {},
    )
    .unwrap();
    let ptk = station.derive(
        &nonce("e0e1e2e3e4e5e6e7e8e9f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff000102030405"),
        &nonce("c0c1c2c3c4c5c6c7c8c9d0d1d2d3d4d5d6d7d8d9dadbdcdddedfe0e1e2e3e4e5"),
    );
    assert_eq!(
        ptk.to_vec(),
        hex(
            "379f9852d0199236b94e407ce4c00ec847c9edc01c2c6e5b4910caddfb3e51a7\
             b2360c79e9710fdd58bea93deaf06599"
        )
    );
}

#[test]
fn a_full_handshake_installs_every_key_once() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    let response = connect(&mut ap, &mut station);
    assert_eq!(response.pairwise, Some(ap.ptk[32..].try_into().unwrap()));
    let first = GroupKey {
        key: GTK_1,
        index: 1,
        transmit: false,
        rsc: 0x0203_0405_0607,
    };
    assert_eq!(response.group, Some(first));

    // A lost message 4: the access point repeats message 3.
    let (reply, response) = exchange(&mut station, &ap.message_3()).unwrap();
    ap.check(&reply, PAIRWISE | MIC | SECURE, &[]);
    assert_eq!((response.pairwise, response.group), (None, None));

    let (reply, response) = exchange(&mut station, &ap.group_1(2, &GTK_2)).unwrap();
    ap.check(&reply, MIC | SECURE, &[]);
    assert_eq!(response.pairwise, None);
    assert_eq!(response.group.map(|g| (g.key, g.index)), Some((GTK_2, 2)));

    // The same keys again, as after a lost reply or in a reinstallation attack.
    for (index, gtk) in [(2, GTK_2), (1, GTK_1), (3, GTK_2)] {
        let (reply, response) = exchange(&mut station, &ap.group_1(index, &gtk)).unwrap();
        ap.check(&reply, MIC | SECURE, &[]);
        assert_eq!(response.group, None);
    }
}

#[test]
fn legacy_message_3_does_not_require_the_beacon_rsn_element() {
    let mut different = RSNE;
    different[20] = 1;
    for rsne in [&different[..], &[][..]] {
        let (mut ap, mut station) = (AccessPoint::new(), station());
        let (reply, _) = exchange(&mut station, &ap.message_1()).unwrap();
        ap.accept_2(&reply);
        let (_, response) = exchange(&mut station, &ap.message_3_with_rsne(rsne)).unwrap();
        assert!(response.pairwise.is_some());
    }
}

#[test]
fn message_3_requires_the_beacon_rsn_element() {
    let mut expected = RSNE;
    expected[20] = 1;
    let (mut ap, mut station) = (AccessPoint::new(), station_with_expected(&expected));
    let (reply, _) = exchange(&mut station, &ap.message_1()).unwrap();
    ap.accept_2(&reply);
    let mut duplicated = RSNE.to_vec();
    duplicated.extend(RSNE);
    let malformed = [48, 255, 1];
    for rsne in [&RSNE[..], &[][..], &duplicated[..], &malformed[..]] {
        let frame = ap.message_3_with_rsne(rsne);
        assert_eq!(exchange(&mut station, &frame), Err(Error::BadRsne));
    }
    let (_, response) = exchange(&mut station, &ap.message_3_with_rsne(&expected)).unwrap();
    assert!(response.pairwise.is_some());
}

#[test]
fn group_rekey_does_not_require_an_rsn_element() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    connect(&mut ap, &mut station);
    let data = ap.key_data_with_rsne(&[], 2, &GTK_2);
    let frame = ap.frame(GROUP_1, [0; 32], &data);
    let (reply, response) = exchange(&mut station, &frame).unwrap();
    ap.check(&reply, MIC | SECURE, &[]);
    assert_eq!(response.group.map(|group| group.key), Some(GTK_2));
}

#[test]
fn rekeying_draws_a_new_snonce_and_new_keys() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    let first = connect(&mut ap, &mut station);
    let old_ptk = ap.ptk;
    ap.anonce = [0xb0; 32];
    let second = connect(&mut ap, &mut station);
    assert_ne!(old_ptk, ap.ptk);
    assert!(second.pairwise.is_some() && second.pairwise != first.pairwise);
    assert_eq!(second.group, None);
}

#[test]
fn a_repeated_message_1_keeps_the_snonce() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    let (first, _) = exchange(&mut station, &ap.message_1()).unwrap();
    let (second, _) = exchange(&mut station, &ap.message_1()).unwrap();
    assert_eq!(first[17..49], second[17..49]);
}

#[test]
fn forged_first_messages_do_not_disturb_the_handshake() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    let (reply, _) = exchange(&mut station, &ap.message_1()).unwrap();
    ap.accept_2(&reply);
    let forged = AccessPoint {
        counter: 1000,
        anonce: [0xee; 32],
        ptk: [0; 48],
    }
    .message_1();
    // Its high replay counter does not count, as it is not authenticated.
    exchange(&mut station, &forged).unwrap();
    let (_, response) = exchange(&mut station, &ap.message_3()).unwrap();
    assert!(response.pairwise.is_some());
    exchange(&mut station, &forged).unwrap();
    let (reply, response) = exchange(&mut station, &ap.message_3()).unwrap();
    ap.check(&reply, PAIRWISE | MIC | SECURE, &[]);
    assert_eq!(response.pairwise, None);
}

#[test]
fn rejects_replayed_counters() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    let message_1 = ap.message_1();
    let (reply, _) = exchange(&mut station, &message_1).unwrap();
    ap.accept_2(&reply);
    let message_3 = ap.message_3();
    exchange(&mut station, &message_3).unwrap();
    let group_1 = ap.group_1(2, &GTK_2);
    exchange(&mut station, &group_1).unwrap();
    for old in [message_1, message_3, group_1] {
        assert_eq!(exchange(&mut station, &old), Err(Error::Replay));
    }
}

#[test]
fn rejects_messages_out_of_order() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    for frame in [ap.message_3(), ap.group_1(1, &GTK_1)] {
        assert_eq!(exchange(&mut station, &frame), Err(Error::OutOfOrder));
    }
    let (reply, _) = exchange(&mut station, &ap.message_1()).unwrap();
    ap.accept_2(&reply);
    let group_1 = ap.group_1(1, &GTK_1);
    assert_eq!(exchange(&mut station, &group_1), Err(Error::OutOfOrder));
}

#[test]
fn rejects_every_damaged_bit_of_an_authenticated_message() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    let (reply, _) = exchange(&mut station, &ap.message_1()).unwrap();
    ap.accept_2(&reply);
    let message_3 = ap.message_3();
    for bit in 0..message_3.len() * 8 {
        let mut damaged = message_3.clone();
        damaged[bit / 8] ^= 1 << (bit % 8);
        assert!(exchange(&mut station, &damaged).is_err(), "bit {bit}");
    }
    let (_, response) = exchange(&mut station, &message_3).unwrap();
    assert!(response.pairwise.is_some());
    let mut group_1 = ap.group_1(2, &GTK_2);
    group_1[90] ^= 1;
    assert_eq!(exchange(&mut station, &group_1), Err(Error::BadMic));
}

#[test]
fn rejects_authentic_messages_with_bad_key_data() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    connect(&mut ap, &mut station);
    let mut damaged = ap.group_1(2, &GTK_2);
    damaged[100] ^= 1;
    ap.sign(&mut damaged);
    assert_eq!(exchange(&mut station, &damaged), Err(Error::BadKeyData));
    // A TKIP group key.
    let tkip = ap.group_1(2, &[0x33; 32]);
    assert_eq!(exchange(&mut station, &tkip), Err(Error::BadKeyData));
    // No group key, an element longer than the data, and too much data.
    for plain in [[0xdd, 0], [0xdd, 200]] {
        let mut data = [0; 16];
        data[..2].copy_from_slice(&plain);
        let data = crypto::wrap(&ap.kek(), &data);
        let frame = ap.frame(GROUP_1, [0; 32], &data);
        assert_eq!(exchange(&mut station, &frame), Err(Error::BadKeyData));
    }
    let huge = crypto::wrap(&ap.kek(), &[0; MAX_KEY_DATA + 8]);
    let huge = ap.frame(GROUP_1, [0; 32], &huge);
    assert_eq!(exchange(&mut station, &huge), Err(Error::BadKeyData));
    // None of these counted: a good one still works.
    let (_, response) = exchange(&mut station, &ap.group_1(2, &GTK_2)).unwrap();
    assert!(response.group.is_some());
}

#[test]
fn a_short_reply_buffer_changes_nothing() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    let message_1 = ap.message_1();
    let mut small = [0; 98];
    assert_eq!(station.receive(&message_1, &mut small), Err(Error::NoRoom));
    let (reply, _) = exchange(&mut station, &message_1).unwrap();
    ap.accept_2(&reply);
    let message_3 = ap.message_3();
    assert_eq!(station.receive(&message_3, &mut small), Err(Error::NoRoom));
    let (_, response) = exchange(&mut station, &message_3).unwrap();
    assert!(response.pairwise.is_some() && response.group.is_some());
}

#[test]
fn accepts_ethernet_padding_and_rejects_every_truncation() {
    let mut ap = AccessPoint::new();
    let mut first = station();
    let message_1 = ap.message_1();
    let (reply, _) = exchange(&mut first, &message_1).unwrap();
    ap.accept_2(&reply);
    let frames = [message_1, ap.message_3(), ap.group_1(2, &GTK_2)];
    // A second station that draws the same SNonce.
    let mut station = station();
    for frame in frames {
        for length in 0..frame.len() {
            assert_eq!(
                exchange(&mut station, &frame[..length]),
                Err(Error::Malformed)
            );
        }
        let mut padded = frame.clone();
        padded.extend([0; 7]);
        exchange(&mut station, &padded).unwrap();
    }
}

#[test]
fn survives_arbitrary_input() {
    let (mut ap, mut station) = (AccessPoint::new(), station());
    connect(&mut ap, &mut station);
    let samples = [ap.message_1(), ap.message_3(), ap.group_1(2, &GTK_2)];
    let mut seed = 0x1234_5678u32;
    let mut random = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed as usize
    };
    for round in 0..3000 {
        let mut frame = samples[round % samples.len()].clone();
        for _ in 0..1 + random() % 4 {
            let index = random() % frame.len();
            frame[index] = random() as u8;
        }
        if round % 2 == 0 {
            frame.truncate(random() % frame.len());
        }
        let _ = exchange(&mut station, &frame);
        let noise: Vec<u8> = (0..random() % 200).map(|_| random() as u8).collect();
        let _ = exchange(&mut station, &noise);
        let _ = group_key(&noise, 0);
    }
}

#[test]
fn takes_only_a_whole_rsn_element() {
    for element in [&RSNE[..21], &[48, 0, 0], &[221, 0], &[], &[48; 65]] {
        assert!(Supplicant::new(PMK, STATION, AP, element, |_: &mut [u8]| {}).is_none());
    }
}

#[test]
fn derives_the_wpa2_pmk_at_runtime() {
    let pmk = derive_pmk(b"password", b"IEEE").unwrap();
    let expected = hex("f42c6fc52df0ebef9ebb4b90b38a5f902e83fe1b135a70e23aed762e9710a12e");
    assert_eq!(pmk.as_slice(), expected.as_slice());
    assert!(derive_pmk(b"short", b"IEEE").is_none());
    assert!(derive_pmk(b"password", b"").is_none());
}
