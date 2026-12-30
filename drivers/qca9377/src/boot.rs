//! Brings the bootloader of the QCA9377 to run the firmware, in the order of
//! `ath10k_core_start`: clock, settings, board data, calibration (OTP), image.

use super::bmi::{self, Client};
use super::transport::Transport;

/// QCA9377 hw1.1, what the bootloader of the AVM stick reports.
pub const TARGET_VERSION: u32 = 0x0502_0001;

/// Where OTP and firmware are loaded to.
const LOAD_ADDRESS: u32 = 0x1234;
/// The "host interest" words, through which the host configures the firmware.
const HOST_INTEREST: u32 = 0x0040_0800;
const HI_APP_HOST_INTEREST: u32 = 0x00;
const HI_OPTION_FLAG: u32 = 0x10;
const HI_SERIAL_ENABLE: u32 = 0x14;
const HI_BE: u32 = 0x44;
const HI_BOARD_DATA: u32 = 0x54;
const HI_BOARD_DATA_INITIALIZED: u32 = 0x58;
const HI_UART_TX_PIN: u32 = 0x80;
const HI_PWR_MGMT_PARAMS_EXT: u32 = 0xbc;
const HI_FW_SWAP: u32 = 0x104;
const BOARD_DATA_BYTES: usize = 8124;
const HTC_PROTOCOL_VERSION: u32 = 2;
/// One station-capable device; the reference driver asks for the AP mode.
const OPTIONS: u32 = 1 << 9 | 2 << 0xc | 1 << 3;
/// The PCI device ID of the QCA9377, which the firmware may check.
const CHIP_ID: u32 = 0x0042;

const RTC_SOC: u32 = 0x800;
const RTC_WMAC: u32 = 0x1000;
const CPU_CLOCK: u32 = RTC_SOC + 0x20;
const CORE_CLOCK_CONTROL: u32 = RTC_SOC + 0x114;
const BB_PLL_CONFIG: u32 = RTC_SOC + 0x2f4;
const EFUSE: u32 = RTC_SOC + 0x32c;
const PLL_CONTROL: u32 = RTC_WMAC + 0x14;
const PLL_SETTLE: u32 = RTC_WMAC + 0x18;
const RTC_SYNC_STATUS: u32 = RTC_WMAC + 0x244;
const PLL_INIT: u32 = 0x0040_4020;
const CPU_SPEED: u32 = 0x0040_4024;
const CORE_CLOCK_DIVIDER: u32 = 0x0040_4028;
const TARGET_HZ: u32 = 176_000_000;

/// PLL settings for each reference crystal: divider, fraction, settle time.
const CLOCKS: [(u32, u32, u32); 8] = [
    (0x0e, 0x2aaa8, 2400),
    (0x24, 0x2aaa8, 960),
    (0x1d, 0x15551, 1200),
    (0x1b, 0x4ec4, 1300),
    (0x12, 0x34b49, 1870),
    (0x12, 0x15551, 1920),
    (0x12, 0x26665, 2000),
    (0x1b, 0x4ec4, 2600),
];

/// The parts of a `firmware-*.bin` that are needed.
pub struct Firmware<'a> {
    pub image: &'a [u8],
    pub otp: &'a [u8],
    /// The calibration program reports a problem which this firmware does not mind.
    pub ignore_calibration_result: bool,
}

impl<'a> Firmware<'a> {
    /// A file is the magic and then elements of an ID, a length and the data,
    /// each padded to four bytes.
    pub fn parse(file: &'a [u8]) -> Option<Self> {
        let mut rest = file.strip_prefix(b"QCA-ATH10K\0")?.get(1..)?;
        let (mut image, mut otp) = (None, None);
        let mut features = 0;
        while rest.len() >= 8 {
            let id = u32::from_le_bytes(rest[0..4].try_into().ok()?);
            let length = u32::from_le_bytes(rest[4..8].try_into().ok()?) as usize;
            let data = rest.get(8..)?.get(..length)?;
            match id {
                2 => features = data.first().copied().unwrap_or(0),
                3 => image = Some(data),
                4 => otp = Some(data),
                _ => {}
            }
            rest = rest.get(8 + (length + 3 & !3)..).unwrap_or(&[]);
        }
        Some(Self {
            image: image?,
            otp: otp?,
            ignore_calibration_result: features & 1 << 7 != 0,
        })
    }
}

#[derive(Debug)]
pub enum Error<E> {
    Bmi(&'static str, bmi::Error<E>),
    Target(u32),
    Board,
    Clock,
    Calibration(u32),
}

struct Boot<'a, 'b, T: Transport> {
    bmi: &'b mut Client<'a, T>,
    step: &'static str,
}

impl<T: Transport> Boot<'_, '_, T> {
    fn fail(&self, error: bmi::Error<T::Error>) -> Error<T::Error> {
        Error::Bmi(self.step, error)
    }

    fn read(&mut self, address: u32) -> Result<u32, Error<T::Error>> {
        let mut word = [0; 4];
        self.bmi.read_memory(address, &mut word).map_err(|e| self.fail(e))?;
        Ok(u32::from_le_bytes(word))
    }

    fn write(&mut self, address: u32, value: u32) -> Result<(), Error<T::Error>> {
        self.bmi
            .write_memory(address, &value.to_le_bytes())
            .map_err(|e| self.fail(e))
    }

    fn register(&mut self, address: u32) -> Result<u32, Error<T::Error>> {
        self.bmi.read_soc_register(address).map_err(|e| self.fail(e))
    }

    fn set_register(
        &mut self,
        address: u32,
        clear: u32,
        set: u32,
    ) -> Result<(), Error<T::Error>> {
        let value = self.register(address)? & !clear | set;
        self.bmi
            .write_soc_register(address, value)
            .map_err(|e| self.fail(e))
    }

    fn wait_for_pll(&mut self) -> Result<(), Error<T::Error>> {
        for _ in 0..1000 {
            if self.register(RTC_SYNC_STATUS)? & 1 << 5 == 0 {
                return Ok(());
            }
        }
        Err(Error::Clock)
    }

    /// Runs the chip at full speed, which shortens the upload.
    fn clock(&mut self) -> Result<(), Error<T::Error>> {
        self.step = "clock";
        let crystal = (self.register(EFUSE)? >> 8 & 7) as usize;
        let (divider, fraction, settle) = CLOCKS[crystal];
        self.set_register(BB_PLL_CONFIG, 0x001f_ffff, fraction | 1 << 18)?;
        self.set_register(PLL_SETTLE, 0x7ff, settle)?;
        self.set_register(CORE_CLOCK_CONTROL, 7, 1)?;
        self.write(CORE_CLOCK_DIVIDER, 1)?;
        self.set_register(PLL_CONTROL, 0, divider | 1 << 18)?;
        self.wait_for_pll()?;
        self.set_register(PLL_CONTROL, 1 << 16, 0)?;
        self.wait_for_pll()?;
        self.set_register(CPU_CLOCK, 3, 1)?;
        self.set_register(PLL_CONTROL, 1 << 18, 0)?;
        self.write(PLL_INIT, 1)?;
        self.write(CPU_SPEED, TARGET_HZ)
    }

    fn configure(&mut self) -> Result<(), Error<T::Error>> {
        self.step = "settings";
        self.write(HOST_INTEREST + HI_APP_HOST_INTEREST, HTC_PROTOCOL_VERSION)?;
        let options = self.read(HOST_INTEREST + HI_OPTION_FLAG)?;
        self.write(HOST_INTEREST + HI_OPTION_FLAG, options | OPTIONS)?;
        self.write(HOST_INTEREST + HI_BE, 0)?;
        self.write(HOST_INTEREST + HI_FW_SWAP, 0)?;
        self.write(HOST_INTEREST + HI_PWR_MGMT_PARAMS_EXT, CHIP_ID)
    }

    /// The board data, and the program in the firmware file which merges it
    /// with what the chip was calibrated with in the factory.
    fn calibrate(&mut self, board: &[u8], firmware: &Firmware) -> Result<(), Error<T::Error>> {
        self.step = "board data";
        let mut address = self.read(HOST_INTEREST + HI_BOARD_DATA)?;
        let written = unpack(board, BOARD_DATA_BYTES, |bytes| {
            self.bmi.write_memory(address, bytes).map_err(|e| self.fail(e))?;
            address = address.wrapping_add(bytes.len() as u32);
            Ok(())
        })?;
        if written != BOARD_DATA_BYTES {
            return Err(Error::Board);
        }
        self.write(HOST_INTEREST + HI_BOARD_DATA_INITIALIZED, 1)?;
        self.step = "calibration";
        self.bmi
            .fast_download(LOAD_ADDRESS, firmware.otp, false)
            .map_err(|e| self.fail(e))?;
        match self.bmi.execute(LOAD_ADDRESS, 0).map_err(|e| self.fail(e))? {
            0 => Ok(()),
            _ if firmware.ignore_calibration_result => Ok(()),
            result => Err(Error::Calibration(result)),
        }
    }
}

/// The bytes of the board data of this chip.
pub const BOARD_FILE_BYTES: usize = BOARD_DATA_BYTES;
/// Room which [`pack`] needs at most for board data.
pub const PACKED_BOARD_BYTES: usize = BOARD_DATA_BYTES + BOARD_DATA_BYTES / 64 + 4;

/// Does what `pack.rs` does while the kernel is built: [`start`] takes the board
/// data in this form. Returns the length, or `None` if `output` is too small.
pub fn pack(data: &[u8], output: &mut [u8]) -> Option<usize> {
    let mut length = 0;
    let mut rest = data;
    while !rest.is_empty() {
        // Shorter runs than this would not pay for a record of their own.
        let run = rest.windows(3).position(|bytes| bytes == [0; 3]);
        let literals = run.unwrap_or(rest.len()).min(255);
        let zeros = rest[literals..].iter().take(255).take_while(|&&byte| byte == 0).count();
        let record = output.get_mut(length..length + 2 + literals)?;
        record[..2].copy_from_slice(&[literals as u8, zeros as u8]);
        record[2..].copy_from_slice(&rest[..literals]);
        length += record.len();
        rest = &rest[literals + zeros..];
    }
    Some(length)
}

/// Gives `write` the first `limit` bytes of data which `pack.rs` has packed, in
/// whole words, and returns how many there were.
fn unpack<E>(
    mut packed: &[u8],
    limit: usize,
    mut write: impl FnMut(&[u8]) -> Result<(), E>,
) -> Result<usize, E> {
    let mut bytes = [0; 128];
    let (mut used, mut written) = (0, 0);
    while let [literals, zeros, rest @ ..] = packed {
        let Some((literals, rest)) = rest.split_at_checked(*literals as usize) else {
            break;
        };
        packed = rest;
        let zeros = core::iter::repeat_n(0, *zeros as usize);
        for byte in literals.iter().copied().chain(zeros) {
            if written + used == limit {
                break;
            }
            bytes[used] = byte;
            used += 1;
            if used == bytes.len() {
                write(&bytes)?;
                written += used;
                used = 0;
            }
        }
    }
    if used != 0 {
        write(&bytes[..used])?;
    }
    Ok(written + used)
}

/// Uploads the firmware and starts it. It then announces itself over HTC.
/// Keep the BMI command buffers out of the USB probe's stack frame.
#[inline(never)]
pub fn start<T: Transport>(
    transport: &mut T,
    firmware: &Firmware,
    board: &[u8],
) -> Result<(), Error<T::Error>> {
    let mut bmi = Client::new(transport);
    let mut boot = Boot { bmi: &mut bmi, step: "target info" };
    let info = boot.bmi.target_info().map_err(|e| boot.fail(e))?;
    if info.version != TARGET_VERSION {
        return Err(Error::Target(info.version));
    }
    boot.clock()?;
    boot.configure()?;
    boot.calibrate(board, firmware)?;
    boot.step = "firmware";
    boot.bmi
        .fast_download(LOAD_ADDRESS, firmware.image, false)
        .map_err(|e| boot.fail(e))?;
    boot.step = "start";
    boot.write(HOST_INTEREST + HI_SERIAL_ENABLE, 0)?;
    boot.write(HOST_INTEREST + HI_UART_TX_PIN, 19)?;
    boot.bmi.done().map_err(|e| boot.fail(e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    mod build {
        use super::std::vec::Vec;
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/pack.rs"));
    }

    #[test]
    fn packed_board_data_unpacks_to_itself() {
        let mut data = Vec::from([7u8, 0, 0, 9]);
        data.resize(1000, 0);
        data.extend((0..600).map(|number| number as u8));
        data.extend_from_slice(&[0; 5]);
        let packed = build::pack(&data);
        assert!(packed.len() < 640);
        let mut output = [0; 640];
        let length = pack(&data, &mut output).unwrap();
        assert_eq!(output[..length], packed[..]);
        assert_eq!(pack(&data, &mut output[..100]), None);
        for limit in [data.len(), 1200, 4] {
            let mut unpacked = Vec::new();
            let written = unpack(&packed, limit, |bytes| {
                unpacked.extend_from_slice(bytes);
                Ok::<(), ()>(())
            });
            assert_eq!(written, Ok(limit));
            assert_eq!(unpacked, data[..limit]);
        }
        // A cut off file gives fewer bytes, which the caller refuses.
        let written = unpack(&packed[..3], data.len(), |_| Ok::<(), ()>(()));
        assert!(written.unwrap() < data.len());
    }
    #[test]
    fn a_firmware_file_gives_image_and_otp() {
        let mut file = Vec::from(&b"QCA-ATH10K\0\0"[..]);
        for (id, data) in [(4u32, &b"otp!x"[..]), (3, b"image")] {
            file.extend_from_slice(&id.to_le_bytes());
            file.extend_from_slice(&(data.len() as u32).to_le_bytes());
            file.extend_from_slice(data);
            file.resize(file.len() + 3 & !3, 0);
        }
        let firmware = Firmware::parse(&file).unwrap();
        assert_eq!(firmware.otp, b"otp!x");
        assert_eq!(firmware.image, b"image");
        assert!(!firmware.ignore_calibration_result);
        assert!(Firmware::parse(&file[..20]).is_none());
        assert!(Firmware::parse(b"other").is_none());
    }
}
