//! Host-Target Control (HTC) framing and control messages.

use super::transport::Transport;

pub const HEADER_LEN: usize = 8;
pub const MAX_FRAME_LEN: usize = 4096;
pub const FLAG_NEED_CREDIT_UPDATE: u8 = 0x01;
pub const FLAG_SEND_BUNDLE: u8 = 0x02;
pub const RX_FLAG_RECV_1MORE_BLOCK: u8 = 0x01;
pub const RX_FLAG_TRAILER_PRESENT: u8 = 0x02;

pub const MSG_READY: u16 = 1;
pub const MSG_CONNECT_SERVICE: u16 = 2;
pub const MSG_CONNECT_SERVICE_RESPONSE: u16 = 3;
pub const MSG_SETUP_COMPLETE: u16 = 4;
pub const MSG_SETUP_COMPLETE_EX: u16 = 5;

pub const SERVICE_RSVD_CTRL: u16 = 0x0001;
pub const SERVICE_WMI_CONTROL: u16 = 0x0100;
pub const SERVICE_HTT_DATA: u16 = 0x0300;

pub const RECORD_NULL: u8 = 0;
pub const RECORD_CREDITS: u8 = 1;
pub const RECORD_LOOKAHEAD: u8 = 2;
pub const RECORD_LOOKAHEAD_BUNDLE: u8 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtocolError {
    TruncatedHeader,
    FrameTooLarge,
    LengthMismatch,
    InvalidTrailerLength,
    MissingPayload,
    TruncatedRecord,
    InvalidRecordLength,
    InvalidCreditRecord,
    InvalidLookahead,
    InvalidLookaheadBundle,
    TruncatedControl,
    UnexpectedMessage(u16),
    InvalidEndpoint,
    BufferTooSmall,
}

fn put_u16(output: &mut [u8], offset: usize, value: u16) {
    output[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn get_u16(input: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([input[offset], input[offset + 1]])
}

fn get_u32(input: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        input[offset],
        input[offset + 1],
        input[offset + 2],
        input[offset + 3],
    ])
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TxHeader {
    pub endpoint: u8,
    pub flags: u8,
    pub payload_len: u16,
    pub sequence: u8,
}

impl TxHeader {
    pub fn encode(self, output: &mut [u8; HEADER_LEN]) -> Result<(), ProtocolError> {
        if self.endpoint > 8 {
            return Err(ProtocolError::InvalidEndpoint);
        }
        if self.payload_len as usize + HEADER_LEN > MAX_FRAME_LEN {
            return Err(ProtocolError::FrameTooLarge);
        }
        output.fill(0);
        output[0] = self.endpoint;
        output[1] = self.flags;
        put_u16(output, 2, self.payload_len);
        output[4] = 0;
        output[5] = self.sequence;
        put_u16(output, 6, 0);
        Ok(())
    }
}

pub fn encode_tx_frame(
    output: &mut [u8],
    endpoint: u8,
    sequence: u8,
    flags: u8,
    payload: &[u8],
) -> Result<usize, ProtocolError> {
    if payload.len() > u16::MAX as usize || payload.len() + HEADER_LEN > MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge);
    }
    if output.len() < payload.len() + HEADER_LEN {
        return Err(ProtocolError::BufferTooSmall);
    }
    let header = TxHeader {
        endpoint,
        flags,
        payload_len: payload.len() as u16,
        sequence,
    };
    let mut header_bytes = [0; HEADER_LEN];
    header.encode(&mut header_bytes)?;
    output[..HEADER_LEN].copy_from_slice(&header_bytes);
    output[HEADER_LEN..HEADER_LEN + payload.len()].copy_from_slice(payload);
    Ok(HEADER_LEN + payload.len())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RxFrame<'a> {
    pub endpoint: u8,
    pub flags: u8,
    pub payload: &'a [u8],
    pub trailer: &'a [u8],
}

pub fn decode_rx_frame(frame: &[u8]) -> Result<RxFrame<'_>, ProtocolError> {
    if frame.len() < HEADER_LEN {
        return Err(ProtocolError::TruncatedHeader);
    }
    let endpoint = frame[0];
    if endpoint > 8 {
        return Err(ProtocolError::InvalidEndpoint);
    }
    let payload_len = get_u16(frame, 2) as usize;
    if payload_len + HEADER_LEN > MAX_FRAME_LEN {
        return Err(ProtocolError::FrameTooLarge);
    }
    if frame.len() < payload_len + HEADER_LEN {
        return Err(ProtocolError::LengthMismatch);
    }
    let frame = &frame[..payload_len + HEADER_LEN];
    let flags = frame[1];
    let trailer_present = flags & RX_FLAG_TRAILER_PRESENT != 0;
    let trailer_len = if trailer_present {
        frame[4] as usize
    } else {
        0
    };
    if trailer_present && (trailer_len < 4 || trailer_len > payload_len) {
        return Err(ProtocolError::InvalidTrailerLength);
    }
    let payload_end = HEADER_LEN + payload_len - trailer_len;
    let payload = &frame[HEADER_LEN..payload_end];
    if payload.is_empty() && !trailer_present {
        return Err(ProtocolError::MissingPayload);
    }
    Ok(RxFrame {
        endpoint,
        flags,
        payload,
        trailer: &frame[payload_end..HEADER_LEN + payload_len],
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record<'a> {
    pub id: u8,
    pub value: &'a [u8],
}

pub struct Records<'a> {
    input: &'a [u8],
    offset: usize,
}

impl<'a> Records<'a> {
    pub fn new(trailer: &'a [u8]) -> Self {
        Self {
            input: trailer,
            offset: 0,
        }
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = Result<Record<'a>, ProtocolError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.offset == self.input.len() {
            return None;
        }
        if self.input.len() - self.offset < 4 {
            self.offset = self.input.len();
            return Some(Err(ProtocolError::TruncatedRecord));
        }
        let start = self.offset;
        let id = self.input[start];
        let len = self.input[start + 1] as usize;
        let total = 4usize.checked_add(len)?;
        if total > self.input.len() - start {
            self.offset = self.input.len();
            return Some(Err(ProtocolError::TruncatedRecord));
        }
        self.offset += total;
        let value = &self.input[start + 4..start + total];
        let valid = match id {
            RECORD_NULL => len == 0,
            RECORD_CREDITS => len >= 4 && len % 4 == 0,
            RECORD_LOOKAHEAD => len >= 12,
            RECORD_LOOKAHEAD_BUNDLE => len != 0 && len % 4 == 0,
            _ => true,
        };
        if valid {
            Some(Ok(Record { id, value }))
        } else {
            Some(Err(ProtocolError::InvalidRecordLength))
        }
    }
}

pub struct CreditReports<'a> {
    input: &'a [u8],
    offset: usize,
}

impl<'a> CreditReports<'a> {
    pub fn new(record: Record<'a>) -> Result<Self, ProtocolError> {
        if record.id != RECORD_CREDITS || record.value.len() < 4 || record.value.len() % 4 != 0 {
            return Err(ProtocolError::InvalidCreditRecord);
        }
        Ok(Self {
            input: record.value,
            offset: 0,
        })
    }
}

impl<'a> Iterator for CreditReports<'a> {
    type Item = (u8, u8);

    fn next(&mut self) -> Option<Self::Item> {
        if self.offset == self.input.len() {
            return None;
        }
        let endpoint = self.input[self.offset];
        let credits = self.input[self.offset + 1];
        self.offset += 4;
        Some((endpoint, credits))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Lookahead {
    pub bytes: [u8; 4],
}

impl Lookahead {
    pub fn parse(record: Record<'_>) -> Result<Option<Self>, ProtocolError> {
        if record.id == RECORD_LOOKAHEAD_BUNDLE {
            return Err(ProtocolError::InvalidLookaheadBundle);
        }
        if record.id != RECORD_LOOKAHEAD || record.value.len() < 12 {
            return Err(ProtocolError::InvalidLookahead);
        }
        let pre_valid = record.value[0];
        let post_valid = record.value[8];
        if pre_valid != !post_valid {
            return Ok(None);
        }
        let mut bytes = [0; 4];
        bytes.copy_from_slice(&record.value[4..8]);
        Ok(Some(Self { bytes }))
    }
}

pub struct LookaheadBundle<'a> {
    input: &'a [u8],
    offset: usize,
}

impl<'a> LookaheadBundle<'a> {
    pub fn new(record: Record<'a>) -> Result<Self, ProtocolError> {
        if record.id != RECORD_LOOKAHEAD_BUNDLE
            || record.value.is_empty()
            || record.value.len() % 4 != 0
        {
            return Err(ProtocolError::InvalidLookaheadBundle);
        }
        Ok(Self {
            input: record.value,
            offset: 0,
        })
    }
}

impl<'a> Iterator for LookaheadBundle<'a> {
    type Item = [u8; 4];

    fn next(&mut self) -> Option<Self::Item> {
        if self.offset == self.input.len() {
            return None;
        }
        let mut bytes = [0; 4];
        bytes.copy_from_slice(&self.input[self.offset..self.offset + 4]);
        self.offset += 4;
        Some(bytes)
    }
}

pub fn encode_connect_service(service_id: u16, flags: u16, output: &mut [u8; 8]) {
    output.fill(0);
    put_u16(output, 0, MSG_CONNECT_SERVICE);
    put_u16(output, 2, service_id);
    put_u16(output, 4, flags);
}

pub fn encode_ready(credit_count: u16, credit_size: u16, max_endpoints: u8, output: &mut [u8; 8]) {
    output.fill(0);
    put_u16(output, 0, MSG_READY);
    put_u16(output, 2, credit_count);
    put_u16(output, 4, credit_size);
    output[6] = max_endpoints;
}

pub fn encode_ready_extended(
    credit_count: u16,
    credit_size: u16,
    max_endpoints: u8,
    htc_version: u8,
    max_messages_per_bundle: u8,
    alternate_credit_size: u16,
    output: &mut [u8; 12],
) {
    output.fill(0);
    put_u16(output, 0, MSG_READY);
    put_u16(output, 2, credit_count);
    put_u16(output, 4, credit_size);
    output[6] = max_endpoints;
    output[8] = htc_version;
    output[9] = max_messages_per_bundle;
    put_u16(output, 10, alternate_credit_size);
}

pub fn encode_setup_complete(output: &mut [u8; 4]) {
    output.fill(0);
    put_u16(output, 0, MSG_SETUP_COMPLETE);
}

pub fn encode_setup_complete_extended(
    flags: u32,
    max_messages_per_bundle: u8,
    output: &mut [u8; 12],
) {
    output.fill(0);
    put_u16(output, 0, MSG_SETUP_COMPLETE_EX);
    output[2..4].fill(0);
    output[4..8].copy_from_slice(&flags.to_le_bytes());
    output[8] = max_messages_per_bundle;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ready {
    pub credit_count: u16,
    pub credit_size: u16,
    pub max_endpoints: u8,
    pub htc_version: Option<u8>,
    pub max_messages_per_bundle: Option<u8>,
    pub alternate_credit_size: u16,
}

pub fn parse_ready(message: &[u8]) -> Result<Ready, ProtocolError> {
    if message.len() < 8 {
        return Err(ProtocolError::TruncatedControl);
    }
    if get_u16(message, 0) != MSG_READY {
        return Err(ProtocolError::UnexpectedMessage(get_u16(message, 0)));
    }
    let credit_count = get_u16(message, 2);
    let credit_size = get_u16(message, 4);
    if credit_count == 0 || credit_size == 0 {
        return Err(ProtocolError::InvalidRecordLength);
    }
    let extended = message.len() >= 12;
    Ok(Ready {
        credit_count,
        credit_size,
        max_endpoints: message[6],
        htc_version: extended.then(|| message[8]),
        max_messages_per_bundle: extended.then(|| message[9]),
        alternate_credit_size: if extended {
            get_u16(message, 10) & 0x0fff
        } else {
            0
        },
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConnectResponse {
    pub service_id: u16,
    pub status: u8,
    pub endpoint: u8,
    pub max_message_size: u16,
}

pub fn parse_connect_response(message: &[u8]) -> Result<ConnectResponse, ProtocolError> {
    if message.len() < 8 {
        return Err(ProtocolError::TruncatedControl);
    }
    if get_u16(message, 0) != MSG_CONNECT_SERVICE_RESPONSE {
        return Err(ProtocolError::UnexpectedMessage(get_u16(message, 0)));
    }
    let response = ConnectResponse {
        service_id: get_u16(message, 2),
        status: message[4],
        endpoint: message[5],
        max_message_size: get_u16(message, 6),
    };
    if response.endpoint > 8 || response.max_message_size == 0 {
        return Err(ProtocolError::InvalidEndpoint);
    }
    Ok(response)
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Sequence(u8);

impl Sequence {
    pub fn next(&mut self) -> u8 {
        let current = self.0;
        self.0 = self.0.wrapping_add(1);
        current
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Transport(E),
    ShortWrite { expected: usize, actual: usize },
    Protocol(ProtocolError),
}

impl<E> From<ProtocolError> for Error<E> {
    fn from(error: ProtocolError) -> Self {
        Self::Protocol(error)
    }
}

/// Build and send one HTC frame using caller-provided storage.
pub fn send<T: Transport>(
    transport: &mut T,
    usb_endpoint: u8,
    htc_endpoint: u8,
    sequence: &mut Sequence,
    flags: u8,
    payload: &[u8],
    frame: &mut [u8],
) -> Result<(), Error<T::Error>> {
    let length = encode_tx_frame(frame, htc_endpoint, sequence.next(), flags, payload)?;
    let actual = transport
        .bulk_out(usb_endpoint, &frame[..length])
        .map_err(Error::Transport)?;
    if actual == length {
        Ok(())
    } else {
        Err(Error::ShortWrite {
            expected: length,
            actual,
        })
    }
}

/// Receive one HTC frame. The returned frame borrows `frame`.
pub fn receive<'a, T: Transport>(
    transport: &mut T,
    usb_endpoint: u8,
    frame: &'a mut [u8],
) -> Result<RxFrame<'a>, Error<T::Error>> {
    let actual = transport
        .bulk_in(usb_endpoint, frame)
        .map_err(Error::Transport)?;
    if actual > frame.len() {
        return Err(Error::Protocol(ProtocolError::LengthMismatch));
    }
    Ok(decode_rx_frame(&frame[..actual])?)
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    #[test]
    fn tx_header_and_rx_payload_are_exact() {
        let mut frame = [0; 16];
        let length =
            encode_tx_frame(&mut frame, 2, 7, FLAG_NEED_CREDIT_UPDATE, &[1, 2, 3, 4]).unwrap();
        assert_eq!(length, 12);
        assert_eq!(&frame[..12], &[2, 1, 4, 0, 0, 7, 0, 0, 1, 2, 3, 4]);
        let rx = decode_rx_frame(&frame[..12]).unwrap();
        assert_eq!(rx.endpoint, 2);
        assert_eq!(rx.payload, &[1, 2, 3, 4]);
        assert!(rx.trailer.is_empty());
    }

    #[test]
    fn malformed_lengths_and_trailers_are_rejected() {
        assert_eq!(
            decode_rx_frame(&[0; 7]),
            Err(ProtocolError::TruncatedHeader)
        );
        let mut frame = [0; 12];
        frame[2] = 13;
        assert_eq!(decode_rx_frame(&frame), Err(ProtocolError::LengthMismatch));
        let mut frame = [0; 16];
        frame[1] = RX_FLAG_TRAILER_PRESENT;
        frame[2] = 8;
        frame[4] = 9;
        assert_eq!(
            decode_rx_frame(&frame),
            Err(ProtocolError::InvalidTrailerLength)
        );
        let mut trailer_only = [0; 12];
        trailer_only[1] = RX_FLAG_TRAILER_PRESENT;
        trailer_only[2] = 4;
        trailer_only[4] = 4;
        assert!(decode_rx_frame(&trailer_only).is_ok());
    }

    #[test]
    fn usb_padding_is_not_part_of_the_htc_frame() {
        let mut frame = [0xaa; 20];
        frame[0] = 2;
        frame[1] = 0;
        frame[2..4].copy_from_slice(&4u16.to_le_bytes());
        frame[4] = 0;
        frame[8..12].copy_from_slice(&[1, 2, 3, 4]);
        let received = decode_rx_frame(&frame).unwrap();
        assert_eq!(received.payload, &[1, 2, 3, 4]);
        assert!(received.trailer.is_empty());
    }

    #[test]
    fn trailer_records_expose_credits_and_lookaheads() {
        let trailer = [
            RECORD_CREDITS,
            8,
            0,
            0,
            2,
            3,
            0,
            0,
            3,
            4,
            0,
            0,
            RECORD_LOOKAHEAD,
            12,
            0,
            0,
            0x55,
            0,
            0,
            0,
            1,
            2,
            3,
            4,
            0xaa,
            0,
            0,
            0,
        ];
        let mut records = Records::new(&trailer);
        let credits = records.next().unwrap().unwrap();
        assert_eq!(
            CreditReports::new(credits).unwrap().collect::<Vec<_>>(),
            [(2, 3), (3, 4)]
        );
        let lookahead = records.next().unwrap().unwrap();
        assert_eq!(
            Lookahead::parse(lookahead).unwrap().unwrap().bytes,
            [1, 2, 3, 4]
        );
        assert!(records.next().is_none());
    }

    #[test]
    fn invalid_record_lengths_do_not_overrun() {
        let trailer = [RECORD_CREDITS, 2, 0, 0, 0, 0];
        assert!(Records::new(&trailer).next().unwrap().is_err());
        let trailer = [RECORD_LOOKAHEAD, 12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(
            Records::new(&trailer).next().unwrap(),
            Err(ProtocolError::TruncatedRecord)
        );
    }

    #[test]
    fn control_messages_have_reference_layouts() {
        let mut connect = [0; 8];
        encode_connect_service(SERVICE_WMI_CONTROL, 0x0800, &mut connect);
        assert_eq!(connect, [2, 0, 0, 1, 0, 8, 0, 0]);
        let mut ready = [0; 8];
        encode_ready(16, 256, 9, &mut ready);
        assert_eq!(parse_ready(&ready).unwrap().credit_count, 16);
        let mut setup = [0; 4];
        encode_setup_complete(&mut setup);
        assert_eq!(setup, [4, 0, 0, 0]);
        let mut response = [0; 8];
        response[..2].copy_from_slice(&MSG_CONNECT_SERVICE_RESPONSE.to_le_bytes());
        response[2..4].copy_from_slice(&SERVICE_HTT_DATA.to_le_bytes());
        response[4] = 0;
        response[5] = 3;
        response[6..8].copy_from_slice(&512u16.to_le_bytes());
        assert_eq!(parse_connect_response(&response).unwrap().endpoint, 3);
    }

    #[test]
    fn sequence_wraps_without_allocation() {
        let mut sequence = Sequence(255);
        assert_eq!(sequence.next(), 255);
        assert_eq!(sequence.next(), 0);
    }
}
