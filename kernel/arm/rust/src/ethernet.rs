//! Standalone, finite B+ Ethernet trial. No socket service or remote commands.
#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

// The trial has its own copy of the library's drivers and uses only a part.
#[cfg(target_arch = "arm")]
#[allow(dead_code)]
mod board;
mod boot_trace;
#[allow(dead_code)]
mod dwc;
mod enumerate;
#[cfg(any(test, feature = "ethernet-log"))]
#[cfg_attr(test, allow(dead_code))]
mod ethernet_log;
mod smsc95xx;
#[allow(dead_code)]
mod usb;
mod usb_descriptors;

use frame::Endpoint;
use mantos_core::net::{diagnostics, frame, ipv4};
use mantos_core::{Ethernet, EthernetError};
use usb::{Device, Error, Host};

struct UsbEthernet<'a, H> {
    host: &'a mut H,
    device: Device,
}

impl<H: Host> Ethernet for UsbEthernet<'_, H> {
    type Error = Error;

    fn receive(
        &mut self,
        buffer: &mut [u8],
    ) -> Result<Option<usize>, EthernetError<Self::Error>> {
        match smsc95xx::receive(self.host, self.device, buffer) {
            Ok(0) => Ok(None),
            Ok(length) => Ok(Some(length)),
            Err(error) => Err(EthernetError::Device(error)),
        }
    }

    fn transmit_frame(&mut self, frame: &[u8]) -> Result<(), EthernetError<Self::Error>> {
        smsc95xx::transmit(self.host, self.device, frame).map_err(EthernetError::Device)
    }
}

fn adapter_error(error: EthernetError<Error>) -> Error {
    match error {
        EthernetError::Device(error) => error,
        EthernetError::BufferTooSmall | EthernetError::InvalidCount => Error::Buffer,
        EthernetError::Timeout => Error::Timeout,
    }
}

trait ChallengePort {
    fn poll(&mut self, buffer: &mut [u8]) -> Result<usize, Error>;
    fn send(&mut self, frame: &[u8]) -> Result<(), Error>;
    fn sleep(&mut self, microseconds: u32) -> Result<(), Error>;
}

impl<H: Host> ChallengePort for UsbEthernet<'_, H> {
    fn poll(&mut self, buffer: &mut [u8]) -> Result<usize, Error> {
        match Ethernet::receive(self, buffer) {
            Ok(Some(length)) => Ok(length),
            Ok(None) => Ok(0),
            Err(error) => Err(adapter_error(error)),
        }
    }

    fn send(&mut self, frame: &[u8]) -> Result<(), Error> {
        self.transmit_frame(frame).map_err(adapter_error)
    }

    fn sleep(&mut self, microseconds: u32) -> Result<(), Error> {
        self.host.delay_us(microseconds)
    }
}

struct Trial {
    local: Endpoint,
    peer: Endpoint,
    run: u32,
}

impl Trial {
    fn from_config(mac: [u8; 6], config: &[u8; 18]) -> Self {
        Self {
            local: Endpoint {
                mac,
                ip: u32::from_be_bytes(config[0..4].try_into().unwrap()),
                port: 5001,
            },
            peer: Endpoint {
                mac: config[8..14].try_into().unwrap(),
                ip: u32::from_be_bytes(config[4..8].try_into().unwrap()),
                port: 5000,
            },
            run: u32::from_be_bytes(config[14..18].try_into().unwrap()),
        }
    }

    fn event(
        &self,
        host: &mut impl Host,
        device: Device,
        sequence: u32,
        elapsed_ms: u32,
        kind: u8,
        text: &str,
    ) -> Result<(), Error> {
        let mut packet = [0u8; diagnostics::MAX_PACKET_LEN];
        let packet_len = diagnostics::encode(
            &mut packet,
            self.run,
            sequence,
            elapsed_ms,
            kind,
            text,
        )
        .ok_or(Error::Buffer)?;
        let mut ethernet = [0u8; frame::UDP_PREFIX + diagnostics::MAX_PACKET_LEN];
        let frame_len = frame::encode_udp(
            &mut ethernet,
            self.local,
            self.peer,
            sequence as u16,
            &packet[..packet_len],
        )
        .ok_or(Error::Buffer)?;
        let mut adapter = UsbEthernet { host, device };
        adapter
            .transmit(&ethernet[..frame_len], frame_len)
            .map_err(adapter_error)
    }

    fn arp_reply(&self, frame: &[u8]) -> Option<[u8; 42]> {
        // Accept only a request from the configured on-link receiver.
        if frame.len() < 42
            || (frame[..6] != [0xff; 6] && frame[..6] != self.local.mac)
            || frame[6..12] != self.peer.mac
            || frame[12..22] != [8, 6, 0, 1, 8, 0, 6, 4, 0, 1]
            || frame[22..28] != self.peer.mac
            || frame[28..32] != self.peer.ip.to_be_bytes()
            || frame[38..42] != self.local.ip.to_be_bytes()
        {
            return None;
        }
        let mut reply = [0; 42];
        frame::encode_arp(
            &mut reply,
            self.local.mac,
            self.local.ip,
            self.peer.mac,
            self.peer.mac,
            self.peer.ip,
            2,
        );
        Some(reply)
    }

    fn challenge_token<'a>(
        frame: &'a [u8],
        local: Endpoint,
        peer: Endpoint,
        run: u32,
    ) -> Option<&'a [u8; 20]> {
        if frame.len() != 74
            || frame[..6] != local.mac
            || frame[6..12] != peer.mac
            || frame[12..14] != [0x08, 0x00]
            || frame[14] != 0x45
        {
            return None;
        }
        let datagram = ipv4::parse(&frame[14..])?;
        if datagram.source_ip != peer.ip
            || datagram.destination_ip != local.ip
            || datagram.source_port != peer.port
            || datagram.destination_port != local.port
            || frame[40..42] == [0, 0]
            || datagram.payload.len() != 32
            || &datagram.payload[..8] != b"MTCH0001"
            || datagram.payload[8..12] != run.to_be_bytes()
        {
            return None;
        }
        datagram.payload[12..].try_into().ok()
    }

    fn send_ack(
        &self,
        port: &mut impl ChallengePort,
        token: &[u8; 20],
    ) -> Result<(), Error> {
        let mut payload = [0; 32];
        payload[..8].copy_from_slice(b"MTACK001");
        payload[8..12].copy_from_slice(&self.run.to_be_bytes());
        payload[12..].copy_from_slice(token);
        let mut frame = [0; frame::UDP_PREFIX + 32];
        let length = frame::encode_udp(&mut frame, self.local, self.peer, 6, &payload)
            .ok_or(Error::Buffer)?;
        port.send(&frame[..length])
    }

    fn exchange(
        &self,
        port: &mut impl ChallengePort,
        rx: &mut [u8],
        elapsed: &mut impl FnMut() -> u32,
    ) -> Result<(), Error> {
        let start = elapsed();
        for poll in 0..160 {
            if elapsed().wrapping_sub(start) >= 1500 {
                return Ok(());
            }
            let received = port.poll(rx);
            let received_at = elapsed();
            match received {
                Ok(0) => {}
                Ok(length) if received_at.wrapping_sub(start) < 1500 => {
                    if let Some(reply) = self.arp_reply(&rx[..length]) {
                        port.send(&reply)?;
                    } else if let Some(token) = Trial::challenge_token(
                        &rx[..length],
                        self.local,
                        self.peer,
                        self.run,
                    ) {
                        return self.send_ack(port, token);
                    }
                }
                Ok(_) => {}
                Err(error) => return Err(error),
            }
            if poll == 159 {
                return Ok(());
            }
            let elapsed_ms = received_at.wrapping_sub(start);
            if elapsed_ms >= 1500 {
                return Ok(());
            }
            port.sleep(((1500 - elapsed_ms) * 1000).min(10_000))?;
        }
        Ok(())
    }

    #[cfg(target_arch = "arm")]
    fn run(
        &self,
        host: &mut impl Host,
        device: Device,
        elapsed: impl Fn() -> u32,
    ) -> Result<(), Error> {
        // Give the switch time to forward after the PHY renegotiates.
        let labels = diagnostics::Labels {
            boot: "MantOS ARMv6 ethernet-v1",
            link_up: "LAN9514 link up",
            alive: "alive",
        };
        host.delay_us(800_000)?;
        let mut rx = [0; 1518];
        for sequence in 0..=5 {
            if sequence >= 2 {
                host.delay_us(300_000)?;
            }
            let event = diagnostics::trial_event(sequence, labels).unwrap();
            self.event(host, device, sequence, elapsed(), event.kind, event.text)?;
            if (2..=4).contains(&sequence) {
                let mut adapter = UsbEthernet { host, device };
                let count = match adapter.receive(&mut rx) {
                    Ok(Some(length)) => length,
                    Ok(None) => 0,
                    Err(error) => return Err(adapter_error(error)),
                };
                if let Some(reply) = self.arp_reply(&rx[..count]) {
                    adapter.transmit_frame(&reply).map_err(adapter_error)?;
                }
            }
        }
        let mut adapter = UsbEthernet { host, device };
        let mut elapsed = elapsed;
        self.exchange(&mut adapter, &mut rx, &mut elapsed)
    }
}

#[cfg(target_arch = "arm")]
mod firmware {
    use super::*;
    use boot_trace::Trace;
    use core::ptr::{addr_of_mut, write_volatile};
    #[cfg(feature = "ethernet-log")]
    use ethernet_log::{Journal, Text};

    /// Reported when the SD log cannot be opened; follows the trial stages.
    #[cfg(feature = "ethernet-log")]
    const LOG_UNUSABLE: u8 = 7;

    #[cfg(feature = "ethernet-log")]
    extern "C" {
        static __stack_top: u8;
    }

    #[no_mangle]
    pub static mut MANTOS_DTB: usize = 0;
    #[no_mangle]
    pub static mut ETHERNET_RESULT: u32 = 0;

    /// The RAM trace, plus the SD log when it is compiled in.
    struct Recorder {
        trace: Trace<'static>,
        start: u32,
        #[cfg(feature = "ethernet-log")]
        journal: Journal,
    }

    impl Recorder {
        fn checkpoint<T>(
            &mut self,
            stage: u8,
            result: Result<T, Error>,
            detail: impl FnOnce(&T) -> u32,
        ) -> Result<T, (u8, Error)> {
            let elapsed = board::now().wrapping_sub(self.start);
            let value = result.as_ref().map_or(0, detail);
            if !self.trace.record(stage, result.as_ref().err().copied(), elapsed, value) {
                return Err((stage, Error::Buffer));
            }
            result.map_err(|error| (stage, error))
        }

        #[cfg(feature = "ethernet-log")]
        fn save<T>(&mut self, stage: u8, result: &Result<T, Error>, text: &Text) {
            let elapsed = board::now().wrapping_sub(self.start);
            self.journal
                .record(stage, result.as_ref().err().copied(), elapsed, text);
        }
    }

    unsafe fn device_transfer(
        recorder: &mut Recorder,
        config: &[u8; 18],
    ) -> Result<(), (u8, Error)> {
        let power = board::power_and_mac(|_label, _error, _mailbox| {
            #[cfg(feature = "ethernet-log")]
            {
                let mut text = Text::new(_label);
                text.values(&[
                    ("sent", _mailbox.sent),
                    ("reply", _mailbox.reply),
                    ("replies", _mailbox.replies),
                    ("status", _mailbox.status),
                    ("code", _mailbox.code),
                    ("tag", _mailbox.tag),
                    ("us", _mailbox.elapsed),
                ]);
                recorder.save(2, &_error.map_or(Ok(()), Err), &text);
            }
        });
        let mac = recorder.checkpoint(2, power, |_| 0)?;
        let trial = Trial::from_config(mac, config);

        // The linker script and the board check reserve this low-RAM window.
        const DMA_END: usize = if cfg!(feature = "ethernet-log") { 0x40000 } else { 0x18000 };
        static mut DMA: dwc::Bounce = dwc::Bounce::new();
        let buffer = addr_of_mut!(DMA);
        let host = if (0x8000..=DMA_END - size_of::<dwc::Bounce>()).contains(&(buffer as usize)) {
            dwc::Dwc::init(buffer, None).and_then(dwc::Dwc::require_high_speed)
        } else {
            Err(Error::Buffer)
        };
        #[cfg(feature = "ethernet-log")]
        {
            let mut text = Text::new("USB host");
            text.values(&dwc::registers());
            recorder.save(3, &host, &text);
        }
        let mut host = recorder.checkpoint(3, host, |_| 0)?;

        let device = enumerate::ethernet_and_hub(&mut host).map(|(device, _)| device);
        let device_word =
            |d: &Device| u32::from_le_bytes([d.address, d.bulk_in, d.bulk_out, 0]);
        #[cfg(feature = "ethernet-log")]
        {
            let mut text = Text::new("enumerate");
            text.values(&[
                ("dev", device.as_ref().map_or(0, device_word)),
                ("port", dwc::registers()[7].1),
            ]);
            text.activity(&host.activity);
            recorder.save(4, &device, &text);
        }
        let device = recorder.checkpoint(4, device, device_word)?;

        let nic = smsc95xx::init(&mut host, device, mac);
        #[cfg(feature = "ethernet-log")]
        recorder.save(5, &nic, &nic_text("NIC setup", &mut host, device));
        recorder.checkpoint(5, nic, |_| 0)?;

        let start = recorder.start;
        let result = trial.run(&mut host, device, || {
            board::now().wrapping_sub(start) / 1000
        });
        #[cfg(feature = "ethernet-log")]
        recorder.save(6, &result, &nic_text("frames", &mut host, device));
        recorder.checkpoint(6, result, |_| 6)
    }

    /// The totals come first and predate the register reads that follow them.
    #[cfg(feature = "ethernet-log")]
    fn nic_text(title: &str, host: &mut dwc::Dwc, device: Device) -> Text {
        let mut text = Text::new(title);
        text.activity(&host.activity);
        match smsc95xx::snapshot(host, device) {
            Ok(values) => text.values(&values),
            Err(error) => text.values(&[("unreadable", error as u32)]),
        }
        text
    }

    unsafe fn start(dtb: usize) -> Result<(), (u8, Error)> {
        let config = include_bytes!(env!("MANTOS_ETH_CONFIG"));
        let run_id = u32::from_be_bytes(config[14..18].try_into().unwrap());
        #[cfg(feature = "ethernet-log")]
        let image_end = core::ptr::addr_of!(__stack_top) as u64;
        // No evidence, no trial: stop before USB if the log is not usable.
        #[cfg(feature = "ethernet-log")]
        let journal =
            Journal::open(dtb, image_end).ok_or((LOG_UNUSABLE, Error::Unsupported))?;
        // Single boot CPU, IRQ/FIQ masked, BSS cleared by the entry stub.
        let mut recorder = Recorder {
            trace: Trace::new(run_id),
            start: board::now(),
            #[cfg(feature = "ethernet-log")]
            journal,
        };
        recorder.checkpoint(0, Ok(()), |_| dtb as u32)?;
        #[cfg(not(feature = "ethernet-log"))]
        let tree = board::check_tree(dtb);
        #[cfg(feature = "ethernet-log")]
        let tree = board::check_tree_with_image_end(dtb, image_end);
        #[cfg(feature = "ethernet-log")]
        {
            let mut text = Text::new("Ethernet trial start");
            text.values(&[("dtb", dtb as u32)]);
            recorder.save(1, &tree, &text);
        }
        let initialization = recorder.checkpoint(1, tree, |_| 0)?;
        let result = initialization.run(|stage, _| match stage {
            mantos_core::boot::InitStage::DeviceTransfer => device_transfer(&mut recorder, config),
            // The entry stub armed the watchdog and left IRQ/FIQ masked.
            _ => Ok(()),
        });
        match result {
            Ok(_) => Ok(()),
            Err(mantos_core::boot::InitializationError::Stage { error, .. }) => Err(error),
            Err(mantos_core::boot::InitializationError::Boot(_)) => Err((1, Error::Unsupported)),
        }
    }

    #[no_mangle]
    pub extern "C" fn mantos_arm_entry(dtb: usize) -> ! {
        unsafe {
            write_volatile(addr_of_mut!(MANTOS_DTB), dtb);
            #[cfg(feature = "ethernet-log")]
            let report = mantos_arm_smoke::native_card::Report::start();
            let (result, stage) = match start(dtb) {
                Ok(()) => (1, 0),
                Err((stage, error)) => (0x100 + error as u32, stage),
            };
            write_volatile(addr_of_mut!(ETHERNET_RESULT), result);
            board::drain();
            #[cfg(feature = "ethernet-log")]
            report.finish(stage.into());
            #[cfg(not(feature = "ethernet-log"))]
            board::signal(stage);
        }
        #[cfg(not(feature = "ethernet-log"))]
        loop {}
    }

    #[panic_handler]
    fn panic(_: &core::panic::PanicInfo) -> ! {
        loop {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_fits_one_maximum_datagram_and_rejects_oversize() {
        struct Capture(Vec<u8>);
        impl Host for Capture {
            fn bulk_out(&mut self, _: Device, data: &[u8]) -> Result<(), Error> {
                self.0.extend_from_slice(data);
                Ok(())
            }
            fn bulk_in(&mut self, _: Device, _: &mut [u8]) -> Result<usize, Error> {
                unreachable!()
            }
            fn control(&mut self, _: u8, _: usb::Setup, _: &mut [u8]) -> Result<usize, Error> {
                unreachable!()
            }
            fn delay_us(&mut self, _: u32) -> Result<(), Error> {
                unreachable!()
            }
        }
        let mut host = Capture(Vec::new());
        let device = Device {
            address: 2,
            bulk_in: 1,
            bulk_out: 2,
        };
        let trial = Trial::from_config(
            [2, 0, 0, 0, 0, 1],
            &[192, 0, 2, 1, 192, 0, 2, 2, 2, 0, 0, 0, 0, 2, 1, 2, 3, 4],
        );
        trial
            .event(&mut host, device, 3, 500, 2, &"x".repeat(492))
            .unwrap();
        let payload = &host.0[8 + frame::UDP_PREFIX..];
        assert_eq!(payload.len(), 512);
        assert_eq!(
            &payload[..20],
            b"MANT\x01\x02\x01\xec\x01\x02\x03\x04\0\0\0\x03\0\0\x01\xf4"
        );
        host.0.clear();
        assert_eq!(
            trial.event(&mut host, device, 4, 501, 2, &"x".repeat(493)),
            Err(Error::Buffer)
        );
        assert!(host.0.is_empty());
    }

    #[test]
    fn usb_adapter_uses_bounded_trait_operations() {
        struct AdapterHost {
            received: usize,
        }
        impl Host for AdapterHost {
            fn bulk_out(&mut self, _: Device, data: &[u8]) -> Result<(), Error> {
                assert_eq!(data.len(), 50);
                Ok(())
            }
            fn bulk_in(&mut self, _: Device, _: &mut [u8]) -> Result<usize, Error> {
                self.received += 1;
                Ok(0)
            }
            fn control(&mut self, _: u8, _: usb::Setup, _: &mut [u8]) -> Result<usize, Error> {
                unreachable!()
            }
            fn delay_us(&mut self, _: u32) -> Result<(), Error> {
                unreachable!()
            }
        }
        let mut host = AdapterHost { received: 0 };
        let device = Device { address: 2, bulk_in: 1, bulk_out: 2 };
        let mut adapter = UsbEthernet { host: &mut host, device };
        assert_eq!(adapter.receive(&mut [0; 64]), Ok(None));
        assert_eq!(
            adapter.transmit(&[0; 42], 43),
            Err(EthernetError::BufferTooSmall)
        );
        assert_eq!(
            adapter.transmit(&[0; 13], 13),
            Err(EthernetError::Device(Error::Buffer))
        );
        drop(adapter);
        assert_eq!(host.received, 1);
    }

    fn trial() -> Trial {
        Trial::from_config(
            [2, 0, 0, 0, 0, 1],
            &[192, 0, 2, 1, 192, 0, 2, 2, 2, 0, 0, 0, 0, 2, 1, 2, 3, 4],
        )
    }

    fn challenge_with(
        source: Endpoint,
        destination: Endpoint,
        magic: &[u8; 8],
        run: u32,
    ) -> Vec<u8> {
        let mut payload = [0; 32];
        payload[..8].copy_from_slice(magic);
        payload[8..12].copy_from_slice(&run.to_be_bytes());
        payload[12..].copy_from_slice(&[7; 20]);
        let mut frame = vec![0; frame::UDP_PREFIX + payload.len()];
        let length = frame::encode_udp(&mut frame, source, destination, 5, &payload).unwrap();
        frame.truncate(length);
        frame
    }

    fn challenge(trial: &Trial) -> Vec<u8> {
        challenge_with(trial.peer, trial.local, b"MTCH0001", trial.run)
    }

    #[derive(Default)]
    struct FakePort {
        incoming: std::collections::VecDeque<Result<Vec<u8>, Error>>,
        polls: usize,
        sent: Vec<Vec<u8>>,
        delays: Vec<u32>,
        elapsed: u32,
    }

    impl ChallengePort for FakePort {
        fn poll(&mut self, buffer: &mut [u8]) -> Result<usize, Error> {
            self.polls += 1;
            let Some(frame) = self.incoming.pop_front() else {
                return Ok(0);
            };
            let frame = frame?;
            buffer[..frame.len()].copy_from_slice(&frame);
            Ok(frame.len())
        }

        fn send(&mut self, frame: &[u8]) -> Result<(), Error> {
            self.sent.push(frame.to_vec());
            Ok(())
        }

        fn sleep(&mut self, microseconds: u32) -> Result<(), Error> {
            self.delays.push(microseconds);
            self.elapsed = self.elapsed.wrapping_add(microseconds);
            Ok(())
        }
    }

    #[test]
    fn valid_challenge_gets_exactly_one_acknowledgement() {
        let trial = trial();
        let mut port = FakePort {
            incoming: [Ok(challenge(&trial)), Ok(challenge(&trial))].into(),
            ..FakePort::default()
        };
        let now = 0;
        trial.exchange(&mut port, &mut [0; 1518], &mut || now).unwrap();
        assert_eq!(port.sent.len(), 1);
        assert_eq!(port.delays.len(), 0);
        let response = &port.sent[0];
        assert_eq!(&response[..6], &trial.peer.mac);
        assert_eq!(&response[6..12], &trial.local.mac);
        assert_eq!(&response[18..20], &6u16.to_be_bytes());
        let datagram = ipv4::parse(&response[14..]).unwrap();
        assert_eq!(datagram.payload.len(), 32);
        assert_eq!(datagram.source_ip, trial.local.ip);
        assert_eq!(datagram.destination_ip, trial.peer.ip);
        assert_eq!(datagram.source_port, trial.local.port);
        assert_eq!(datagram.destination_port, trial.peer.port);
        assert_eq!(&response[42..50], b"MTACK001");
        assert_eq!(&response[50..54], &trial.run.to_be_bytes());
        assert_eq!(&response[54..74], &[7; 20]);
        assert!(ipv4::parse(&response[14..]).is_some());
        assert_ne!(response[40..42], [0, 0]);
        assert_ne!(&response[42..50], b"MTCH0001");
    }

    #[test]
    fn malformed_stale_wrong_endpoint_and_bad_checksum_frames_are_ignored() {
        let trial = trial();
        let now = 0;
        let valid = challenge(&trial);
        let mut cases = vec![valid[..73].to_vec(), vec![0; 74]];
        for (offset, value) in [(0, 3), (6, 3), (12, 6), (14, 0x46), (20, 0x20)] {
            let mut frame = valid.clone();
            frame[offset] = value;
            cases.push(frame);
        }
        let mut wrong_mac = valid.clone();
        wrong_mac[0] ^= 1;
        cases.push(wrong_mac);
        let mut wrong_source_mac = valid.clone();
        wrong_source_mac[6] ^= 1;
        cases.push(wrong_source_mac);
        let wrong_source = Endpoint { ip: trial.local.ip, ..trial.peer };
        cases.push(challenge_with(wrong_source, trial.local, b"MTCH0001", trial.run));
        let wrong_port = Endpoint { port: 5002, ..trial.peer };
        cases.push(challenge_with(wrong_port, trial.local, b"MTCH0001", trial.run));
        let wrong_destination = Endpoint { ip: trial.peer.ip, ..trial.local };
        cases.push(challenge_with(trial.peer, wrong_destination, b"MTCH0001", trial.run));
        let wrong_destination_port = Endpoint { port: 5002, ..trial.local };
        cases.push(challenge_with(
            trial.peer,
            wrong_destination_port,
            b"MTCH0001",
            trial.run,
        ));
        cases.push(challenge_with(trial.peer, trial.local, b"MTCH0001", trial.run + 1));
        cases.push(challenge_with(trial.peer, trial.local, b"MTCH0002", trial.run));
        let mut no_checksum = valid.clone();
        no_checksum[40..42].fill(0);
        cases.push(no_checksum);
        let mut bad_checksum = valid;
        bad_checksum[40] ^= 1;
        cases.push(bad_checksum);

        let mut port = FakePort {
            incoming: cases.into_iter().map(Ok).collect(),
            ..FakePort::default()
        };
        trial.exchange(&mut port, &mut [0; 1518], &mut || now).unwrap();
        assert!(port.sent.is_empty());
        assert_eq!(port.delays.len(), 159);
        assert!(port.delays.iter().all(|&delay| delay == 10_000));
    }

    #[test]
    fn exchange_preserves_arp_and_propagates_driver_failures() {
        let trial = trial();
        let now = 0;
        let mut request = [0; 42];
        frame::encode_arp(
            &mut request,
            trial.peer.mac,
            trial.peer.ip,
            trial.local.mac,
            [0; 6],
            trial.local.ip,
            1,
        );
        let mut port = FakePort {
            incoming: [Ok(request.to_vec()), Err(Error::Stall)].into(),
            ..FakePort::default()
        };
        assert_eq!(
            trial.exchange(&mut port, &mut [0; 1518], &mut || now),
            Err(Error::Stall)
        );
        assert_eq!(port.sent.len(), 1);
        assert_eq!(port.sent[0].len(), 42);
        assert_eq!(&port.sent[0][20..22], &[0, 2]);
        assert_eq!(port.delays.len(), 1);
    }

    #[test]
    fn missing_challenge_has_a_finite_poll_and_time_budget() {
        let trial = trial();
        let mut port = FakePort::default();
        let now = 0;
        trial.exchange(&mut port, &mut [0; 1518], &mut || now).unwrap();
        assert_eq!(port.polls, 160);
        assert_eq!(port.delays.len(), 159);
        assert_eq!(port.elapsed, 1_590_000);
        assert!(port.sent.is_empty());

        let mut port = FakePort::default();
        let mut ticks = 0;
        trial.exchange(&mut port, &mut [0; 1518], &mut || {
            ticks += 1;
            ticks * 500
        }).unwrap();
        assert_eq!(ticks, 4);
        assert_eq!(port.delays, [10_000]);
    }

    #[test]
    fn only_answer_matching_arp_requests() {
        let trial = Trial::from_config(
            [2, 0, 0, 0, 0, 1],
            &[192, 0, 2, 1, 192, 0, 2, 2, 2, 0, 0, 0, 0, 2, 1, 2, 3, 4],
        );
        let mut request = [0; 42];
        frame::encode_arp(
            &mut request,
            trial.peer.mac,
            trial.peer.ip,
            [255; 6],
            [0; 6],
            trial.local.ip,
            1,
        );
        let reply = trial.arp_reply(&request).unwrap();
        assert_eq!(&reply[..6], &trial.peer.mac);
        assert_eq!(&reply[20..22], &[0, 2]);
        assert_eq!(&reply[28..32], &trial.local.ip.to_be_bytes());
        assert_eq!(&reply[38..], &trial.peer.ip.to_be_bytes());
        assert!(trial.arp_reply(&request[..41]).is_none());
        for byte in [0, 6, 12, 21, 22, 28, 41] {
            let mut bad = request;
            bad[byte] ^= 1;
            assert!(trial.arp_reply(&bad).is_none());
        }
    }
}
