//! Bootloader Messaging Interface (BMI) over USB vendor requests.

use super::transport::{Transport, BMI_RECEIVE_RESPONSE, BMI_SEND_COMMAND};

pub const COMMAND_BUFFER_SIZE: usize = 256;
pub const LARGE_COMMAND_BUFFER_SIZE: usize = 2048;
pub const WRITE_PAYLOAD_SIZE: usize = 244;
pub const READ_PAYLOAD_SIZE: usize = 256;
pub const LZ_PAYLOAD_SIZE: usize = COMMAND_BUFFER_SIZE - 8;
pub const LARGE_LZ_PAYLOAD_SIZE: usize = LARGE_COMMAND_BUFFER_SIZE - 8;

pub const CMD_DONE: u32 = 1;
pub const CMD_READ_MEMORY: u32 = 2;
pub const CMD_WRITE_MEMORY: u32 = 3;
pub const CMD_EXECUTE: u32 = 4;
pub const CMD_SET_APP_START: u32 = 5;
pub const CMD_GET_TARGET_INFO: u32 = 8;
pub const CMD_READ_SOC_REGISTER: u32 = 6;
pub const CMD_WRITE_SOC_REGISTER: u32 = 7;
pub const CMD_LZ_STREAM_START: u32 = 13;
pub const CMD_LZ_DATA: u32 = 14;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TargetInfo {
    pub version: u32,
    pub target_type: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EncodeError {
    PayloadTooLarge,
    UnalignedLzData,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Transport(E),
    ShortWrite { expected: usize, actual: usize },
    ShortRead { expected: usize, actual: usize },
    InvalidResponse,
    AddressOverflow,
    Done,
    Encode(EncodeError),
}

impl<E> From<EncodeError> for Error<E> {
    fn from(error: EncodeError) -> Self {
        Self::Encode(error)
    }
}

fn put_u32(output: &mut [u8], offset: usize, value: u32) {
    output[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn get_u32(input: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        input[offset],
        input[offset + 1],
        input[offset + 2],
        input[offset + 3],
    ])
}

pub fn encode_done() -> [u8; 4] {
    CMD_DONE.to_le_bytes()
}

pub fn encode_target_info() -> [u8; 4] {
    CMD_GET_TARGET_INFO.to_le_bytes()
}

pub fn encode_read_memory(address: u32, length: u32) -> [u8; 12] {
    let mut output = [0; 12];
    put_u32(&mut output, 0, CMD_READ_MEMORY);
    put_u32(&mut output, 4, address);
    put_u32(&mut output, 8, length);
    output
}

/// Encode one memory write. The declared length includes zero padding to a
/// four-byte boundary, while the returned byte count is the padded command size.
pub fn encode_write_memory(
    address: u32,
    payload: &[u8],
    output: &mut [u8; COMMAND_BUFFER_SIZE],
) -> Result<usize, EncodeError> {
    if payload.len() > WRITE_PAYLOAD_SIZE {
        return Err(EncodeError::PayloadTooLarge);
    }
    output.fill(0);
    let padded_len = (payload.len() + 3) & !3;
    put_u32(output, 0, CMD_WRITE_MEMORY);
    put_u32(output, 4, address);
    put_u32(output, 8, padded_len as u32);
    output[12..12 + payload.len()].copy_from_slice(payload);
    Ok(12 + padded_len)
}

pub fn encode_read_soc_register(address: u32) -> [u8; 8] {
    let mut output = [0; 8];
    put_u32(&mut output, 0, CMD_READ_SOC_REGISTER);
    put_u32(&mut output, 4, address);
    output
}

pub fn encode_write_soc_register(address: u32, value: u32) -> [u8; 12] {
    let mut output = [0; 12];
    put_u32(&mut output, 0, CMD_WRITE_SOC_REGISTER);
    put_u32(&mut output, 4, address);
    put_u32(&mut output, 8, value);
    output
}

pub fn encode_execute(address: u32, parameter: u32) -> [u8; 12] {
    let mut output = [0; 12];
    put_u32(&mut output, 0, CMD_EXECUTE);
    put_u32(&mut output, 4, address);
    put_u32(&mut output, 8, parameter);
    output
}

pub fn encode_set_app_start(address: u32) -> [u8; 8] {
    let mut output = [0; 8];
    put_u32(&mut output, 0, CMD_SET_APP_START);
    put_u32(&mut output, 4, address);
    output
}

pub fn encode_lz_stream_start(address: u32) -> [u8; 8] {
    let mut output = [0; 8];
    put_u32(&mut output, 0, CMD_LZ_STREAM_START);
    put_u32(&mut output, 4, address);
    output
}

/// Encode an LZ data command into either a 256-byte or 2048-byte buffer.
pub fn encode_lz_data<const N: usize>(
    payload: &[u8],
    output: &mut [u8; N],
) -> Result<usize, EncodeError> {
    if payload.len() > N - 8 {
        return Err(EncodeError::PayloadTooLarge);
    }
    if payload.len() & 3 != 0 {
        return Err(EncodeError::UnalignedLzData);
    }
    output[..N].fill(0);
    put_u32(output, 0, CMD_LZ_DATA);
    put_u32(output, 4, payload.len() as u32);
    output[8..8 + payload.len()].copy_from_slice(payload);
    Ok(8 + payload.len())
}

/// Parse the 12-byte USB BMI target-info response: length, version, and type.
/// The USB reference does not interpret the first word as a command ID.
pub fn parse_target_info(response: &[u8]) -> Result<TargetInfo, Error<core::convert::Infallible>> {
    if response.len() < 12 {
        return Err(Error::InvalidResponse);
    }
    Ok(TargetInfo {
        version: get_u32(response, 4),
        target_type: get_u32(response, 8),
    })
}

pub struct Client<'a, T: Transport> {
    transport: &'a mut T,
    done: bool,
}

impl<'a, T: Transport> Client<'a, T> {
    pub fn new(transport: &'a mut T) -> Self {
        Self {
            transport,
            done: false,
        }
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    fn ensure_active(&self) -> Result<(), Error<T::Error>> {
        if self.done {
            Err(Error::Done)
        } else {
            Ok(())
        }
    }

    fn send(&mut self, command: &[u8]) -> Result<(), Error<T::Error>> {
        let actual = self
            .transport
            .control_out(BMI_SEND_COMMAND, 0, 0, command)
            .map_err(Error::Transport)?;
        if actual == command.len() {
            Ok(())
        } else {
            Err(Error::ShortWrite {
                expected: command.len(),
                actual,
            })
        }
    }

    fn receive(&mut self, response: &mut [u8]) -> Result<usize, Error<T::Error>> {
        self.transport
            .control_in(BMI_RECEIVE_RESPONSE, 0, 0, response)
            .map_err(Error::Transport)
    }

    fn exchange(
        &mut self,
        command: &[u8],
        response: Option<&mut [u8]>,
    ) -> Result<usize, Error<T::Error>> {
        self.send(command)?;
        match response {
            Some(buffer) => self.receive(buffer),
            None => Ok(0),
        }
    }

    pub fn target_info(&mut self) -> Result<TargetInfo, Error<T::Error>> {
        self.ensure_active()?;
        let command = encode_target_info();
        let mut response = [0; 12];
        let actual = self.exchange(&command, Some(&mut response))?;
        if actual < response.len() {
            return Err(Error::ShortRead {
                expected: response.len(),
                actual,
            });
        }
        parse_target_info(&response).map_err(|error| match error {
            Error::InvalidResponse => Error::InvalidResponse,
            _ => unreachable!(),
        })
    }

    pub fn read_memory(&mut self, address: u32, output: &mut [u8]) -> Result<(), Error<T::Error>> {
        self.ensure_active()?;
        let mut address = address;
        let mut offset = 0;
        while offset < output.len() {
            let length = core::cmp::min(READ_PAYLOAD_SIZE, output.len() - offset);
            let length_u32 = u32::try_from(length).map_err(|_| Error::AddressOverflow)?;
            let next_address = address
                .checked_add(length_u32)
                .ok_or(Error::AddressOverflow)?;
            let command = encode_read_memory(address, length_u32);
            let actual = self.exchange(&command, Some(&mut output[offset..offset + length]))?;
            if actual != length {
                return Err(Error::ShortRead {
                    expected: length,
                    actual,
                });
            }
            address = next_address;
            offset += length;
        }
        Ok(())
    }

    pub fn write_memory(&mut self, address: u32, data: &[u8]) -> Result<(), Error<T::Error>> {
        self.ensure_active()?;
        let mut address = address;
        let mut offset = 0;
        while offset < data.len() {
            let length = core::cmp::min(WRITE_PAYLOAD_SIZE, data.len() - offset);
            let padded_length = (length + 3) & !3;
            let padded_u32 = u32::try_from(padded_length).map_err(|_| Error::AddressOverflow)?;
            address
                .checked_add(padded_u32)
                .ok_or(Error::AddressOverflow)?;
            let next_address = address
                .checked_add(length as u32)
                .ok_or(Error::AddressOverflow)?;
            let mut command = [0; COMMAND_BUFFER_SIZE];
            let command_len =
                encode_write_memory(address, &data[offset..offset + length], &mut command)?;
            self.send(&command[..command_len])?;
            address = next_address;
            offset += length;
        }
        Ok(())
    }

    pub fn read_soc_register(&mut self, address: u32) -> Result<u32, Error<T::Error>> {
        self.ensure_active()?;
        let command = encode_read_soc_register(address);
        let mut response = [0; 4];
        let actual = self.exchange(&command, Some(&mut response))?;
        if actual != response.len() {
            return Err(Error::ShortRead {
                expected: response.len(),
                actual,
            });
        }
        Ok(get_u32(&response, 0))
    }

    pub fn write_soc_register(&mut self, address: u32, value: u32) -> Result<(), Error<T::Error>> {
        self.ensure_active()?;
        self.send(&encode_write_soc_register(address, value))
    }

    pub fn execute(&mut self, address: u32, parameter: u32) -> Result<u32, Error<T::Error>> {
        self.ensure_active()?;
        let command = encode_execute(address, parameter);
        let mut response = [0; 4];
        let actual = self.exchange(&command, Some(&mut response))?;
        if actual != response.len() {
            return Err(Error::ShortRead {
                expected: response.len(),
                actual,
            });
        }
        Ok(get_u32(&response, 0))
    }

    pub fn set_app_start(&mut self, address: u32) -> Result<(), Error<T::Error>> {
        self.ensure_active()?;
        self.send(&encode_set_app_start(address))
    }

    pub fn lz_stream_start(&mut self, address: u32) -> Result<(), Error<T::Error>> {
        self.ensure_active()?;
        self.send(&encode_lz_stream_start(address))
    }

    pub fn lz_data(&mut self, data: &[u8]) -> Result<(), Error<T::Error>> {
        self.lz_data_impl(data, false)
    }

    pub fn lz_data_large(&mut self, data: &[u8]) -> Result<(), Error<T::Error>> {
        self.lz_data_impl(data, true)
    }

    fn lz_data_impl(&mut self, data: &[u8], large: bool) -> Result<(), Error<T::Error>> {
        self.ensure_active()?;
        if data.len() & 3 != 0 {
            return Err(EncodeError::UnalignedLzData.into());
        }
        let chunk_size = if large {
            LARGE_LZ_PAYLOAD_SIZE
        } else {
            LZ_PAYLOAD_SIZE
        };
        let mut offset = 0;
        while offset < data.len() {
            let length = core::cmp::min(chunk_size, data.len() - offset);
            if large {
                let mut command = [0; LARGE_COMMAND_BUFFER_SIZE];
                let command_len = encode_lz_data(&data[offset..offset + length], &mut command)?;
                self.send(&command[..command_len])?;
            } else {
                let mut command = [0; COMMAND_BUFFER_SIZE];
                let command_len = encode_lz_data(&data[offset..offset + length], &mut command)?;
                self.send(&command[..command_len])?;
            }
            offset += length;
        }
        Ok(())
    }

    /// Download a word-aligned prefix and one zero-padded trailing word.
    pub fn fast_download(
        &mut self,
        address: u32,
        data: &[u8],
        large: bool,
    ) -> Result<(), Error<T::Error>> {
        self.ensure_active()?;
        self.lz_stream_start(address)?;
        let aligned_len = data.len() & !3;
        if large {
            self.lz_data_large(&data[..aligned_len])?;
        } else {
            self.lz_data(&data[..aligned_len])?;
        }
        if aligned_len != data.len() {
            let mut trailer = [0; 4];
            trailer[..data.len() - aligned_len].copy_from_slice(&data[aligned_len..]);
            self.lz_data(&trailer)?;
        }
        // Close the compressed stream and flush target caches.
        self.lz_stream_start(0)
    }

    /// Send BMI_DONE once. Returns false when it was already sent.
    pub fn done(&mut self) -> Result<bool, Error<T::Error>> {
        if self.done {
            return Ok(false);
        }
        self.done = true;
        self.send(&encode_done())?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec;
    use std::vec::Vec;

    #[derive(Default)]
    struct MockTransport {
        sent: Vec<(u8, Vec<u8>)>,
        responses: Vec<Vec<u8>>,
    }

    impl Transport for MockTransport {
        type Error = ();

        fn control_out(&mut self, request: u8, _: u16, _: u16, data: &[u8]) -> Result<usize, ()> {
            self.sent.push((request, data.to_vec()));
            Ok(data.len())
        }

        fn control_in(
            &mut self,
            request: u8,
            _: u16,
            _: u16,
            data: &mut [u8],
        ) -> Result<usize, ()> {
            assert_eq!(request, BMI_RECEIVE_RESPONSE);
            let response = self.responses.remove(0);
            let length = core::cmp::min(response.len(), data.len());
            data[..length].copy_from_slice(&response[..length]);
            Ok(length)
        }

        fn bulk_out(&mut self, _: u8, data: &[u8]) -> Result<usize, ()> {
            Ok(data.len())
        }

        fn bulk_in(&mut self, _: u8, _: &mut [u8]) -> Result<usize, ()> {
            Ok(0)
        }
    }

    #[test]
    fn target_info_is_decoded_without_command_id_validation() {
        let info = parse_target_info(&[8, 0, 0, 0, 0x78, 0x56, 0x34, 0x12, 9, 0, 0, 0]).unwrap();
        assert_eq!(
            info,
            TargetInfo {
                version: 0x1234_5678,
                target_type: 9
            }
        );
        let other_first_word =
            parse_target_info(&[7, 0, 0, 0, 0x78, 0x56, 0x34, 0x12, 9, 0, 0, 0]).unwrap();
        assert_eq!(other_first_word, info);
        assert!(parse_target_info(&[8, 0, 0]).is_err());
    }

    #[test]
    fn writes_are_chunked_and_final_payload_is_padded() {
        let mut transport = MockTransport::default();
        let data = [0x5a; WRITE_PAYLOAD_SIZE * 2 + 5];
        Client::new(&mut transport)
            .write_memory(0x1000, &data)
            .unwrap();
        assert_eq!(transport.sent.len(), 3);
        let first = &transport.sent[0].1;
        assert_eq!(first.len(), COMMAND_BUFFER_SIZE);
        assert_eq!(get_u32(first, 8), WRITE_PAYLOAD_SIZE as u32);
        let second = &transport.sent[1].1;
        assert_eq!(second.len(), COMMAND_BUFFER_SIZE);
        assert_eq!(get_u32(second, 4), 0x1000 + WRITE_PAYLOAD_SIZE as u32);
        assert_eq!(get_u32(second, 8), WRITE_PAYLOAD_SIZE as u32);
        let third = &transport.sent[2].1;
        assert_eq!(third.len(), 20);
        assert_eq!(get_u32(third, 4), 0x1000 + (WRITE_PAYLOAD_SIZE * 2) as u32);
        assert_eq!(get_u32(third, 8), 8);
        assert_eq!(&third[12..17], &[0x5a; 5]);
        assert_eq!(&third[17..20], &[0, 0, 0]);
    }

    #[test]
    fn fast_download_pads_only_the_trailer() {
        let mut transport = MockTransport::default();
        Client::new(&mut transport)
            .fast_download(0x2000, &[1, 2, 3, 4, 5], false)
            .unwrap();
        let commands: Vec<u32> = transport
            .sent
            .iter()
            .map(|entry| get_u32(&entry.1, 0))
            .collect();
        assert_eq!(
            commands,
            [
                CMD_LZ_STREAM_START,
                CMD_LZ_DATA,
                CMD_LZ_DATA,
                CMD_LZ_STREAM_START
            ]
        );
        assert_eq!(get_u32(&transport.sent[2].1, 4), 4);
        assert_eq!(&transport.sent[2].1[8..12], &[5, 0, 0, 0]);
        assert_eq!(get_u32(&transport.sent[3].1, 4), 0);
    }

    #[test]
    fn lz_rejects_unaligned_data_and_done_is_terminal() {
        let mut transport = MockTransport::default();
        let mut client = Client::new(&mut transport);
        assert_eq!(
            client.lz_data(&[1, 2, 3]),
            Err(Error::Encode(EncodeError::UnalignedLzData))
        );
        assert!(client.done().unwrap());
        assert!(!client.done().unwrap());
        assert_eq!(client.target_info(), Err(Error::Done));
        assert_eq!(transport.sent.len(), 1);
        assert_eq!(transport.sent[0].1, encode_done());
    }

    #[test]
    fn soc_register_commands_have_reference_layouts() {
        assert_eq!(
            encode_read_soc_register(0x1234),
            [6, 0, 0, 0, 0x34, 0x12, 0, 0]
        );
        assert_eq!(
            encode_write_soc_register(0x1234, 0x5678),
            [7, 0, 0, 0, 0x34, 0x12, 0, 0, 0x78, 0x56, 0, 0]
        );
    }

    #[test]
    fn address_overflow_is_rejected_before_transfer() {
        let mut transport = MockTransport::default();
        let mut client = Client::new(&mut transport);
        let mut byte = [0];
        assert_eq!(
            client.read_memory(u32::MAX, &mut byte),
            Err(Error::AddressOverflow)
        );
        assert_eq!(
            client.write_memory(u32::MAX, &[1]),
            Err(Error::AddressOverflow)
        );
        assert!(client.transport.sent.is_empty());
    }

    #[test]
    fn short_target_response_is_an_error() {
        let mut transport = MockTransport::default();
        transport.responses.push(vec![8, 0, 0, 0]);
        assert_eq!(
            Client::new(&mut transport).target_info(),
            Err(Error::ShortRead {
                expected: 12,
                actual: 4
            })
        );
    }
}
