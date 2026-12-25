//! Host-testable PCI configuration mechanism #1 access.
//!
//! All port operations go through `PortIo`. This module contains no x86 port
//! instructions and is not connected to the productive PCI driver.

pub const CONFIG_ADDRESS_PORT: u16 = 0xcf8;
pub const CONFIG_DATA_PORT: u16 = 0xcfc;
pub const CONFIG_SPACE_LEN: usize = 256;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Width {
    Byte,
    Word,
    Dword,
}

impl Width {
    pub const fn len(self) -> usize {
        match self {
            Self::Byte => 1,
            Self::Word => 2,
            Self::Dword => 4,
        }
    }

    fn mask(self) -> u32 {
        match self {
            Self::Byte => 0xff,
            Self::Word => 0xffff,
            Self::Dword => u32::MAX,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bdf {
    bus: u8,
    device: u8,
    function: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BdfError {
    InvalidDevice,
    InvalidFunction,
}

impl Bdf {
    pub fn new(bus: u8, device: u8, function: u8) -> Result<Self, BdfError> {
        if device >= 32 {
            return Err(BdfError::InvalidDevice);
        }
        if function >= 8 {
            return Err(BdfError::InvalidFunction);
        }
        Ok(Self {
            bus,
            device,
            function,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PortError {
    Failed,
}

/// Injected port operations. Width is explicit so a mock or adapter cannot
/// accidentally perform an access with an unintended size.
pub trait PortIo {
    fn read(&mut self, port: u16, width: Width) -> Result<u32, PortError>;
    fn write(&mut self, port: u16, width: Width, value: u32) -> Result<(), PortError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigError {
    InvalidOffset,
    Misaligned,
    ValueTooLarge,
    Port(PortError),
}

pub struct ConfigAccess<'a, P: PortIo> {
    io: &'a mut P,
}

impl<'a, P: PortIo> ConfigAccess<'a, P> {
    pub fn new(io: &'a mut P) -> Self {
        Self { io }
    }

    pub fn read(&mut self, bdf: Bdf, offset: u16, width: Width) -> Result<u32, ConfigError> {
        validate_access(offset, width)?;
        self.io
            .write(
                CONFIG_ADDRESS_PORT,
                Width::Dword,
                config_address(bdf, offset),
            )
            .map_err(ConfigError::Port)?;
        let port = data_port(offset, width);
        self.io
            .read(port, width)
            .map(|value| value & width.mask())
            .map_err(ConfigError::Port)
    }

    pub fn write(
        &mut self,
        bdf: Bdf,
        offset: u16,
        width: Width,
        value: u32,
    ) -> Result<(), ConfigError> {
        validate_access(offset, width)?;
        if value & !width.mask() != 0 {
            return Err(ConfigError::ValueTooLarge);
        }
        self.io
            .write(
                CONFIG_ADDRESS_PORT,
                Width::Dword,
                config_address(bdf, offset),
            )
            .map_err(ConfigError::Port)?;
        self.io
            .write(data_port(offset, width), width, value)
            .map_err(ConfigError::Port)
    }

    /// Reads a byte buffer using aligned, little-endian sub-accesses.
    pub fn read_config(
        &mut self,
        bdf: Bdf,
        offset: u16,
        buffer: &mut [u8],
    ) -> Result<(), ConfigError> {
        validate_buffer(offset, buffer.len())?;
        let mut done = 0;
        while done < buffer.len() {
            let current = usize::from(offset) + done;
            let width = chunk_width(current, buffer.len() - done);
            let value = self.read(bdf, current as u16, width)?;
            for (index, byte) in buffer[done..done + width.len()].iter_mut().enumerate() {
                *byte = (value >> (index * 8)) as u8;
            }
            done += width.len();
        }
        Ok(())
    }

    /// Writes a byte buffer using aligned, little-endian sub-accesses.
    pub fn write_config(
        &mut self,
        bdf: Bdf,
        offset: u16,
        buffer: &[u8],
    ) -> Result<(), ConfigError> {
        validate_buffer(offset, buffer.len())?;
        let mut done = 0;
        while done < buffer.len() {
            let current = usize::from(offset) + done;
            let width = chunk_width(current, buffer.len() - done);
            let mut value = 0u32;
            for (index, byte) in buffer[done..done + width.len()].iter().enumerate() {
                value |= u32::from(*byte) << (index * 8);
            }
            self.write(bdf, current as u16, width, value)?;
            done += width.len();
        }
        Ok(())
    }
}

fn validate_access(offset: u16, width: Width) -> Result<(), ConfigError> {
    let start = usize::from(offset);
    if start >= CONFIG_SPACE_LEN || start + width.len() > CONFIG_SPACE_LEN {
        return Err(ConfigError::InvalidOffset);
    }
    if start % width.len() != 0 {
        return Err(ConfigError::Misaligned);
    }
    Ok(())
}

fn validate_buffer(offset: u16, length: usize) -> Result<(), ConfigError> {
    let end = usize::from(offset)
        .checked_add(length)
        .ok_or(ConfigError::InvalidOffset)?;
    if end > CONFIG_SPACE_LEN {
        return Err(ConfigError::InvalidOffset);
    }
    Ok(())
}

fn chunk_width(offset: usize, remaining: usize) -> Width {
    if offset % 4 == 0 && remaining >= 4 {
        Width::Dword
    } else if offset % 2 == 0 && remaining >= 2 {
        Width::Word
    } else {
        Width::Byte
    }
}

fn config_address(bdf: Bdf, offset: u16) -> u32 {
    0x8000_0000
        | (u32::from(bdf.bus) << 16)
        | (u32::from(bdf.device) << 11)
        | (u32::from(bdf.function) << 8)
        | u32::from(offset & 0xfc)
}

fn data_port(offset: u16, width: Width) -> u16 {
    let partition = match width {
        Width::Byte => offset & 3,
        Width::Word => offset & 2,
        Width::Dword => 0,
    };
    CONFIG_DATA_PORT + partition
}
