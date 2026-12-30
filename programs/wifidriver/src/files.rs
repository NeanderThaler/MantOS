//! The firmware of the stick, which the owner puts on the system's disk. It is
//! not part of MantOS.

use mantos_sdk as sdk;
use qca9377::boot::{self, Firmware, BOARD_FILE_BYTES, PACKED_BOARD_BYTES};

pub const FIRMWARE: &str = "/MantOS/firmware/qca9377/firmware.bin";
pub const BOARD: &str = "/MantOS/firmware/qca9377/board.bin";
/// The most bytes of a firmware file.
const FIRMWARE_ROOM: usize = 1024 * 1024;

pub enum Error {
    Missing(&'static str),
    /// Not the size or the format which it must have.
    Wrong(&'static str),
    Memory,
}

pub struct Files {
    firmware: &'static [u8],
    pub board: &'static [u8],
    pub trial_identity: bool,
}

impl Files {
    pub fn firmware(&self) -> Option<Firmware<'static>> {
        Firmware::parse(self.firmware)
    }

    fn matches_digest(bytes: &[u8], hex: &[u8; 64]) -> bool {
        let mut h = mantos_core::sha256::Sha256::new();
        h.update(bytes);
        let digits = b"0123456789abcdef";
        h.finish().iter().zip(hex.chunks_exact(2)).all(|(&byte, pair)| {
            pair == [digits[usize::from(byte >> 4)], digits[usize::from(byte & 15)]]
        })
    }
}

fn size(path: &'static str) -> Result<usize, Error> {
    let status = sdk::file_status(path).ok_or(Error::Missing(path))?;
    usize::try_from(status.size).map_err(|_| Error::Wrong(path))
}

fn read(
    path: &'static str,
    output: &mut [u8],
    beat: &mut dyn FnMut(),
) -> Result<(), Error> {
    let mut length = 0;
    while length < output.len() {
        // A slow disk must not look like a hung module.
        beat();
        let end = output.len().min(length + 64 * 1024);
        match sdk::read_file_range(path, length as u64, &mut output[length..end]) {
            Some(0) | None => return Err(Error::Missing(path)),
            Some(count) => length += count,
        }
    }
    Ok(())
}

/// Reads and checks both files. The memory is kept, so call this until it
/// succeeds and then no more.
pub fn load(beat: &mut dyn FnMut()) -> Result<Files, Error> {
    static mut RAW: [u8; BOARD_FILE_BYTES] = [0; BOARD_FILE_BYTES];
    static mut PACKED: [u8; PACKED_BOARD_BYTES] = [0; PACKED_BOARD_BYTES];
    let length = size(FIRMWARE)?;
    if length == 0 || length > FIRMWARE_ROOM {
        return Err(Error::Wrong(FIRMWARE));
    }
    if size(BOARD)? != BOARD_FILE_BYTES {
        return Err(Error::Wrong(BOARD));
    }
    // SAFETY: Only the one thread of the module reads the files, and only until
    // it has them.
    let (raw, packed) = unsafe {
        (&mut *core::ptr::addr_of_mut!(RAW), &mut *core::ptr::addr_of_mut!(PACKED))
    };
    read(BOARD, raw, beat)?;
    let packed_length = boot::pack(raw, packed).ok_or(Error::Wrong(BOARD))?;
    let memory = sdk::memory_map(length);
    let address = usize::try_from(memory).ok().filter(|&at| at != 0).ok_or(Error::Memory)?;
    // SAFETY: The mapping is new, this long and only used through this slice.
    let firmware = unsafe { core::slice::from_raw_parts_mut(address as *mut u8, length) };
    let checked = read(FIRMWARE, firmware, beat).and_then(|()| {
        Firmware::parse(firmware).map(|_| ()).ok_or(Error::Wrong(FIRMWARE))
    });
    if let Err(error) = checked {
        sdk::memory_unmap(address, length);
        return Err(error);
    }
    let trial_identity = Files::matches_digest(firmware, b"815ac0778524a4edf280041a34d66a5f556f69cbb821a42891f28dd05e88d5c4")
        && Files::matches_digest(raw, b"514ee534d06c9edfe556136879e7329c87e028e41beab11d73af05a964000553");
    Ok(Files { firmware, board: &packed[..packed_length], trial_identity })
}
