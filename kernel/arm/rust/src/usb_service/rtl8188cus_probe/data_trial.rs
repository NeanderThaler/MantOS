use mantos_core::net::{
    dhcp::{self, DhcpClient},
    frame::{self, Endpoint},
    ipv4,
    stack::MAX_FRAME,
};
use rtl8188cus::{
    data,
    rx::RxPacket,
    tx::{self, TxKind, TxParams},
};

use super::{report, Device, Error, Host};

pub(super) struct Trial {
    dhcp: DhcpClient,
    ap: [u8; 6],
    group: Option<u8>,
    replay: [[u64; 17]; 2],
    tx_pn: u64,
    rx_reported: bool,
    rejected_reported: bool,
    bound: bool,
}

impl Trial {
    pub(super) fn start(ap: [u8; 6], own: [u8; 6], group: Option<(u8, u64)>, now: u64) -> Self {
        let mut dhcp = DhcpClient::new(own);
        dhcp.set_link(true, now / 10);
        Self {
            dhcp,
            ap,
            group: group.map(|g| g.0),
            replay: [[0; 17], [group.map_or(0, |g| g.1); 17]],
            tx_pn: 0,
            rx_reported: false,
            rejected_reported: false,
            bound: false,
        }
    }

    pub(super) fn receive(&mut self, own: [u8; 6], packet: &RxPacket<'_>, now: u64) {
        if packet.has_frame_error() {
            return;
        }
        let protected_from_ap = packet.frame.len() >= 24
            && packet.frame[0] & 0x0c == 0x08
            && packet.frame[1] & 0x43 == 0x42
            && packet.frame[10..16] == self.ap;
        if !protected_from_ap {
            return;
        }
        if !packet.descriptor.hardware_decrypted_ccmp() {
            if !self.rejected_reported {
                report(format_args!(
                    "rtl8188cus protected frame not decrypted: group={} cipher={} swdec={}",
                    packet.frame[4] & 1 != 0,
                    packet.descriptor.security_type(),
                    packet.descriptor.software_decryption_required(),
                ));
                self.rejected_reported = true;
            }
            return;
        }
        let mut ethernet = [0; MAX_FRAME];
        if let Some(length) = data::receive(
            &mut ethernet,
            packet.frame,
            own,
            self.ap,
            self.group,
            &mut self.replay,
        ) {
            if !self.rx_reported {
                report(format_args!(
                    "rtl8188cus hardware-decrypted protected data received"
                ));
                self.rx_reported = true;
            }
            if !self.bound && length >= 14 && ethernet[12..14] == [0x08, 0x00] {
                if let Some(udp) = ipv4::parse(&ethernet[14..length]) {
                    self.dhcp.receive(
                        udp.source_ip,
                        udp.source_port,
                        udp.destination_port,
                        udp.payload,
                        now / 10,
                    );
                }
            }
        }
    }

    pub(super) fn poll(
        &mut self,
        host: &mut impl Host,
        device: Device,
        own: [u8; 6],
        now: u64,
    ) -> Result<(), Error> {
        if self.bound {
            return Ok(());
        }
        self.dhcp.tick(now / 10);
        if self.dhcp.config().is_some_and(|config| config.ip != 0) {
            self.bound = true;
            report(format_args!("rtl8188cus Wi-Fi DHCP lease acquired"));
            return Ok(());
        }
        if let Some(message) = self.dhcp.outbound() {
            // This trial stops at the first lease; it never sends unicast renewals.
            if message.destination_ip != dhcp::BROADCAST_IP {
                report(format_args!("rtl8188cus DHCP trial expected broadcast output"));
                return Err(Error::Buffer);
            }
            self.tx_pn += 1;
            let sequence = (self.tx_pn as u16 + 32) & 0x0fff;
            let mut eth = [0; MAX_FRAME];
            let source = Endpoint { mac: own, ip: message.source_ip, port: message.source_port };
            let destination = Endpoint {
                mac: [0xff; 6],
                ip: message.destination_ip,
                port: message.destination_port,
            };
            let length = frame::encode_udp(&mut eth, source, destination, sequence, message.payload)
                .ok_or(Error::Buffer)?;
            let mut frame = [0; MAX_FRAME + 26];
            let size = data::transmit(&mut frame, &eth[..length], own, self.ap, sequence, self.tx_pn)
                .ok_or(Error::Buffer)?;
            let mut bytes = [0; MAX_FRAME + 58];
            let size = tx::encode_packet(
                &frame[..size],
                TxParams {
                    kind: TxKind::Ccmp,
                    rate: 0,
                    sequence,
                    rate_id: 6,
                    mac_id: 0,
                    group_address: false,
                },
                &mut bytes,
            )
            .map_err(|_| Error::Buffer)?;
            host.renew();
            host.bulk_out(device, &bytes[..size])?;
            self.dhcp.sent();
            if self.tx_pn == 1 {
                report(format_args!("rtl8188cus protected DHCP traffic submitted"));
            }
        }
        Ok(())
    }
}
