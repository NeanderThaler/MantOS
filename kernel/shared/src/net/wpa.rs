//! The WPA2 login to a wireless network: the station's side of the 4-way
//! handshake and the group key handshake of WPA2-Personal with CCMP
//! (IEEE 802.11i, EAPOL-Key descriptor version 2).
//!
//! The pairwise master key is PBKDF2-HMAC-SHA1(passphrase, SSID, 4096 rounds,
//! 32 bytes), derived at build time for the original autostart or at runtime
//! by [`derive_pmk`] for a desktop connection request.
//!
//! Create one `Supplicant` per association and give it every frame with
//! ethertype 0x888e that comes from the access point, starting at the EAPOL
//! header. On success send the reply first and only then install the keys. A
//! key is returned once only, however often the access point (or an attacker
//! replaying it) sends it, so that its packet numbers are never reset.

mod crypto;
#[cfg(test)]
mod tests;

/// The longest RSN information element that can be given to `Supplicant::new`.
pub const MAX_RSNE: usize = 64;
/// The RSN element of a station which wants WPA2 with a password: CCMP for both
/// directions.
pub const WPA2_PSK_RSNE: [u8; 22] = [
    0x30, 0x14, 0x01, 0x00, 0x00, 0x0f, 0xac, 0x04, 0x01, 0x00, 0x00, 0x0f, 0xac, 0x04, 0x01,
    0x00, 0x00, 0x0f, 0xac, 0x02, 0x00, 0x00,
];
/// A reply buffer of this size is always big enough.
pub const MAX_REPLY: usize = HEADER + MAX_RSNE;

/// Overwrites a secret with zeroes. The writes are volatile, so that they are
/// not left out although nothing reads the bytes afterwards.
pub fn wipe(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: The reference is valid for this write.
        unsafe { core::ptr::write_volatile(byte, 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

/// Derives the WPA2 pairwise master key from a passphrase and SSID.
///
/// PBKDF2-HMAC-SHA1 uses 4096 rounds and two 20-byte blocks for a 32-byte PMK.
pub fn derive_pmk(password: &[u8], ssid: &[u8]) -> Option<[u8; 32]> {
    derive_pmk_with_tick(password, ssid, || {})
}

/// As [`derive_pmk`], with a callback for long-running tablet derivations.
pub fn derive_pmk_with_tick(
    password: &[u8],
    ssid: &[u8],
    mut tick: impl FnMut(),
) -> Option<[u8; 32]> {
    if !(8..=63).contains(&password.len()) || ssid.is_empty() || ssid.len() > 32 {
        return None;
    }
    let mut pmk = [0; 32];
    for (block, output) in (1u32..=2).zip(pmk.chunks_mut(20)) {
        let mut initial = crypto::hmac_sha1(password, &[ssid, &block.to_be_bytes()]);
        let mut accumulated = initial;
        for round in 1..4096 {
            if round % 64 == 0 {
                tick();
            }
            initial = crypto::hmac_sha1(password, &[&initial]);
            for (sum, byte) in accumulated.iter_mut().zip(initial) {
                *sum ^= byte;
            }
        }
        output.copy_from_slice(&accumulated[..output.len()]);
        tick();
    }
    Some(pmk)
}

/// EAPOL header and key descriptor, up to the key data.
const HEADER: usize = 99;
const MIC_AT: usize = 81;
const MAX_KEY_DATA: usize = 512;
const KEY_PACKET: u8 = 3;
const RSN_DESCRIPTOR: u8 = 2;

// Key information bits.
const VERSION: u16 = 2; // HMAC-SHA1 MIC, AES key wrap
const PAIRWISE: u16 = 1 << 3;
const INSTALL: u16 = 1 << 6;
const ACK: u16 = 1 << 7;
const MIC: u16 = 1 << 8;
const SECURE: u16 = 1 << 9;
const ERROR: u16 = 1 << 10;
const REQUEST: u16 = 1 << 11;
const ENCRYPTED: u16 = 1 << 12;
const SMK: u16 = 1 << 13;

/// Why a frame was ignored. Nothing has changed then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not a complete EAPOL-Key frame.
    Malformed,
    /// Another packet type, descriptor, cipher or message than handled here.
    Unsupported,
    /// The replay counter is not newer than that of the last authentic message.
    Replay,
    /// A message that depends on an earlier one that has not arrived.
    OutOfOrder,
    BadMic,
    /// The key data cannot be unwrapped or lacks a usable group key.
    BadKeyData,
    /// Message 3 does not contain the access point's expected RSN element.
    BadRsne,
    /// The reply buffer is too small.
    NoRoom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupKey {
    pub key: [u8; 16],
    /// The key ID in the CCMP header, 0 to 3.
    pub index: u8,
    /// The station may also send with this key.
    pub transmit: bool,
    /// The last packet number the access point has used with this key.
    pub rsc: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Response {
    /// How much of the reply buffer to send, with ethertype 0x888e.
    pub reply_length: usize,
    /// A new CCMP key for the frames between station and access point (key
    /// ID 0, packet numbers start over).
    pub pairwise: Option<[u8; 16]>,
    /// A new CCMP key for broadcast and multicast frames.
    pub group: Option<GroupKey>,
}

/// KCK, KEK and temporal key, 16 bytes each.
type Ptk = [u8; 48];

fn part(ptk: &Ptk, index: usize) -> [u8; 16] {
    core::array::from_fn(|i| ptk[16 * index + i])
}

pub struct Supplicant<R: FnMut(&mut [u8]) = fn(&mut [u8])> {
    pmk: [u8; 32],
    own: [u8; 6],
    ap: [u8; 6],
    rsne: [u8; MAX_RSNE],
    rsne_length: usize,
    expected_rsne: Option<([u8; MAX_RSNE], usize)>,
    random: R,
    /// Drawn for the first message 1 and kept until a message 3 has used it.
    snonce: Option<[u8; 32]>,
    /// The keys in use, proven by a message 3.
    ptk: Option<Ptk>,
    /// The replay counter of the last message with a correct MIC.
    replay: Option<u64>,
    /// The group keys handed out so far, by key ID.
    groups: [Option<[u8; 16]>; 4],
}

/// The keys do not outlive the connection.
impl<R: FnMut(&mut [u8])> Drop for Supplicant<R> {
    fn drop(&mut self) {
        wipe(&mut self.pmk);
        for secret in [&mut self.snonce].into_iter().flatten() {
            wipe(secret);
        }
        for secret in [&mut self.ptk].into_iter().flatten() {
            wipe(secret);
        }
        for secret in self.groups.iter_mut().flatten() {
            wipe(secret);
        }
    }
}

impl<R: FnMut(&mut [u8])> Supplicant<R> {
    /// `rsne` is the whole RSN element (ID 48, length, body) as sent in the
    /// association request. `random` fills the SNonce and must be
    /// unpredictable and never repeat.
    pub fn new(pmk: [u8; 32], own: [u8; 6], ap: [u8; 6], rsne: &[u8], random: R) -> Option<Self> {
        Self::new_inner(pmk, own, ap, rsne, None, random)
    }

    /// As [`Supplicant::new`], but also requires message 3 to contain the
    /// access point's beacon RSN element.
    pub fn new_with_expected(
        pmk: [u8; 32],
        own: [u8; 6],
        ap: [u8; 6],
        rsne: &[u8],
        expected_rsne: &[u8],
        random: R,
    ) -> Option<Self> {
        Self::new_inner(pmk, own, ap, rsne, Some(expected_rsne), random)
    }

    fn new_inner(
        pmk: [u8; 32],
        own: [u8; 6],
        ap: [u8; 6],
        rsne: &[u8],
        expected_rsne: Option<&[u8]>,
        random: R,
    ) -> Option<Self> {
        let copy = |element: &[u8]| {
            let [48, length, body @ ..] = element else {
                return None;
            };
            if usize::from(*length) != body.len() || element.len() > MAX_RSNE {
                return None;
            }
            let mut copy = [0; MAX_RSNE];
            copy[..element.len()].copy_from_slice(element);
            Some((copy, element.len()))
        };
        let (rsne, rsne_length) = copy(rsne)?;
        let expected_rsne = match expected_rsne {
            Some(element) => {
                let (copy, length) = copy(element)?;
                Some((copy, length))
            }
            None => None,
        };
        Some(Self {
            pmk,
            own,
            ap,
            rsne,
            rsne_length,
            expected_rsne,
            random,
            snonce: None,
            ptk: None,
            replay: None,
            groups: [None; 4],
        })
    }

    /// Handles one EAPOL frame. Trailing Ethernet padding is allowed.
    pub fn receive(&mut self, frame: &[u8], reply: &mut [u8]) -> Result<Response, Error> {
        let message = Message::parse(frame)?;
        if self.replay.is_some_and(|last| message.counter <= last) {
            return Err(Error::Replay);
        }
        let has = |bit| message.info & bit != 0;
        match (has(PAIRWISE), has(MIC), has(ENCRYPTED)) {
            (true, false, false) => self.message_1(&message, reply),
            (true, true, true) if has(INSTALL) => self.message_3(&message, reply),
            (false, true, true) => self.group_message_1(&message, reply),
            _ => Err(Error::Unsupported),
        }
    }

    fn derive(&self, anonce: &[u8; 32], snonce: &[u8; 32]) -> Ptk {
        let mut data = [0; 76];
        data[..6].copy_from_slice(&self.own.min(self.ap));
        data[6..12].copy_from_slice(&self.own.max(self.ap));
        data[12..44].copy_from_slice(anonce.min(snonce));
        data[44..].copy_from_slice(anonce.max(snonce));
        let mut ptk = [0; 48];
        crypto::prf(&self.pmk, b"Pairwise key expansion", &data, &mut ptk);
        ptk
    }

    /// Not authenticated: only answered, nothing in use changes.
    fn message_1(&mut self, message: &Message, reply: &mut [u8]) -> Result<Response, Error> {
        let snonce = self.snonce.unwrap_or_else(|| {
            let mut nonce = [0; 32];
            (self.random)(&mut nonce);
            nonce
        });
        let ptk = self.derive(&message.nonce, &snonce);
        let reply_length = write_reply(
            reply,
            PAIRWISE | MIC,
            message.counter,
            &snonce,
            &self.rsne[..self.rsne_length],
            &part(&ptk, 0),
        )?;
        self.snonce = Some(snonce);
        Ok(Response {
            reply_length,
            pairwise: None,
            group: None,
        })
    }

    fn message_3(&mut self, message: &Message, reply: &mut [u8]) -> Result<Response, Error> {
        if self.snonce.is_none() && self.ptk.is_none() {
            return Err(Error::OutOfOrder);
        }
        let authentic = |ptk: &Ptk| message.authentic(&part(ptk, 0));
        // Deriving from the ANonce of this message makes forged first messages
        // harmless. The keys in use serve a repeated message 3.
        let fresh = self
            .snonce
            .map(|snonce| self.derive(&message.nonce, &snonce))
            .filter(authentic);
        let ptk = fresh
            .or_else(|| self.ptk.filter(authentic))
            .ok_or(Error::BadMic)?;
        if message.key_length != 16 {
            return Err(Error::Unsupported);
        }
        let expected_rsne = self
            .expected_rsne
            .as_ref()
            .map(|(rsne, length)| &rsne[..*length]);
        let group = message.key_data(&part(&ptk, 1), expected_rsne)?;
        let reply_length = write_reply(
            reply,
            PAIRWISE | MIC | SECURE,
            message.counter,
            &[0; 32],
            &[],
            &part(&ptk, 0),
        )?;
        self.replay = Some(message.counter);
        let key = part(&ptk, 2);
        let pairwise = (self.ptk.map(|old| part(&old, 2)) != Some(key)).then_some(key);
        if fresh.is_some() {
            self.ptk = fresh;
            self.snonce = None;
        }
        Ok(Response {
            reply_length,
            pairwise,
            group: group.and_then(|group| self.new_group_key(group)),
        })
    }

    fn group_message_1(&mut self, message: &Message, reply: &mut [u8]) -> Result<Response, Error> {
        let ptk = self.ptk.ok_or(Error::OutOfOrder)?;
        if !message.authentic(&part(&ptk, 0)) {
            return Err(Error::BadMic);
        }
        let group = message
            .key_data(&part(&ptk, 1), None)?
            .ok_or(Error::BadKeyData)?;
        let reply_length = write_reply(
            reply,
            MIC | SECURE,
            message.counter,
            &[0; 32],
            &[],
            &part(&ptk, 0),
        )?;
        self.replay = Some(message.counter);
        Ok(Response {
            reply_length,
            pairwise: None,
            group: self.new_group_key(group),
        })
    }

    /// The key, unless it has been handed out before (key reinstallation).
    fn new_group_key(&mut self, group: GroupKey) -> Option<GroupKey> {
        if self.groups.contains(&Some(group.key)) {
            return None;
        }
        self.groups[usize::from(group.index)] = Some(group.key);
        Some(group)
    }
}

/// A received EAPOL-Key frame from the access point.
struct Message<'a> {
    /// Up to the end of the EAPOL body.
    frame: &'a [u8],
    info: u16,
    key_length: u16,
    counter: u64,
    nonce: [u8; 32],
    rsc: u64,
    data: &'a [u8],
}

impl<'a> Message<'a> {
    fn parse(frame: &'a [u8]) -> Result<Self, Error> {
        if frame.len() < HEADER {
            return Err(Error::Malformed);
        }
        if frame[1] != KEY_PACKET {
            return Err(Error::Unsupported);
        }
        let length = 4 + usize::from(u16::from_be_bytes([frame[2], frame[3]]));
        let frame = frame.get(..length).ok_or(Error::Malformed)?;
        if length < HEADER {
            return Err(Error::Malformed);
        }
        let data_length = usize::from(u16::from_be_bytes([frame[97], frame[98]]));
        let data = frame[HEADER..].get(..data_length).ok_or(Error::Malformed)?;
        let info = u16::from_be_bytes([frame[5], frame[6]]);
        if frame[4] != RSN_DESCRIPTOR
            || info & 7 != VERSION
            || info & ACK == 0
            || info & (ERROR | REQUEST | SMK) != 0
        {
            return Err(Error::Unsupported);
        }
        let eight = |at: usize| core::array::from_fn(|i| frame[at + i]);
        Ok(Self {
            frame,
            info,
            key_length: u16::from_be_bytes([frame[7], frame[8]]),
            counter: u64::from_be_bytes(eight(9)),
            nonce: core::array::from_fn(|i| frame[17 + i]),
            rsc: u64::from_le_bytes(eight(65)) & 0xffff_ffff_ffff,
            data,
        })
    }

    fn authentic(&self, kck: &[u8; 16]) -> bool {
        let expected = mic(kck, self.frame);
        let received = &self.frame[MIC_AT..MIC_AT + 16];
        // In constant time.
        let difference = received
            .iter()
            .zip(expected)
            .fold(0, |sum, (a, b)| sum | (a ^ b));
        difference == 0
    }

    fn key_data(
        &self,
        kek: &[u8; 16],
        expected_rsne: Option<&[u8]>,
    ) -> Result<Option<GroupKey>, Error> {
        let mut plain = [0; MAX_KEY_DATA];
        let length = crypto::unwrap(kek, self.data, &mut plain).ok_or(Error::BadKeyData)?;
        checked_group_key(&plain[..length], self.rsc, expected_rsne)
    }
}

/// Looks for the group key in the key data, a list of information elements and
/// key data encapsulations (ID 0xdd).
fn group_key(mut data: &[u8], rsc: u64) -> Result<Option<GroupKey>, Error> {
    while let [id, length, rest @ ..] = data {
        if *id == 0xdd && *length == 0 {
            break; // Padding.
        }
        let length = usize::from(*length);
        let body = rest.get(..length).ok_or(Error::BadKeyData)?;
        if let (0xdd, [0x00, 0x0f, 0xac, 1, value @ ..]) = (*id, body) {
            let [info, _, key @ ..] = value else {
                return Err(Error::BadKeyData);
            };
            return Ok(Some(GroupKey {
                key: key.try_into().map_err(|_| Error::BadKeyData)?,
                index: info & 3,
                transmit: info & 4 != 0,
                rsc,
            }));
        }
        data = &rest[length..];
    }
    Ok(None)
}

/// Strict message-3 validation is opt-in; legacy key data keeps the original
/// scanning and padding behavior.
fn checked_group_key(
    data: &[u8],
    rsc: u64,
    expected_rsne: Option<&[u8]>,
) -> Result<Option<GroupKey>, Error> {
    let Some(expected) = expected_rsne else {
        return group_key(data, rsc);
    };
    let mut rest = data;
    let mut found = false;
    while let [id, length, tail @ ..] = rest {
        if *id == 0xdd && *length == 0 {
            break; // Padding.
        }
        let length = usize::from(*length);
        tail.get(..length).ok_or(Error::BadRsne)?;
        if *id == 48 {
            if found || &rest[..length + 2] != expected {
                return Err(Error::BadRsne);
            }
            found = true;
        }
        rest = &tail[length..];
    }
    if !found {
        return Err(Error::BadRsne);
    }
    group_key(data, rsc)
}

/// HMAC-SHA1 over the frame with its MIC field taken as zero.
fn mic(kck: &[u8; 16], frame: &[u8]) -> [u8; 20] {
    crypto::hmac_sha1(kck, &[&frame[..MIC_AT], &[0; 16], &frame[MIC_AT + 16..]])
}

fn write_reply(
    reply: &mut [u8],
    info: u16,
    counter: u64,
    nonce: &[u8; 32],
    data: &[u8],
    kck: &[u8; 16],
) -> Result<usize, Error> {
    let length = HEADER + data.len();
    let frame = reply.get_mut(..length).ok_or(Error::NoRoom)?;
    frame.fill(0);
    // EAPOL version 1, which all access points accept.
    frame[..2].copy_from_slice(&[1, KEY_PACKET]);
    frame[2..4].copy_from_slice(&((length - 4) as u16).to_be_bytes());
    frame[4] = RSN_DESCRIPTOR;
    frame[5..7].copy_from_slice(&(info | VERSION).to_be_bytes());
    frame[9..17].copy_from_slice(&counter.to_be_bytes());
    frame[17..49].copy_from_slice(nonce);
    frame[97..99].copy_from_slice(&(data.len() as u16).to_be_bytes());
    frame[HEADER..].copy_from_slice(data);
    let sum = mic(kck, frame);
    frame[MIC_AT..MIC_AT + 16].copy_from_slice(&sum[..16]);
    Ok(length)
}
