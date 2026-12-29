//! Headered images for the RTL8188C/RTL8192C USB firmware download window.

const HEADER_BYTES: usize = 32;
pub const PAGE_BYTES: usize = 4096;
const MAX_PAYLOAD_BYTES: usize = 4 * PAGE_BYTES;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Header,
    Signature,
    Length,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Image<'a> {
    pub version: u16,
    pub subversion: u8,
    payload: &'a [u8],
}

impl<'a> Image<'a> {
    pub fn parse(bytes: &'a [u8]) -> Result<Self, Error> {
        let (header, payload) = bytes.split_at_checked(HEADER_BYTES).ok_or(Error::Header)?;
        let signature = u16::from_le_bytes([header[0], header[1]]);
        if !matches!(signature & 0xfff0, 0x88c0 | 0x92c0) {
            return Err(Error::Signature);
        }
        let declared = usize::from(u16::from_le_bytes([header[12], header[13]]));
        if declared != payload.len() || !(1..=MAX_PAYLOAD_BYTES).contains(&declared) {
            return Err(Error::Length);
        }
        Ok(Self {
            version: u16::from_le_bytes([header[4], header[5]]),
            subversion: header[6],
            payload,
        })
    }

    pub fn pages(&self) -> core::slice::Chunks<'a, u8> {
        self.payload.chunks(PAGE_BYTES)
    }
}

const DOWNLOAD: u16 = 0x0080;
const PAGE_SELECT: u16 = DOWNLOAD + 2;
const WINDOW: u16 = 0x1000;
const ENABLE: u32 = 1 << 0;
const MCU_READY: u32 = 1 << 1;
const CHECKSUM_OK: u32 = 1 << 2;
const INIT_READY: u32 = 1 << 6;
const MAX_POLLS: u8 = 100;

/// Register I/O for an already powered and reset adapter.
pub trait Registers {
    type Error;

    fn read(&mut self, register: u16, bytes: &mut [u8]) -> Result<(), Self::Error>;
    fn write(&mut self, register: u16, bytes: &[u8]) -> Result<(), Self::Error>;
}

#[derive(Debug, Eq, PartialEq)]
pub enum UploadError<E> {
    Transport(E),
    Checksum(u32),
    Initialization(u32),
    ResetRequired,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Progress {
    Pending,
    WaitMillis(u32),
    Ready,
}

#[derive(Clone, Copy)]
enum Stage {
    Enable,
    Page,
    Block,
    Disable,
    Checksum(u8),
    Initialize(u8),
    Ready,
    Failed,
}

/// Firmware transfer for normal silicon. On any failure the caller must reset
/// the device before restarting. A step uses at most two control transfers.
pub struct Upload<'a> {
    payload: &'a [u8],
    offset: usize,
    stage: Stage,
}

impl<'a> Upload<'a> {
    pub fn new(image: Image<'a>) -> Self {
        Self {
            payload: image.payload,
            offset: 0,
            stage: Stage::Enable,
        }
    }

    pub fn step<R: Registers>(
        &mut self,
        registers: &mut R,
    ) -> Result<Progress, UploadError<R::Error>> {
        let outcome = self.advance(registers);
        if outcome.is_err() {
            self.stage = Stage::Failed;
        }
        outcome
    }

    fn advance<R: Registers>(
        &mut self,
        registers: &mut R,
    ) -> Result<Progress, UploadError<R::Error>> {
        fn status<R: Registers>(registers: &mut R) -> Result<u32, UploadError<R::Error>> {
            let mut bytes = [0; 4];
            registers
                .read(DOWNLOAD, &mut bytes)
                .map_err(UploadError::Transport)?;
            Ok(u32::from_le_bytes(bytes))
        }

        self.stage = match self.stage {
            Stage::Enable => {
                let enabled = status(registers)? | ENABLE;
                registers
                    .write(DOWNLOAD, &enabled.to_le_bytes())
                    .map_err(UploadError::Transport)?;
                Stage::Page
            }
            Stage::Page => {
                let mut select = [0];
                registers
                    .read(PAGE_SELECT, &mut select)
                    .map_err(UploadError::Transport)?;
                select[0] = (select[0] & !7) | (self.offset / PAGE_BYTES) as u8;
                registers
                    .write(PAGE_SELECT, &select)
                    .map_err(UploadError::Transport)?;
                Stage::Block
            }
            Stage::Block => {
                let page_offset = self.offset % PAGE_BYTES;
                let available = (self.payload.len() - self.offset).min(PAGE_BYTES - page_offset);
                let count = if available >= 64 {
                    64
                } else if available >= 8 {
                    8
                } else {
                    1
                };
                let end = self.offset + count;
                registers
                    .write(WINDOW + page_offset as u16, &self.payload[self.offset..end])
                    .map_err(UploadError::Transport)?;
                self.offset = end;
                if end == self.payload.len() {
                    Stage::Disable
                } else if end % PAGE_BYTES == 0 {
                    Stage::Page
                } else {
                    Stage::Block
                }
            }
            Stage::Disable => {
                let disabled = status(registers)? & !ENABLE;
                registers
                    .write(DOWNLOAD, &disabled.to_le_bytes())
                    .map_err(UploadError::Transport)?;
                Stage::Checksum(MAX_POLLS)
            }
            Stage::Checksum(attempts) => {
                let value = status(registers)?;
                if value & CHECKSUM_OK == 0 {
                    if attempts == 1 {
                        return Err(UploadError::Checksum(value));
                    }
                    Stage::Checksum(attempts - 1)
                } else {
                    let start = (value | MCU_READY) & !INIT_READY;
                    registers
                        .write(DOWNLOAD, &start.to_le_bytes())
                        .map_err(UploadError::Transport)?;
                    Stage::Initialize(MAX_POLLS)
                }
            }
            Stage::Initialize(attempts) => {
                let value = status(registers)?;
                if value & INIT_READY != 0 {
                    Stage::Ready
                } else if attempts == 1 {
                    return Err(UploadError::Initialization(value));
                } else {
                    self.stage = Stage::Initialize(attempts - 1);
                    return Ok(Progress::WaitMillis(5));
                }
            }
            Stage::Ready => return Ok(Progress::Ready),
            Stage::Failed => return Err(UploadError::ResetRequired),
        };
        Ok(match self.stage {
            Stage::Ready => Progress::Ready,
            _ => Progress::Pending,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeRegisters {
        download: u32,
        page: u8,
        count: usize,
        init_reads: u8,
        suppress_checksum: bool,
    }

    impl Registers for FakeRegisters {
        type Error = ();

        fn read(&mut self, register: u16, bytes: &mut [u8]) -> Result<(), ()> {
            match register {
                PAGE_SELECT => bytes[0] = self.page,
                DOWNLOAD => {
                    if self.download & MCU_READY != 0 {
                        self.init_reads += 1;
                        if self.init_reads == 2 {
                            self.download |= INIT_READY;
                        }
                    }
                    bytes.copy_from_slice(&self.download.to_le_bytes());
                }
                _ => return Err(()),
            }
            Ok(())
        }

        fn write(&mut self, register: u16, bytes: &[u8]) -> Result<(), ()> {
            match register {
                PAGE_SELECT => self.page = bytes[0],
                DOWNLOAD => {
                    let previous = self.download;
                    self.download = u32::from_le_bytes(bytes.try_into().unwrap());
                    if previous & ENABLE != 0
                        && self.download & ENABLE == 0
                        && !self.suppress_checksum
                    {
                        self.download |= CHECKSUM_OK;
                    }
                }
                WINDOW..=0x1fff => {
                    let offset =
                        (self.page as usize & 7) * PAGE_BYTES + (register - WINDOW) as usize;
                    assert_eq!(offset, self.count);
                    assert_ne!(self.download & ENABLE, 0);
                    assert!(matches!(bytes.len(), 1 | 8 | 64));
                    assert!(bytes.iter().all(|byte| *byte == 0x55));
                    self.count += bytes.len();
                }
                _ => return Err(()),
            }
            Ok(())
        }
    }

    #[test]
    fn upload_splits_at_page_boundary_and_waits_for_initialization() {
        let payload = [0x55; PAGE_BYTES + 73];
        let image = Image {
            version: 0,
            subversion: 0,
            payload: &payload,
        };
        let mut upload = Upload::new(image);
        let mut regs = FakeRegisters {
            page: 0x80,
            ..FakeRegisters::default()
        };
        let mut waited = false;
        for _ in 0..100 {
            match upload.step(&mut regs).unwrap() {
                Progress::Pending => {}
                Progress::WaitMillis(5) => waited = true,
                Progress::Ready => {
                    assert!(waited);
                    assert_eq!(regs.count, payload.len());
                    assert_eq!(regs.page, 0x81);
                    assert_eq!(regs.download & ENABLE, 0);
                    return;
                }
                other => panic!("unexpected progress: {other:?}"),
            }
        }
        panic!("never initialized");
    }

    #[test]
    fn checksum_timeout_never_starts_firmware() {
        let image = Image {
            version: 0,
            subversion: 0,
            payload: &[0x55],
        };
        let mut upload = Upload::new(image);
        let mut regs = FakeRegisters {
            suppress_checksum: true,
            ..FakeRegisters::default()
        };
        for _ in 0..104 {
            match upload.step(&mut regs) {
                Ok(Progress::Pending) => {}
                Err(UploadError::Checksum(0)) => {
                    assert_eq!(regs.init_reads, 0);
                    assert_eq!(upload.step(&mut regs), Err(UploadError::ResetRequired));
                    return;
                }
                other => panic!("unexpected progress: {other:?}"),
            }
        }
        panic!("checksum check did not time out");
    }

    #[test]
    fn skips_header_and_preserves_a_partial_last_page() {
        let mut bytes = [0; HEADER_BYTES + PAGE_BYTES + 1];
        bytes[..2].copy_from_slice(&0x88c1u16.to_le_bytes());
        bytes[12..14].copy_from_slice(&((PAGE_BYTES + 1) as u16).to_le_bytes());
        bytes[HEADER_BYTES + PAGE_BYTES] = 0x55;
        let image = Image::parse(&bytes).unwrap();
        let mut pages = image.pages();
        assert_eq!(pages.next().unwrap().len(), PAGE_BYTES);
        assert_eq!(pages.next(), Some(&[0x55][..]));
        assert_eq!(pages.next(), None);
        assert_eq!(Image::parse(&bytes[..bytes.len() - 1]), Err(Error::Length));
    }

    #[test]
    fn rejects_unknown_signatures_and_oversized_payloads() {
        let mut bytes = [0; HEADER_BYTES + MAX_PAYLOAD_BYTES + 1];
        assert_eq!(Image::parse(&bytes), Err(Error::Signature));
        bytes[..2].copy_from_slice(&0x92c0u16.to_le_bytes());
        bytes[12..14].copy_from_slice(&((MAX_PAYLOAD_BYTES + 1) as u16).to_le_bytes());
        assert_eq!(Image::parse(&bytes), Err(Error::Length));
    }
}
