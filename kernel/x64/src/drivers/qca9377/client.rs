//! Synchronous QCA9377 HTC client.
//!
//! The USB pipe mapping follows ath10k's USB HIF: control and WMI use
//! `0x01`/`0x82`, while HTT data uses `0x02`/`0x82`. Transfers are synchronous;
//! a bus implementation must provide the corresponding timeout and error mapping.

use super::htc::{
    self, ConnectResponse, ProtocolError, Ready, RxFrame, FLAG_NEED_CREDIT_UPDATE,
    MSG_CONNECT_SERVICE_RESPONSE, MSG_READY, SERVICE_HTT_DATA, SERVICE_WMI_CONTROL,
};
use super::htt;
use super::transport::Transport;

pub const USB_CTRL_OUT: u8 = 0x01;
pub const USB_DATA_LP_OUT: u8 = 0x02;
pub const USB_DATA_IN: u8 = 0x82;

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Transport(E),
    ShortWrite { expected: usize, actual: usize },
    Protocol(ProtocolError),
    HtProtocol(htt::Error),
    ServiceRejected(u8),
    NotConnected,
    NoCredits,
    UnexpectedEndpoint,
    TooManyMessages,
}

impl<E> From<ProtocolError> for Error<E> {
    fn from(error: ProtocolError) -> Self {
        Self::Protocol(error)
    }
}

impl<E> From<htt::Error> for Error<E> {
    fn from(error: htt::Error) -> Self {
        Self::HtProtocol(error)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RxInfo {
    pub actual: usize,
    pub endpoint: u8,
    pub flags: u8,
    pub payload_len: u16,
    pub trailer_len: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Service {
    Wmi,
    Htt,
    Other(u8),
}

#[derive(Clone, Copy, Debug)]
pub struct Received<'a> {
    pub service: Service,
    pub payload: &'a [u8],
}

pub struct Client<'a, T: Transport> {
    transport: &'a mut T,
    sequences: [u8; 9],
    credits: [u16; 9],
    ready: Option<Ready>,
    wmi_endpoint: Option<u8>,
    htt_endpoint: Option<u8>,
    last_rx: RxInfo,
}

impl<'a, T: Transport> Client<'a, T> {
    pub fn new(transport: &'a mut T) -> Self {
        Self {
            transport,
            sequences: [0; 9],
            credits: [0; 9],
            ready: None,
            wmi_endpoint: None,
            htt_endpoint: None,
            last_rx: RxInfo::default(),
        }
    }

    pub fn ready(&self) -> Option<Ready> {
        self.ready
    }

    pub fn last_rx(&self) -> RxInfo {
        self.last_rx
    }

    fn send_frame(
        &mut self,
        usb_endpoint: u8,
        htc_endpoint: u8,
        flags: u8,
        payload: &[u8],
        frame: &mut [u8],
    ) -> Result<usize, Error<T::Error>> {
        let length = htc::encode_tx_frame(
            frame,
            htc_endpoint,
            self.sequences[usize::from(htc_endpoint)],
            flags,
            payload,
        )?;
        self.sequences[usize::from(htc_endpoint)] =
            self.sequences[usize::from(htc_endpoint)].wrapping_add(1);
        let actual = self
            .transport
            .bulk_out(usb_endpoint, &frame[..length])
            .map_err(Error::Transport)?;
        if actual == length {
            Ok(length)
        } else {
            Err(Error::ShortWrite {
                expected: length,
                actual,
            })
        }
    }

    fn receive_frame<'b>(
        &mut self,
        usb_endpoint: u8,
        frame: &'b mut [u8],
    ) -> Result<RxFrame<'b>, Error<T::Error>> {
        let actual = self
            .transport
            .bulk_in(usb_endpoint, frame)
            .map_err(Error::Transport)?;
        if actual > frame.len() {
            return Err(ProtocolError::LengthMismatch.into());
        }
        self.take_credits(&frame[..actual])
    }

    fn take_credits<'b>(&mut self, frame: &'b [u8]) -> Result<RxFrame<'b>, Error<T::Error>> {
        let received = htc::decode_rx_frame(frame)?;
        self.last_rx = RxInfo {
            actual: frame.len(),
            endpoint: received.endpoint,
            flags: received.flags,
            payload_len: u16::try_from(received.payload.len() + received.trailer.len())
                .unwrap_or(u16::MAX),
            trailer_len: received.trailer.len().min(u8::MAX as usize) as u8,
        };
        for record in htc::Records::new(received.trailer) {
            let record = record?;
            if record.id == htc::RECORD_CREDITS {
                for (endpoint, credits) in htc::CreditReports::new(record)? {
                    if let Some(slot) = self.credits.get_mut(usize::from(endpoint)) {
                        *slot = slot.saturating_add(u16::from(credits));
                    }
                }
            }
        }
        Ok(received)
    }

    pub fn wait_ready(&mut self, frame: &mut [u8]) -> Result<Ready, Error<T::Error>> {
        for _ in 0..16 {
            let received = self.receive_frame(USB_DATA_IN, frame)?;
            if received.payload.is_empty() {
                continue;
            }
            if received.payload.len() < 2 {
                return Err(ProtocolError::TruncatedControl.into());
            }
            if u16::from_le_bytes([received.payload[0], received.payload[1]]) == MSG_READY {
                let ready = htc::parse_ready(received.payload)?;
                self.ready = Some(ready);
                return Ok(ready);
            }
        }
        Err(Error::TooManyMessages)
    }

    pub fn connect_service(
        &mut self,
        service: u16,
        frame: &mut [u8],
    ) -> Result<ConnectResponse, Error<T::Error>> {
        let mut request = [0; 8];
        let allocation = if service == SERVICE_WMI_CONTROL {
            self.ready.ok_or(Error::NotConnected)?.credit_count.min(255)
        } else {
            0
        };
        let flags = (allocation << 8)
            | if service == SERVICE_WMI_CONTROL {
                0
            } else {
                1 << 3
            };
        htc::encode_connect_service(service, flags, &mut request);
        self.send_frame(USB_CTRL_OUT, 0, 0, &request, frame)?;
        for _ in 0..16 {
            let received = self.receive_frame(USB_DATA_IN, frame)?;
            if received.payload.len() < 2 {
                continue;
            }
            let id = u16::from_le_bytes([received.payload[0], received.payload[1]]);
            if id != MSG_CONNECT_SERVICE_RESPONSE {
                continue;
            }
            let response = htc::parse_connect_response(received.payload)?;
            if response.service_id != service {
                continue;
            }
            if response.status != 0 {
                return Err(Error::ServiceRejected(response.status));
            }
            match service {
                SERVICE_WMI_CONTROL => {
                    self.wmi_endpoint = Some(response.endpoint);
                    self.credits[usize::from(response.endpoint)] = allocation;
                }
                SERVICE_HTT_DATA => self.htt_endpoint = Some(response.endpoint),
                _ => {}
            }
            return Ok(response);
        }
        Err(Error::TooManyMessages)
    }

    pub fn setup_complete(&mut self, frame: &mut [u8]) -> Result<(), Error<T::Error>> {
        let mut message = [0; 12];
        htc::encode_setup_complete_extended(0, 0, &mut message);
        self.send_frame(USB_CTRL_OUT, 0, 0, &message, frame)?;
        Ok(())
    }

    pub fn send_wmi(&mut self, payload: &[u8], frame: &mut [u8]) -> Result<(), Error<T::Error>> {
        let endpoint = self.wmi_endpoint.ok_or(Error::NotConnected)?;
        let ready = self.ready.ok_or(Error::NotConnected)?;
        let frame_length = payload.len() + htc::HEADER_LEN;
        let needed =
            (frame_length + usize::from(ready.credit_size) - 1) / usize::from(ready.credit_size);
        let credits = &mut self.credits[usize::from(endpoint)];
        if *credits < needed as u16 {
            return Err(Error::NoCredits);
        }
        *credits -= needed as u16;
        let result = self.send_frame(
            USB_CTRL_OUT,
            endpoint,
            FLAG_NEED_CREDIT_UPDATE,
            payload,
            frame,
        );
        if result.is_err() {
            self.credits[usize::from(endpoint)] =
                self.credits[usize::from(endpoint)].saturating_add(needed as u16);
        }
        result?;
        Ok(())
    }

    pub fn receive_wmi<'b>(&mut self, frame: &'b mut [u8]) -> Result<RxFrame<'b>, Error<T::Error>> {
        let endpoint = self.wmi_endpoint.ok_or(Error::NotConnected)?;
        let received = self.receive_frame(USB_DATA_IN, frame)?;
        if received.endpoint != endpoint {
            return Err(Error::UnexpectedEndpoint);
        }
        Ok(received)
    }

    /// Receives one HTC message and identifies its service. Credit records are
    /// processed for every message, including messages for other services.
    pub fn try_receive<'b>(
        &mut self,
        frame: &'b mut [u8],
    ) -> Result<Option<Received<'b>>, Error<T::Error>> {
        let wmi = self.wmi_endpoint.ok_or(Error::NotConnected)?;
        let htt = self.htt_endpoint.ok_or(Error::NotConnected)?;
        let Some(actual) = self
            .transport
            .try_bulk_in(USB_DATA_IN, frame)
            .map_err(Error::Transport)?
        else {
            return Ok(None);
        };
        let received = self.take_credits(&frame[..actual.min(frame.len())])?;
        if received.payload.is_empty() {
            return Ok(None);
        }
        let service = if received.endpoint == wmi {
            Service::Wmi
        } else if received.endpoint == htt {
            Service::Htt
        } else {
            return Ok(Some(Received {
                service: Service::Other(received.endpoint),
                payload: received.payload,
            }));
        };
        Ok(Some(Received {
            service,
            payload: received.payload,
        }))
    }

    pub fn wmi_endpoint(&self) -> Option<u8> {
        self.wmi_endpoint
    }

    #[cfg(test)]
    pub fn transport_mut(&mut self) -> &mut T {
        self.transport
    }

    pub fn pause(&mut self) {
        self.transport.pause();
    }

    pub fn now(&mut self) -> u64 {
        self.transport.now()
    }

    pub fn connect_htt(&mut self, frame: &mut [u8]) -> Result<ConnectResponse, Error<T::Error>> {
        self.connect_service(SERVICE_HTT_DATA, frame)
    }

    pub fn send_htt(&mut self, payload: &[u8], frame: &mut [u8]) -> Result<(), Error<T::Error>> {
        let endpoint = self.htt_endpoint.ok_or(Error::NotConnected)?;
        // QCA9377 USB completes TX locally and does not use HTC credit flow on
        // the HTT data endpoint (the fourth part of the USB patch).
        self.send_frame(USB_DATA_LP_OUT, endpoint, 0, payload, frame)?;
        Ok(())
    }

    pub fn receive_htt<'b>(&mut self, frame: &'b mut [u8]) -> Result<RxFrame<'b>, Error<T::Error>> {
        let endpoint = self.htt_endpoint.ok_or(Error::NotConnected)?;
        let received = self.receive_frame(USB_DATA_IN, frame)?;
        if received.endpoint != endpoint {
            return Err(Error::UnexpectedEndpoint);
        }
        Ok(received)
    }

    /// Negotiates only the HTT version. Firmware-specific WMI/HTT operation
    /// versions still require the firmware's board data or reference logs.
    pub fn verify_htt_version(
        &mut self,
        frame: &mut [u8],
    ) -> Result<htt::Version, Error<T::Error>> {
        self.send_htt(&htt::VERSION_REQUEST, frame)?;
        let start = self.now();
        loop {
            if self.now().wrapping_sub(start) > 300 {
                return Err(Error::TooManyMessages);
            }
            let Some(received) = self.try_receive(frame)? else {
                self.pause();
                continue;
            };
            if received.service != Service::Htt {
                continue;
            }
            if received.payload.first().copied() == Some(htt::VERSION_RESPONSE) {
                return Ok(htt::parse_version_response(received.payload)?);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec;
    use std::vec::Vec;

    struct Mock {
        writes: Vec<(u8, Vec<u8>)>,
        reads: Vec<Vec<u8>>,
        read_index: usize,
        fail_write: bool,
    }

    impl Mock {
        fn new(reads: Vec<Vec<u8>>) -> Self {
            Self {
                writes: vec![],
                reads,
                read_index: 0,
                fail_write: false,
            }
        }
    }

    impl Transport for Mock {
        type Error = ();

        fn control_out(&mut self, _: u8, _: u16, _: u16, data: &[u8]) -> Result<usize, ()> {
            Ok(data.len())
        }
        fn control_in(&mut self, _: u8, _: u16, _: u16, _: &mut [u8]) -> Result<usize, ()> {
            Ok(0)
        }
        fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> Result<usize, ()> {
            if self.fail_write {
                return Err(());
            }
            self.writes.push((endpoint, data.to_vec()));
            Ok(data.len())
        }
        fn bulk_in(&mut self, _: u8, data: &mut [u8]) -> Result<usize, ()> {
            let response = &self.reads[self.read_index];
            self.read_index += 1;
            let length = core::cmp::min(response.len(), data.len());
            data[..length].copy_from_slice(&response[..length]);
            Ok(length)
        }
    }

    fn frame(endpoint: u8, payload: &[u8]) -> Vec<u8> {
        let mut frame = vec![0; htc::HEADER_LEN + payload.len()];
        frame[0] = endpoint;
        frame[2..4].copy_from_slice(&(payload.len() as u16).to_le_bytes());
        frame[htc::HEADER_LEN..].copy_from_slice(payload);
        frame
    }

    fn credit_frame(endpoint: u8, credits: u8) -> Vec<u8> {
        let mut frame = vec![0; htc::HEADER_LEN + 8];
        frame[0] = endpoint;
        frame[1] = htc::RX_FLAG_TRAILER_PRESENT;
        frame[2..4].copy_from_slice(&8u16.to_le_bytes());
        frame[4] = 8;
        frame[8..16].copy_from_slice(&[
            htc::RECORD_CREDITS,
            4,
            0,
            0,
            2,
            credits,
            0,
            0,
        ]);
        frame
    }

    #[test]
    fn credit_only_frames_update_credits_without_a_message() {
        let mut ready = [0; 8];
        ready[0..2].copy_from_slice(&htc::MSG_READY.to_le_bytes());
        ready[2..4].copy_from_slice(&16u16.to_le_bytes());
        ready[4..6].copy_from_slice(&256u16.to_le_bytes());
        ready[6] = 9;
        let mut htt_connected = [0; 8];
        htt_connected[0..2].copy_from_slice(&htc::MSG_CONNECT_SERVICE_RESPONSE.to_le_bytes());
        htt_connected[2..4].copy_from_slice(&SERVICE_HTT_DATA.to_le_bytes());
        htt_connected[5] = 3;
        htt_connected[6..8].copy_from_slice(&512u16.to_le_bytes());
        let mut wmi_connected = [0; 8];
        wmi_connected[0..2].copy_from_slice(&htc::MSG_CONNECT_SERVICE_RESPONSE.to_le_bytes());
        wmi_connected[2..4].copy_from_slice(&SERVICE_WMI_CONTROL.to_le_bytes());
        wmi_connected[5] = 2;
        wmi_connected[6..8].copy_from_slice(&256u16.to_le_bytes());
        let mut transport = Mock::new(vec![
            frame(0, &ready),
            frame(3, &htt_connected),
            frame(2, &wmi_connected),
            credit_frame(0, 3),
            credit_frame(0, 4),
        ]);
        let mut client = Client::new(&mut transport);
        let mut storage = [0; 512];
        client.wait_ready(&mut storage).unwrap();
        client.connect_htt(&mut storage).unwrap();
        client.connect_service(SERVICE_WMI_CONTROL, &mut storage).unwrap();
        assert!(client.try_receive(&mut storage).unwrap().is_none());
        assert!(client.try_receive(&mut storage).unwrap().is_none());
        let credits = client.credits[2];
        drop(client);
        assert_eq!(credits, 23);
        assert_eq!(transport.read_index, 5);
    }

    #[test]
    fn connects_wmi_and_sends_without_htt_credits() {
        let mut ready = [0; 8];
        ready[0..2].copy_from_slice(&htc::MSG_READY.to_le_bytes());
        ready[2..4].copy_from_slice(&16u16.to_le_bytes());
        ready[4..6].copy_from_slice(&256u16.to_le_bytes());
        ready[6] = 9;
        let mut connected = [0; 8];
        connected[0..2].copy_from_slice(&htc::MSG_CONNECT_SERVICE_RESPONSE.to_le_bytes());
        connected[2..4].copy_from_slice(&SERVICE_WMI_CONTROL.to_le_bytes());
        connected[5] = 2;
        connected[6..8].copy_from_slice(&256u16.to_le_bytes());
        let mut transport = Mock::new(vec![frame(0, &ready), frame(0, &connected)]);
        let mut client = Client::new(&mut transport);
        let mut storage = [0; 512];
        client.wait_ready(&mut storage).unwrap();
        client
            .connect_service(SERVICE_WMI_CONTROL, &mut storage)
            .unwrap();
        client.send_wmi(&[1, 2, 3, 4], &mut storage).unwrap();
        client.transport.fail_write = true;
        assert!(client.send_wmi(&[1, 2, 3, 4], &mut storage).is_err());
        let credits = client.credits[2];
        drop(client);
        assert_eq!(credits, 15);
        assert_eq!(transport.writes[0].1[12..14], [0, 16]);
        assert_eq!(transport.writes[0].0, USB_CTRL_OUT);
        assert_eq!(transport.writes[1].0, USB_CTRL_OUT);
        assert_eq!(transport.writes[1].1[0], 2);
    }

    #[test]
    fn htt_uses_data_pipe_and_does_not_consume_credits() {
        let mut connected = [0; 8];
        connected[0..2].copy_from_slice(&htc::MSG_CONNECT_SERVICE_RESPONSE.to_le_bytes());
        connected[2..4].copy_from_slice(&SERVICE_HTT_DATA.to_le_bytes());
        connected[5] = 3;
        connected[6..8].copy_from_slice(&512u16.to_le_bytes());
        let mut transport = Mock::new(vec![frame(0, &connected)]);
        let mut client = Client::new(&mut transport);
        let mut storage = [0; 512];
        client.connect_htt(&mut storage).unwrap();
        client.send_htt(&[5, 6], &mut storage).unwrap();
        let credits = client.credits;
        drop(client);
        assert_eq!(transport.writes.last().unwrap().0, USB_DATA_LP_OUT);
        assert!(credits.iter().all(|credits| *credits == 0));
    }

    #[test]
    fn verifies_htt_version() {
        let mut ready = [0; 8];
        ready[0..2].copy_from_slice(&htc::MSG_READY.to_le_bytes());
        ready[2..4].copy_from_slice(&16u16.to_le_bytes());
        ready[4..6].copy_from_slice(&256u16.to_le_bytes());
        ready[6] = 9;
        let mut htt_connected = [0; 8];
        htt_connected[0..2].copy_from_slice(&htc::MSG_CONNECT_SERVICE_RESPONSE.to_le_bytes());
        htt_connected[2..4].copy_from_slice(&SERVICE_HTT_DATA.to_le_bytes());
        htt_connected[5] = 3;
        htt_connected[6..8].copy_from_slice(&512u16.to_le_bytes());
        let mut wmi_connected = [0; 8];
        wmi_connected[0..2].copy_from_slice(&htc::MSG_CONNECT_SERVICE_RESPONSE.to_le_bytes());
        wmi_connected[2..4].copy_from_slice(&SERVICE_WMI_CONTROL.to_le_bytes());
        wmi_connected[5] = 2;
        wmi_connected[6..8].copy_from_slice(&256u16.to_le_bytes());
        let mut transport = Mock::new(vec![
            frame(0, &ready),
            frame(3, &htt_connected),
            frame(2, &wmi_connected),
            frame(3, &[htt::VERSION_RESPONSE, 4, 2, 0]),
        ]);
        let mut client = Client::new(&mut transport);
        let mut storage = [0; 512];
        client.wait_ready(&mut storage).unwrap();
        client.connect_htt(&mut storage).unwrap();
        client.connect_service(SERVICE_WMI_CONTROL, &mut storage).unwrap();
        let version = client.verify_htt_version(&mut storage).unwrap();
        assert_eq!(version, htt::Version { major: 2, minor: 4 });
        let request = &transport.writes.last().unwrap().1;
        assert_eq!(&request[8..12], &htt::VERSION_REQUEST);
        assert_eq!(transport.writes.last().unwrap().0, USB_DATA_LP_OUT);
    }
}
