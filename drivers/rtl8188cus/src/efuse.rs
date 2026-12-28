//! Bounded, read-only eFuse access and logical-map reconstruction.
//!
//! The controller is at `0x0030`. A read selects a physical byte address,
//! issues the read command, polls the done bit, and reads the data byte. The
//! write command is never emitted. Power, isolation and programming voltage
//! registers are not written here; the caller must complete power-up and enable
//! the eFuse read path first. The initial checks report missing function or
//! clock enables instead of changing them.
//!
//! Physical packets contain a section/word-enable header followed by two bytes
//! for each enabled 16-bit word. Sixteen sections of eight bytes form the
//! 128-byte logical map. Extended headers and repeated sections are accepted;
//! invalid section numbers and packets crossing the 512-byte physical limit are
//! rejected. The board type at logical offset `0x79`, bits 7..5, selects the
//! standard or high-power PHY profile.
//!
//! Public factual references, Linux v6.12 commit
//! `adc218676eef25575469234709c2d87185ca223a`:
//! - [eFuse controller and packet format](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/drivers/net/wireless/realtek/rtlwifi/efuse.c)
//! - [eFuse map constants](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/drivers/net/wireless/realtek/rtlwifi/efuse.h)
//! - [RTL8192C register fields](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/drivers/net/wireless/realtek/rtlwifi/rtl8192ce/reg.h)
//! - [RTL8192CU board-type handling](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/drivers/net/wireless/realtek/rtlwifi/rtl8192cu/hw.c)
//! - [RTL8192CU board types](https://github.com/torvalds/linux/blob/adc218676eef25575469234709c2d87185ca223a/drivers/net/wireless/realtek/rtlwifi/rtl8192cu/hw.h)

use crate::firmware::{Progress, Registers};

pub const LOGICAL_MAP_LEN: usize = 128;
pub const PHYSICAL_MAP_LEN: usize = 512;

const SYS_FUNC_EN: u16 = 0x0002;
const SYS_CLKR: u16 = 0x0008;
const EFUSE_DATA: u16 = 0x0030;
const EFUSE_ADDRESS_LOW: u16 = 0x0031;
const EFUSE_ADDRESS_HIGH: u16 = 0x0032;
const EFUSE_COMMAND: u16 = 0x0033;

const FEN_ELDR: u16 = 1 << 12;
const LOADER_CLK_EN: u16 = 1 << 5;
const ANA8M: u16 = 1 << 1;
const REQUIRED_CLOCKS: u16 = LOADER_CLK_EN | ANA8M;
const READ_COMMAND: u8 = 0x72;
const READ_DONE: u8 = 0x80;
const MAX_POLLS: u8 = 100;
const RF_OPTION1: usize = 0x79;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BoardType {
    Dongle,
    HighPowerDongle,
    MiniCard,
    Solo,
    Combo,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PhyProfile {
    Standard,
    HighPower,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MapError {
    Length,
    InvalidSignature(u16),
    UnknownBoardType(u8),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Map {
    bytes: [u8; LOGICAL_MAP_LEN],
}

impl Map {
    /// Copy an already reconstructed logical map.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, MapError> {
        if bytes.len() != LOGICAL_MAP_LEN {
            return Err(MapError::Length);
        }
        let mut map = Self::blank();
        map.bytes.copy_from_slice(bytes);
        Ok(map)
    }

    fn blank() -> Self {
        Self {
            bytes: [0xff; LOGICAL_MAP_LEN],
        }
    }

    pub fn bytes(&self) -> &[u8; LOGICAL_MAP_LEN] {
        &self.bytes
    }

    pub fn board_type(&self) -> Result<BoardType, MapError> {
        let signature = u16::from_le_bytes([self.bytes[0], self.bytes[1]]);
        if signature != 0x8129 {
            return Err(MapError::InvalidSignature(signature));
        }
        match (self.bytes[RF_OPTION1] & 0xe0) >> 5 {
            0 => Ok(BoardType::Dongle),
            1 => Ok(BoardType::HighPowerDongle),
            2 => Ok(BoardType::MiniCard),
            3 => Ok(BoardType::Solo),
            4 => Ok(BoardType::Combo),
            value => Err(MapError::UnknownBoardType(value)),
        }
    }

    pub fn phy_profile(&self) -> Result<PhyProfile, MapError> {
        match self.board_type()? {
            BoardType::HighPowerDongle => Ok(PhyProfile::HighPower),
            _ => Ok(PhyProfile::Standard),
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Transport(E),
    PowerRequired {
        register: u16,
        mask: u16,
        value: u16,
    },
    Timeout {
        address: u16,
        value: u8,
    },
    MalformedMap {
        address: u16,
    },
    MapTooLong,
    /// The reader is terminal after any error; create a new reader to retry.
    Failed,
}

#[derive(Clone, Copy)]
enum ReadFor {
    Header,
    Extended,
    Data,
}

#[derive(Clone, Copy)]
enum Stage {
    CheckFunction,
    CheckClock,
    AddressLow,
    AddressHighRead,
    AddressHighWrite,
    ReadCommand,
    Poll,
    Data,
    Process,
    Done,
    Failed,
}

/// A nonblocking physical-to-logical eFuse reader.
///
/// Call `step` after each returned delay. `Progress::Pending` means that the
/// next register operation can be issued immediately. The map is available
/// only after `Progress::Ready`; after an error, discard the reader.
pub struct ReadMap {
    map: Map,
    stage: Stage,
    read_for: ReadFor,
    physical: u16,
    polls: u8,
    value: u8,
    high: u8,
    header: u8,
    section: u8,
    word_enable: u8,
    word: u8,
    byte: u8,
    complete: bool,
}

impl ReadMap {
    pub fn new() -> Self {
        Self {
            map: Map::blank(),
            stage: Stage::CheckFunction,
            read_for: ReadFor::Header,
            physical: 0,
            polls: 0,
            value: 0,
            high: 0,
            header: 0,
            section: 0,
            word_enable: 0,
            word: 0,
            byte: 0,
            complete: false,
        }
    }

    pub fn step<R: Registers>(&mut self, io: &mut R) -> Result<Progress, Error<R::Error>> {
        let result = self.advance(io);
        if result.is_err() {
            self.stage = Stage::Failed;
        }
        result
    }

    pub fn map(&self) -> Option<&Map> {
        if self.complete {
            Some(&self.map)
        } else {
            None
        }
    }

    fn advance<R: Registers>(&mut self, io: &mut R) -> Result<Progress, Error<R::Error>> {
        match self.stage {
            Stage::CheckFunction => {
                let mut bytes = [0; 2];
                io.read(SYS_FUNC_EN, &mut bytes).map_err(Error::Transport)?;
                let value = u16::from_le_bytes(bytes);
                if value & FEN_ELDR == 0 {
                    return Err(Error::PowerRequired {
                        register: SYS_FUNC_EN,
                        mask: FEN_ELDR,
                        value,
                    });
                }
                self.stage = Stage::CheckClock;
                Ok(Progress::Pending)
            }
            Stage::CheckClock => {
                let mut bytes = [0; 2];
                io.read(SYS_CLKR, &mut bytes).map_err(Error::Transport)?;
                let value = u16::from_le_bytes(bytes);
                let missing = REQUIRED_CLOCKS & !value;
                if missing != 0 {
                    return Err(Error::PowerRequired {
                        register: SYS_CLKR,
                        mask: missing,
                        value,
                    });
                }
                self.request_read(ReadFor::Header)
            }
            Stage::AddressLow => {
                io.write(EFUSE_ADDRESS_LOW, &[self.physical as u8])
                    .map_err(Error::Transport)?;
                self.stage = Stage::AddressHighRead;
                Ok(Progress::Pending)
            }
            Stage::AddressHighRead => {
                let mut bytes = [0];
                io.read(EFUSE_ADDRESS_HIGH, &mut bytes)
                    .map_err(Error::Transport)?;
                self.high = bytes[0];
                self.stage = Stage::AddressHighWrite;
                Ok(Progress::Pending)
            }
            Stage::AddressHighWrite => {
                let high = (self.high & 0xfc) | ((self.physical >> 8) as u8 & 0x03);
                io.write(EFUSE_ADDRESS_HIGH, &[high])
                    .map_err(Error::Transport)?;
                self.stage = Stage::ReadCommand;
                Ok(Progress::Pending)
            }
            Stage::ReadCommand => {
                io.write(EFUSE_COMMAND, &[READ_COMMAND])
                    .map_err(Error::Transport)?;
                self.polls = 0;
                self.stage = Stage::Poll;
                Ok(Progress::Pending)
            }
            Stage::Poll => {
                let mut bytes = [0];
                io.read(EFUSE_COMMAND, &mut bytes)
                    .map_err(Error::Transport)?;
                if bytes[0] & READ_DONE != 0 {
                    self.stage = Stage::Data;
                    return Ok(Progress::Pending);
                }
                if self.polls == MAX_POLLS - 1 {
                    return Err(Error::Timeout {
                        address: self.physical,
                        value: bytes[0],
                    });
                }
                self.polls += 1;
                Ok(Progress::WaitMillis(1))
            }
            Stage::Data => {
                let mut bytes = [0];
                io.read(EFUSE_DATA, &mut bytes).map_err(Error::Transport)?;
                self.value = bytes[0];
                self.physical += 1;
                self.stage = Stage::Process;
                Ok(Progress::Pending)
            }
            Stage::Process => match self.read_for {
                ReadFor::Header => self.process_header(),
                ReadFor::Extended => self.process_extended(),
                ReadFor::Data => self.process_data(),
            },
            Stage::Done => {
                self.complete = true;
                Ok(Progress::Ready)
            }
            Stage::Failed => Err(Error::Failed),
        }
    }

    fn request_read<E>(&mut self, read_for: ReadFor) -> Result<Progress, Error<E>> {
        if self.physical >= PHYSICAL_MAP_LEN as u16 {
            return Err(Error::MapTooLong);
        }
        self.read_for = read_for;
        self.stage = Stage::AddressLow;
        Ok(Progress::Pending)
    }

    fn process_header<E>(&mut self) -> Result<Progress, Error<E>> {
        if self.value == 0xff {
            self.stage = Stage::Done;
            return Ok(Progress::Pending);
        }
        if self.value & 0x1f == 0x0f {
            self.header = self.value;
            return self.request_read(ReadFor::Extended);
        }
        self.section = self.value >> 4;
        self.word_enable = self.value & 0x0f;
        self.start_packet()
    }

    fn process_extended<E>(&mut self) -> Result<Progress, Error<E>> {
        let address = self.physical.saturating_sub(1);
        if self.value & 0x0f == 0x0f {
            return self.request_read(ReadFor::Header);
        }
        let section = ((self.value & 0xf0) >> 1) | ((self.header & 0xe0) >> 5);
        if section >= 16 {
            return Err(Error::MalformedMap { address });
        }
        self.section = section;
        self.word_enable = self.value & 0x0f;
        self.start_packet()
    }

    fn start_packet<E>(&mut self) -> Result<Progress, Error<E>> {
        let mut words = 0usize;
        for word in 0..4 {
            if self.word_enable & (1 << word) == 0 {
                words += 1;
            }
        }
        let end = (self.physical as usize).checked_add(words * 2);
        if end.map_or(true, |end| end > PHYSICAL_MAP_LEN) {
            return Err(Error::MalformedMap {
                address: self.physical,
            });
        }
        self.word = 0;
        self.byte = 0;
        self.next_data_or_header()
    }

    fn next_data_or_header<E>(&mut self) -> Result<Progress, Error<E>> {
        while self.word < 4 {
            if self.word_enable & (1 << self.word) == 0 {
                return self.request_read(ReadFor::Data);
            }
            self.word += 1;
            self.byte = 0;
        }
        self.request_read(ReadFor::Header)
    }

    fn process_data<E>(&mut self) -> Result<Progress, Error<E>> {
        let offset = self.section as usize * 8 + self.word as usize * 2 + self.byte as usize;
        self.map.bytes[offset] = self.value;
        if self.byte == 0 {
            self.byte = 1;
        } else {
            self.byte = 0;
            self.word += 1;
        }
        self.next_data_or_header()
    }
}

impl Default for ReadMap {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake {
        physical: [u8; PHYSICAL_MAP_LEN],
        function: u16,
        clock: u16,
        address_low: u8,
        address_high: u8,
        control: u8,
        busy: u8,
        busy_limit: u8,
        commands: usize,
        fail_data: bool,
    }

    impl Fake {
        fn new(physical: [u8; PHYSICAL_MAP_LEN]) -> Self {
            Self {
                physical,
                function: FEN_ELDR,
                clock: REQUIRED_CLOCKS,
                address_low: 0,
                address_high: 0,
                control: READ_DONE,
                busy: 0,
                busy_limit: 0,
                commands: 0,
                fail_data: false,
            }
        }

        fn address(&self) -> usize {
            (((self.address_high & 0x03) as usize) << 8) | self.address_low as usize
        }
    }

    impl Registers for Fake {
        type Error = ();

        fn read(&mut self, register: u16, bytes: &mut [u8]) -> Result<(), ()> {
            match register {
                SYS_FUNC_EN => {
                    assert_eq!(bytes.len(), 2);
                    bytes.copy_from_slice(&self.function.to_le_bytes());
                }
                SYS_CLKR => {
                    assert_eq!(bytes.len(), 2);
                    bytes.copy_from_slice(&self.clock.to_le_bytes());
                }
                EFUSE_ADDRESS_HIGH => {
                    assert_eq!(bytes.len(), 1);
                    bytes[0] = self.address_high;
                }
                EFUSE_COMMAND => {
                    assert_eq!(bytes.len(), 1);
                    if self.busy == 0 {
                        self.control = READ_DONE;
                    } else {
                        self.busy -= 1;
                        self.control = 0;
                    }
                    bytes[0] = self.control;
                }
                EFUSE_DATA => {
                    assert_eq!(bytes.len(), 1);
                    if self.fail_data {
                        return Err(());
                    }
                    let address = self.address();
                    assert!(address < PHYSICAL_MAP_LEN);
                    bytes[0] = self.physical[address];
                }
                _ => return Err(()),
            }
            Ok(())
        }

        fn write(&mut self, register: u16, bytes: &[u8]) -> Result<(), ()> {
            match register {
                EFUSE_ADDRESS_LOW => {
                    assert_eq!(bytes.len(), 1);
                    self.address_low = bytes[0];
                }
                EFUSE_ADDRESS_HIGH => {
                    assert_eq!(bytes.len(), 1);
                    self.address_high = bytes[0];
                }
                EFUSE_COMMAND => {
                    assert_eq!(bytes, &[READ_COMMAND]);
                    self.control = 0;
                    self.busy = self.busy_limit;
                    self.commands += 1;
                }
                _ => panic!("unexpected register write"),
            }
            Ok(())
        }
    }

    fn run(reader: &mut ReadMap, fake: &mut Fake) -> Result<Progress, Error<()>> {
        for _ in 0..100_000 {
            match reader.step(fake) {
                Ok(Progress::Ready) => return Ok(Progress::Ready),
                Ok(Progress::Pending | Progress::WaitMillis(_)) => {}
                Err(error) => return Err(error),
            }
        }
        panic!("eFuse read did not finish");
    }

    #[test]
    fn reconstructs_normal_and_extended_packets_and_selects_profile() {
        let mut physical = [0xff; PHYSICAL_MAP_LEN];
        physical[..13].copy_from_slice(&[
            0x0c, 0x29, 0x81, 3, 4, // section 0, words 0 and 1
            0x4f, 0x0e, 0xaa, 0xbb, // extended header, section 2, word 0
            0xfe, 0xff, 0x20, // section 15, RF option 1 = high power
            0xff,
        ]);
        let mut fake = Fake::new(physical);
        fake.busy_limit = 2;
        let mut reader = ReadMap::new();

        assert_eq!(run(&mut reader, &mut fake), Ok(Progress::Ready));
        let map = reader.map().unwrap();
        assert_eq!(&map.bytes()[..4], &[0x29, 0x81, 3, 4]);
        assert_eq!(&map.bytes()[16..18], &[0xaa, 0xbb]);
        assert_eq!(map.board_type(), Ok(BoardType::HighPowerDongle));
        assert_eq!(map.phy_profile(), Ok(PhyProfile::HighPower));
        assert!(fake.commands >= 13);
    }

    #[test]
    fn skips_extended_header_padding() {
        let mut physical = [0xff; PHYSICAL_MAP_LEN];
        physical[..3].copy_from_slice(&[0x0f, 0x0f, 0xff]);
        let mut fake = Fake::new(physical);
        let mut reader = ReadMap::new();

        assert_eq!(run(&mut reader, &mut fake), Ok(Progress::Ready));
        assert_eq!(reader.map().unwrap().bytes(), &[0xff; LOGICAL_MAP_LEN]);
        assert_eq!(fake.commands, 3);
    }

    #[test]
    fn rejects_an_extended_section_outside_the_logical_map() {
        let mut physical = [0xff; PHYSICAL_MAP_LEN];
        physical[0] = 0xef;
        physical[1] = 0x2e;
        let mut fake = Fake::new(physical);
        let mut reader = ReadMap::new();

        assert!(matches!(
            run(&mut reader, &mut fake),
            Err(Error::MalformedMap { address: 1 })
        ));
        assert!(reader.map().is_none());
        assert_eq!(reader.step(&mut fake), Err(Error::Failed));
    }

    #[test]
    fn rejects_a_packet_that_crosses_the_physical_limit() {
        let mut fake = Fake::new([0x10; PHYSICAL_MAP_LEN]);
        let mut reader = ReadMap::new();

        assert_eq!(
            run(&mut reader, &mut fake),
            Err(Error::MalformedMap { address: 505 })
        );
    }

    #[test]
    fn reports_a_missing_terminator_within_the_physical_limit() {
        let mut fake = Fake::new([0x1f; PHYSICAL_MAP_LEN]);
        let mut reader = ReadMap::new();

        assert_eq!(run(&mut reader, &mut fake), Err(Error::MapTooLong));
    }

    #[test]
    fn checks_power_before_controlling_the_reader() {
        let mut fake = Fake::new([0xff; PHYSICAL_MAP_LEN]);
        fake.function = 0;
        let mut reader = ReadMap::new();

        assert_eq!(
            run(&mut reader, &mut fake),
            Err(Error::PowerRequired {
                register: SYS_FUNC_EN,
                mask: FEN_ELDR,
                value: 0,
            })
        );
        assert_eq!(fake.commands, 0);
    }

    #[test]
    fn times_out_a_busy_controller_and_stops() {
        let mut fake = Fake::new([0xff; PHYSICAL_MAP_LEN]);
        fake.busy_limit = MAX_POLLS;
        let mut reader = ReadMap::new();

        assert_eq!(
            run(&mut reader, &mut fake),
            Err(Error::Timeout {
                address: 0,
                value: 0,
            })
        );
        assert_eq!(reader.step(&mut fake), Err(Error::Failed));
    }

    #[test]
    fn propagates_a_data_transport_failure() {
        let mut physical = [0xff; PHYSICAL_MAP_LEN];
        physical[..3].copy_from_slice(&[0x0e, 0x12, 0x34]);
        let mut fake = Fake::new(physical);
        fake.fail_data = true;
        let mut reader = ReadMap::new();

        assert_eq!(run(&mut reader, &mut fake), Err(Error::Transport(())));
        assert_eq!(reader.step(&mut fake), Err(Error::Failed));
    }

    #[test]
    fn validates_logical_length_and_board_type() {
        let mut bytes = [0xff; LOGICAL_MAP_LEN];
        bytes[RF_OPTION1] = 0;
        assert_eq!(
            Map::from_bytes(&bytes).unwrap().board_type(),
            Err(MapError::InvalidSignature(0xffff))
        );
        bytes[..2].copy_from_slice(&0x8129u16.to_le_bytes());
        let map = Map::from_bytes(&bytes).unwrap();
        assert_eq!(map.board_type(), Ok(BoardType::Dongle));
        assert_eq!(map.phy_profile(), Ok(PhyProfile::Standard));

        bytes[RF_OPTION1] = 0xe0;
        let map = Map::from_bytes(&bytes).unwrap();
        assert_eq!(map.board_type(), Err(MapError::UnknownBoardType(7)));
        assert_eq!(Map::from_bytes(&bytes[..127]), Err(MapError::Length));
    }
}
