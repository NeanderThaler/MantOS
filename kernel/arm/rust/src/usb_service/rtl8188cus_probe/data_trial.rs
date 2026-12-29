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
    rx_reported: [bool; 2],
    dhcp_rx_reported: bool,
    broadcast_reported: [bool; 2],
    short_ip_reported: bool,
    rejected_reported: [bool; 2],
    bound: bool,
    #[cfg(rtl8188cus_http)]
    switch_at: Option<u64>,
    #[cfg(rtl8188cus_http)]
    pub(super) online: bool,
}

impl Trial {
    pub(super) fn start(ap: [u8; 6], own: [u8; 6], group: Option<(u8, u64)>, now: u64) -> Self {
        let mut dhcp = DhcpClient::new(own).with_unicast_replies();
        dhcp.set_link(true, now / 10);
        Self {
            dhcp,
            ap,
            group: group.map(|g| g.0),
            replay: [[0; 17], [group.map_or(0, |g| g.1); 17]],
            tx_pn: 0,
            rx_reported: [false; 2],
            dhcp_rx_reported: false,
            broadcast_reported: [false; 2],
            short_ip_reported: false,
            rejected_reported: [false; 2],
            bound: false,
            #[cfg(rtl8188cus_http)]
            switch_at: None,
            #[cfg(rtl8188cus_http)]
            online: false,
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
        let group = packet.frame[4] & 1 != 0;
        if !group && packet.frame[4..10] != own {
            return;
        }
        if !packet.descriptor.hardware_decrypted_ccmp() {
            let reported = &mut self.rejected_reported[usize::from(group)];
            if !*reported {
                report(format_args!(
                    "rtl8188cus protected frame not decrypted: group={} cipher={} swdec={}",
                    group,
                    packet.descriptor.security_type(),
                    packet.descriptor.software_decryption_required(),
                ));
                if group {
                    let header = match packet.frame[0] {
                        0x08 => Some(24),
                        0x88 if packet.frame[1] & 0x80 == 0 => Some(26),
                        _ => None,
                    };
                    let received = header
                        .and_then(|offset| packet.frame.get(offset + 2..offset + 4))
                        .filter(|iv| iv[0] == 0 && iv[1] & 0x3f == 0x20)
                        .map(|iv| iv[1] >> 6);
                    report(format_args!("rtl8188cus group key IDs installed={:?} received={received:?}", self.group));
                }
                *reported = true;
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
            #[cfg(rtl8188cus_http)]
            if self.online {
                crate::network::with_stack(|stack| stack.receive_frame(&ethernet[..length]));
            }
            let ether_type = u16::from_be_bytes([ethernet[12], ethernet[13]]);
            let reported = &mut self.rx_reported[usize::from(group)];
            if !*reported {
                report(format_args!(
                    "rtl8188cus hardware-decrypted protected data received: group={group} type={ether_type:04x} length={length}"
                ));
                *reported = true;
            }
            if ether_type == 0x0800 {
                let ip = &ethernet[14..length];
                if let Some(udp) = ipv4::parse(ip) {
                    if udp.destination_port == 49183 && udp.payload == b"MantOS Pi group RX check v1" {
                        let reported = &mut self.broadcast_reported[usize::from(group)];
                        if !*reported {
                            report(format_args!("rtl8188cus wired broadcast probe received: group={group}"));
                            *reported = true;
                        }
                        return;
                    }
                    if self.bound {
                        return;
                    }
                    if (udp.source_port, udp.destination_port) != (dhcp::SERVER_PORT, dhcp::CLIENT_PORT) {
                        return;
                    }
                    if !self.dhcp_rx_reported {
                        report(format_args!("rtl8188cus protected DHCP datagram received: group={group} length={}", udp.payload.len()));
                        self.dhcp_rx_reported = true;
                    }
                    let before = self.dhcp.state();
                    self.dhcp.receive(
                        udp.source_ip,
                        udp.source_port,
                        udp.destination_port,
                        udp.payload,
                        now / 10,
                    );
                    if before == dhcp::State::Discovering && self.dhcp.state() == dhcp::State::Requesting {
                        report(format_args!("rtl8188cus accepted protected DHCP offer: group={group}"));
                    }
                } else if ip.len() >= 20 && ip[0] >> 4 == 4 && !self.short_ip_reported {
                    let declared = usize::from(u16::from_be_bytes([ip[2], ip[3]]));
                    if declared > ip.len() {
                        report(format_args!("rtl8188cus decrypted IPv4 shorter than header: actual={} declared={declared}", ip.len()));
                        self.short_ip_reported = true;
                    }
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
            #[cfg(rtl8188cus_http)]
            {
                if !self.online && self.switch_at.is_some_and(|at| now >= at) {
                    use mantos_core::net::stack::{Config, NetworkConfig};
                    let lease = self.dhcp.config().ok_or(Error::Link)?;
                    crate::network::select_wifi(Some(NetworkConfig::fixed(Config {
                        mac: own, ip: lease.ip, netmask: lease.netmask, gateway: lease.gateway,
                    }).with_dns(lease.dns)));
                    self.online = true;
                }
                if self.online {
                    let mut ethernet = [0; MAX_FRAME];
                    if let Some(length) = crate::network::take_frame(&mut ethernet) {
                        self.transmit(host, device, own, &ethernet[..length])?;
                    }
                }
            }
            return Ok(());
        }
        self.dhcp.tick(now / 10);
        if self.dhcp.config().is_some_and(|config| config.ip != 0) {
            self.bound = true;
            report(format_args!("rtl8188cus Wi-Fi DHCP lease acquired"));
            #[cfg(rtl8188cus_http)]
            if let Some(lease) = self.dhcp.config() {
                let [a, b, c, d] = lease.ip.to_be_bytes();
                report(format_args!("rtl8188cus HTTP trial address={a}.{b}.{c}.{d}"));
                self.switch_at = Some(now + 2_000);
            }
            return Ok(());
        }
        if let Some(message) = self.dhcp.outbound() {
            // This trial stops at the first lease; it never sends unicast renewals.
            if message.destination_ip != dhcp::BROADCAST_IP {
                report(format_args!("rtl8188cus DHCP trial expected broadcast output"));
                return Err(Error::Buffer);
            }
            let mut eth = [0; MAX_FRAME];
            let source = Endpoint { mac: own, ip: message.source_ip, port: message.source_port };
            let destination = Endpoint {
                mac: [0xff; 6],
                ip: message.destination_ip,
                port: message.destination_port,
            };
            let length = frame::encode_udp(&mut eth, source, destination, self.tx_pn as u16, message.payload)
                .ok_or(Error::Buffer)?;
            self.transmit(host, device, own, &eth[..length])?;
            self.dhcp.sent();
            if self.tx_pn == 1 {
                report(format_args!("rtl8188cus protected DHCP traffic submitted"));
            }
        }
        Ok(())
    }

    fn transmit(&mut self, host: &mut impl Host, device: Device, own: [u8; 6], ethernet: &[u8]) -> Result<(), Error> {
            self.tx_pn += 1;
            let sequence = (self.tx_pn as u16 + 32) & 0x0fff;
            let mut frame = [0; MAX_FRAME + 26];
            let size = data::transmit(&mut frame, ethernet, own, self.ap, sequence, self.tx_pn)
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
            host.bulk_out(device, &bytes[..size])
    }
}
