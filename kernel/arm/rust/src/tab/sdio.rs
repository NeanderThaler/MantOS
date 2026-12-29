//! SDIO: I/O commands to a card that is not memory, such as the Wi-Fi chip, on a
//! controller of [`super::sdmmc::dwmmc`].

use super::sdmmc::dwmmc::{Data, DwMmc, MmcError, Response};
use super::Registers;

/// The card side of a controller.
pub trait Host {
    fn command(&mut self, command: u8, argument: u32, response: Response) -> Result<u32, MmcError>;
    /// `data` in blocks of `block_size` bytes, of which its length is a multiple.
    fn transfer(
        &mut self,
        command: u8,
        argument: u32,
        block_size: usize,
        data: Data<'_>,
    ) -> Result<u32, MmcError>;
    fn micros(&mut self) -> u32;
}

impl<R: Registers, C: FnMut() -> u32> Host for DwMmc<R, C> {
    fn command(&mut self, command: u8, argument: u32, response: Response) -> Result<u32, MmcError> {
        DwMmc::command(self, command, argument, response)
    }

    fn transfer(
        &mut self,
        command: u8,
        argument: u32,
        block_size: usize,
        data: Data<'_>,
    ) -> Result<u32, MmcError> {
        DwMmc::transfer(self, command, argument, block_size, data, |response| {
            response & R5_ERRORS == 0
        })
    }

    fn micros(&mut self) -> u32 {
        DwMmc::micros(self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Mmc(MmcError),
    /// The card refused an I/O command; these are its flags.
    Refused(u32),
    /// The card did not become ready in time.
    NotReady,
    /// The function is not present in this card's block-size table.
    InvalidFunction,
}

impl From<MmcError> for Error {
    fn from(error: MmcError) -> Self {
        Error::Mmc(error)
    }
}

/// CRC error, illegal command, general error, bad function number, out of range.
const R5_ERRORS: u32 = 0xcb00;
const IO_SEND_OP_COND: u8 = 5;
const SEND_RELATIVE_ADDRESS: u8 = 3;
const SELECT_CARD: u8 = 7;
const IO_DIRECT: u8 = 52;
const IO_EXTENDED: u8 = 53;
const WRITE: u32 = 1 << 31;
const BLOCK_MODE: u32 = 1 << 27;
const INCREMENT: u32 = 1 << 26;
/// Bytes of a CMD53 without block mode, and blocks of one with it.
const MAX_BYTES: usize = 512;
const MAX_BLOCKS: usize = 511;
const VOLTAGE_3V3: u32 = 0x0030_0000;
const OCR_READY: u32 = 1 << 31;
const TIMEOUT_MICROS: u32 = 1_000_000;
// Card common control registers, in function 0.
const IO_ENABLE: u32 = 0x02;
const IO_READY: u32 = 0x03;
const IO_ABORT: u32 = 0x06;
const IO_RESET: u8 = 1 << 3;
const BUS_INTERFACE: u32 = 0x07;
const WIDTH_MASK: u8 = 3;
const FOUR_LINES: u8 = 2;
/// Offset of a function's block size in its registers, at `0x100 * function`.
const BLOCK_SIZE: u32 = 0x10;

fn address_bits(function: u32, address: u32) -> u32 {
    function << 28 | (address & 0x1_ffff) << 9
}

pub struct Sdio<H> {
    pub host: H,
    /// Per function; zero until set, then block mode is used for long transfers.
    block_sizes: [usize; 3],
}

impl<H: Host> Sdio<H> {
    pub fn new(host: H) -> Self {
        Self {
            host,
            block_sizes: [0; 3],
        }
    }

    /// Resets the card and selects it. Returns the number of I/O functions.
    pub fn init(&mut self) -> Result<u32, Error> {
        // Fails on a card that has just been powered on, which needs no reset.
        let _ = self.write_byte(0, IO_ABORT, IO_RESET);
        let _ = self.host.command(0, 0, Response::None);
        self.host.command(IO_SEND_OP_COND, 0, Response::Unchecked)?;
        let start = self.host.micros();
        let conditions = loop {
            let conditions =
                self.host
                    .command(IO_SEND_OP_COND, VOLTAGE_3V3, Response::Unchecked)?;
            if conditions & OCR_READY != 0 {
                break conditions;
            }
            if self.host.micros().wrapping_sub(start) > TIMEOUT_MICROS {
                return Err(Error::NotReady);
            }
        };
        let address = self
            .host
            .command(SEND_RELATIVE_ADDRESS, 0, Response::Short)?
            & 0xffff_0000;
        self.host.command(SELECT_CARD, address, Response::Short)?;
        Ok(conditions >> 28 & 7)
    }

    /// Turns a function on and waits until it is ready.
    pub fn enable(&mut self, function: u32) -> Result<(), Error> {
        self.enable_within(function, TIMEOUT_MICROS)
    }

    pub fn enable_within(&mut self, function: u32, micros: u32) -> Result<(), Error> {
        let enabled = self.read_byte(0, IO_ENABLE)?;
        self.write_byte(0, IO_ENABLE, enabled | 1 << function)?;
        let start = self.host.micros();
        while self.read_byte(0, IO_READY)? & 1 << function == 0 {
            if self.host.micros().wrapping_sub(start) > micros {
                return Err(Error::NotReady);
            }
        }
        Ok(())
    }

    pub fn read_byte(&mut self, function: u32, address: u32) -> Result<u8, Error> {
        self.direct(address_bits(function, address))
    }

    pub fn write_byte(&mut self, function: u32, address: u32, value: u8) -> Result<(), Error> {
        self.direct(WRITE | address_bits(function, address) | u32::from(value))
            .map(drop)
    }

    fn direct(&mut self, argument: u32) -> Result<u8, Error> {
        let response = self.host.command(IO_DIRECT, argument, Response::Short)?;
        if response & R5_ERRORS != 0 {
            return Err(Error::Refused(response));
        }
        Ok(response as u8)
    }

    /// Uses four data lines on the card; the controller has to follow.
    pub fn set_four_lines(&mut self) -> Result<(), Error> {
        let bus = self.read_byte(0, BUS_INTERFACE)?;
        self.write_byte(0, BUS_INTERFACE, bus & !WIDTH_MASK | FOUR_LINES)
    }

    pub fn set_block_size(&mut self, function: u32, size: usize) -> Result<(), Error> {
        if function as usize >= self.block_sizes.len() {
            return Err(Error::InvalidFunction);
        }
        let register = 0x100 * function + BLOCK_SIZE;
        self.write_byte(0, register, size as u8)?;
        self.write_byte(0, register + 1, (size >> 8) as u8)?;
        self.block_sizes[function as usize] = size;
        Ok(())
    }

    /// Reads from increasing addresses.
    pub fn read(&mut self, function: u32, address: u32, data: &mut [u8]) -> Result<(), Error> {
        self.extended(function, address, INCREMENT, Data::Read(data))
    }

    /// Reads from a FIFO at one address.
    pub fn read_fifo(&mut self, function: u32, address: u32, data: &mut [u8]) -> Result<(), Error> {
        self.extended(function, address, 0, Data::Read(data))
    }

    /// Writes to increasing addresses.
    pub fn write(&mut self, function: u32, address: u32, data: &[u8]) -> Result<(), Error> {
        self.extended(function, address, INCREMENT | WRITE, Data::Write(data))
    }

    /// CMD53, as whole blocks while there are more than 512 bytes, then the rest.
    fn extended(
        &mut self,
        function: u32,
        mut address: u32,
        flags: u32,
        mut data: Data<'_>,
    ) -> Result<(), Error> {
        let block = self
            .block_sizes
            .get(function as usize)
            .copied()
            .unwrap_or(0);
        while !data.is_empty() {
            let (length, block_size, count) = if block != 0 && data.len() > MAX_BYTES {
                let blocks = (data.len() / block).min(MAX_BLOCKS);
                (blocks * block, block, BLOCK_MODE | blocks as u32)
            } else {
                let length = data.len().min(MAX_BYTES);
                (length, length, length as u32 & 0x1ff)
            };
            let (part, rest) = data.split_at(length);
            data = rest;
            let argument = address_bits(function, address) | flags | count;
            self.host
                .transfer(IO_EXTENDED, argument, block_size, part)?;
            if flags & INCREMENT != 0 {
                address += length as u32;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use std::vec::Vec;

    use super::*;

    #[derive(Default)]
    struct Card {
        commands: Vec<(u8, u32)>,
        answers: Vec<u32>,
        /// Block size and length of each data transfer.
        blocks: Vec<(usize, usize)>,
        now: u32,
    }

    impl Host for Card {
        fn command(&mut self, command: u8, argument: u32, _: Response) -> Result<u32, MmcError> {
            self.commands.push((command, argument));
            Ok(if self.answers.is_empty() {
                0
            } else {
                self.answers.remove(0)
            })
        }

        fn transfer(
            &mut self,
            command: u8,
            argument: u32,
            block_size: usize,
            data: Data<'_>,
        ) -> Result<u32, MmcError> {
            self.commands.push((command, argument));
            self.blocks.push((block_size, data.len()));
            Ok(0)
        }

        fn micros(&mut self) -> u32 {
            self.now += 1000;
            self.now
        }
    }

    #[test]
    fn selects_the_card_once_it_is_ready() {
        let card = Card {
            answers: std::vec![0, 0, 0, 0x20ff_ff00, 0xa0ff_ff00, 0x0001_0000],
            ..Card::default()
        };
        let mut sdio = Sdio::new(card);
        assert_eq!(sdio.init(), Ok(2));
        assert_eq!(sdio.host.commands.last(), Some(&(7, 0x0001_0000)));
    }

    #[test]
    fn a_card_that_never_becomes_ready_is_given_up() {
        let mut sdio = Sdio::new(Card::default());
        assert_eq!(sdio.init(), Err(Error::NotReady));
    }

    #[test]
    fn splits_long_transfers_into_blocks_and_a_rest() {
        let mut sdio = Sdio::new(Card::default());
        sdio.set_block_size(1, 64).unwrap();
        sdio.host.commands.clear();
        sdio.write(1, 0x8000, &[0; 1300]).unwrap();
        sdio.read_fifo(1, 0x8000, &mut [0; 600]).unwrap();
        assert_eq!(
            sdio.host.blocks,
            [(64, 1280), (20, 20), (64, 576), (24, 24)]
        );
        let write = |address: u32, rest| 0x9400_0000 | address << 9 | rest;
        let read = |rest: u32| 0x1000_0000 | 0x8000 << 9 | rest;
        let arguments: Vec<u32> = sdio.host.commands.iter().map(|command| command.1).collect();
        assert_eq!(
            arguments,
            [
                write(0x8000, 0x0800_0000 | 20),
                write(0x8500, 20),
                read(0x0800_0000 | 9),
                read(24),
            ]
        );
    }

    #[test]
    fn rejects_an_unknown_function_before_writing_registers() {
        let mut sdio = Sdio::new(Card::default());
        assert_eq!(sdio.set_block_size(3, 64), Err(Error::InvalidFunction));
        assert!(sdio.host.commands.is_empty());
    }

    #[test]
    fn encodes_byte_and_block_access_and_reports_refusals() {
        let mut sdio = Sdio::new(Card::default());
        sdio.write_byte(1, 0x1000e, 0x28).unwrap();
        sdio.read(1, 0x8000, &mut [0; 4]).unwrap();
        assert_eq!(sdio.host.commands, [(52, 0x9200_1c28), (53, 0x1500_0004)]);
        sdio.host.answers.push(0x0100);
        assert_eq!(sdio.read_byte(1, 0), Err(Error::Refused(0x0100)));
    }
}
