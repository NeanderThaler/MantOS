use mantos_core::net::wpa::{self, Supplicant};
use mantos_core::runtime::Target;
use mantos_core::sha256::Hmac;
use rtl8188cus::firmware::Registers;
use rtl8188cus::{cam, join, tx};

use super::{report, Device, Error, Host, Port, Route};

const TRIAL_KEY: &[u8; 32] = include_bytes!(env!("RTL8188CUS_TRIAL_KEY"));
const KEY_PATH: &str = "/tmp/rtl8188cus-sealed-key";

pub(super) struct Handshake {
    supplicant: Supplicant<Nonce>,
    sequence: u16,
}

type Nonce = impl FnMut(&mut [u8]);

#[define_opaque(Nonce)]
fn nonce(mut bytes: [u8; 32]) -> Nonce {
    move |output: &mut [u8]| {
        output.copy_from_slice(&bytes);
        wpa::wipe(&mut bytes);
    }
}

pub(super) fn load_key() -> Result<Option<[u8; 32]>, Error> {
    let mut blob = [0; 65];
    let Some((len, removed)) = crate::process::Pi::files_at(KEY_PATH, |files| {
        files
            .read(KEY_PATH, &mut blob)
            .map(|len| (len, files.delete(KEY_PATH)))
    })
    .flatten() else {
        return Ok(None);
    };
    let mac = Hmac::new(TRIAL_KEY);
    let expected = mac.sign(&[b"MantOS RTL8188CUS tag v1", &blob[..32]]);
    let different = expected
        .iter()
        .zip(&blob[32..64])
        .fold(0, |d, (a, b)| d | (a ^ b));
    if len != 64 || !removed || different != 0 {
        return Err(Error::Transfer);
    }
    let mut pad = mac.sign(&[b"MantOS RTL8188CUS mask v1"]);
    for (byte, sealed) in pad.iter_mut().zip(blob) {
        *byte ^= sealed;
    }
    Ok(Some(pad))
}

impl Handshake {
    pub(super) fn new(mut key: [u8; 32], own: [u8; 6], ap: [u8; 6]) -> Result<Self, Error> {
        let result = crate::random::wifi_nonce()
            .and_then(|random| Supplicant::new(key, own, ap, &join::RSN, nonce(random)));
        wpa::wipe(&mut key);
        Ok(Self {
            supplicant: result.ok_or(Error::Transfer)?,
            sequence: 3,
        })
    }

    /// Send message 2 and, after verifying message 3, send message 4. This
    /// diagnostic installs receive keys but does not transmit protected data.
    pub(super) fn step(
        &mut self,
        host: &mut impl Host,
        device: Device,
        route: Route,
        own: [u8; 6],
        ap: [u8; 6],
        eapol: &[u8],
    ) -> Result<Option<Option<(u8, u64)>>, Error> {
        let mut reply = [0; wpa::MAX_REPLY];
        let mut result = match self.supplicant.receive(eapol, &mut reply) {
            Ok(result) => result,
            Err(error) => {
                report(format_args!("rtl8188cus WPA2 input rejected: {error:?}"));
                return Ok(None);
            }
        };
        let verified = result.pairwise.is_some();
        let group_receive = result.group.as_ref().map(|group| (group.index, group.rsc));
        let installed = if let Some(key) = &result.pairwise {
            let mut port = Port {
                host,
                route,
                address: device.address,
            };
            cam::clear(&mut port)
                .and_then(|()| cam::pairwise(&mut port, ap, key))
                .and_then(|()| {
                    if let Some(group) = &result.group {
                        cam::group(&mut port, ap, group.index, &group.key)?;
                    }
                    port.write(0x0618, &ap[..4])
                        .map_err(cam::Error::Transport)?;
                    port.write(0x061c, &ap[4..])
                        .map_err(cam::Error::Transport)?;
                    cam::enable_data(&mut port)
                })
        } else {
            Ok(())
        };
        if let Some(key) = &mut result.pairwise {
            wpa::wipe(key);
        }
        if let Some(group) = &mut result.group {
            wpa::wipe(&mut group.key);
        }
        if let Err(error) = installed {
            report(format_args!("rtl8188cus CCMP install failed: {error:?}"));
            clear_keys(host, route, device.address);
            return Err(Error::Transfer);
        }
        if verified {
            report(format_args!(
                "rtl8188cus CCMP receive keys programmed and verified"
            ));
        }
        let mut frame = [0; 32 + wpa::MAX_REPLY];
        let len = join::write_eapol(
            &mut frame,
            own,
            ap,
            self.sequence,
            &reply[..result.reply_length],
        )
        .ok_or(Error::Buffer)?;
        let mut packet = [0; 64 + wpa::MAX_REPLY];
        let params = tx::TxParams {
            kind: tx::TxKind::Eapol,
            rate: 0,
            sequence: self.sequence,
            rate_id: 6,
            mac_id: 0,
            group_address: false,
        };
        let len =
            tx::encode_packet(&frame[..len], params, &mut packet).map_err(|_| Error::Buffer)?;
        host.renew();
        if let Err(error) = host.bulk_out(device, &packet[..len]) {
            if verified {
                clear_keys(host, route, device.address);
            }
            return Err(error);
        }
        self.sequence = (self.sequence + 1) & 0x0fff;
        report(format_args!(
            "rtl8188cus WPA2 {}",
            if verified {
                "message 3 verified; message 4 submitted"
            } else {
                "message 2 submitted"
            }
        ));
        Ok(verified.then_some(group_receive))
    }
}

pub(super) fn clear_keys(host: &mut impl Host, route: Route, address: u8) {
    if let Err(error) = cam::clear(&mut Port {
        host,
        route,
        address,
    }) {
        report(format_args!("rtl8188cus CCMP clear failed: {error:?}"));
    }
}
