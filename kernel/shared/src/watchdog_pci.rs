//! Read-only PCI configuration parsing for the QEMU i6300esb watchdog model.
//!
//! This module performs no device I/O and does not arm, reset, or configure a
//! watchdog. A matching ID describes the emulated model, not physical hardware.

pub const PCI_CONFIG_SPACE_LEN: usize = 256;
pub const I6300ESB_VENDOR_ID: u16 = 0x8086;
pub const I6300ESB_DEVICE_ID: u16 = 0x25ab;
pub const I6300ESB_CLASS_CODE: u32 = 0x08_80_00;
pub const I6300ESB_QEMU_MMIO_SPAN: u32 = 0x10;

const VENDOR_ID_OFFSET: usize = 0x00;
const DEVICE_ID_OFFSET: usize = 0x02;
const CLASS_CODE_OFFSET: usize = 0x08;
const HEADER_TYPE_OFFSET: usize = 0x0e;
const BAR0_OFFSET: usize = 0x10;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigError {
    TooShort,
}

/// An immutable, in-memory conventional PCI configuration space.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PciConfig<'a> {
    bytes: &'a [u8],
}

impl<'a> PciConfig<'a> {
    pub fn new(bytes: &'a [u8]) -> Result<Self, ConfigError> {
        if bytes.len() < PCI_CONFIG_SPACE_LEN {
            return Err(ConfigError::TooShort);
        }
        Ok(Self { bytes })
    }

    pub fn vendor_id(&self) -> u16 {
        read_u16(self.bytes, VENDOR_ID_OFFSET)
    }

    pub fn device_id(&self) -> u16 {
        read_u16(self.bytes, DEVICE_ID_OFFSET)
    }

    /// Returns class, subclass, and programming interface, without revision.
    pub fn class_code(&self) -> u32 {
        read_u32(self.bytes, CLASS_CODE_OFFSET) >> 8
    }

    pub fn header_type(&self) -> u8 {
        self.bytes[HEADER_TYPE_OFFSET]
    }

    pub fn bar0_raw(&self) -> u32 {
        read_u32(self.bytes, BAR0_OFFSET)
    }
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

/// The validated BAR0 layout of the emulated 32-bit MMIO BAR.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Bar0 {
    raw: u32,
}

impl Bar0 {
    fn parse(raw: u32) -> Result<Self, DiscoveryError> {
        // Bit zero selects I/O; bits 1..=2 select the memory address width.
        // Only a 32-bit memory BAR is accepted; bit 3 is reported separately.
        if raw & 0x07 != 0 {
            return Err(DiscoveryError::UnsupportedBar(raw));
        }
        Ok(Self { raw })
    }

    pub fn base_address(self) -> u32 {
        self.raw & !0x0f
    }

    pub fn is_assigned(self) -> bool {
        self.base_address() != 0
    }

    pub fn is_prefetchable(self) -> bool {
        self.raw & 0x08 != 0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DiscoveryError {
    WrongVendor(u16),
    WrongDevice(u16),
    UnexpectedClass(u32),
    UnexpectedHeaderType(u8),
    UnsupportedBar(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct I6300EsbDiscovery {
    pub vendor_id: u16,
    pub device_id: u16,
    pub class_code: u32,
    pub bar0: Bar0,
    /// Size of the QEMU model's memory region, not a size read from the BAR.
    pub qemu_mmio_span: u32,
}

/// Parses only an in-memory configuration image; performs no PCI or MMIO I/O.
pub fn discover_i6300esb(config: &PciConfig) -> Result<I6300EsbDiscovery, DiscoveryError> {
    let vendor_id = config.vendor_id();
    if vendor_id != I6300ESB_VENDOR_ID {
        return Err(DiscoveryError::WrongVendor(vendor_id));
    }
    let device_id = config.device_id();
    if device_id != I6300ESB_DEVICE_ID {
        return Err(DiscoveryError::WrongDevice(device_id));
    }
    let class_code = config.class_code();
    if class_code != I6300ESB_CLASS_CODE {
        return Err(DiscoveryError::UnexpectedClass(class_code));
    }
    let header_type = config.header_type();
    if header_type != 0 {
        return Err(DiscoveryError::UnexpectedHeaderType(header_type));
    }
    let bar0 = Bar0::parse(config.bar0_raw())?;
    Ok(I6300EsbDiscovery {
        vendor_id,
        device_id,
        class_code,
        bar0,
        qemu_mmio_span: I6300ESB_QEMU_MMIO_SPAN,
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Bdf {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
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
pub enum PciAccessError {
    NotFound,
    InvalidOffset,
    ReadFailed,
    WriteFailed,
}

/// Injected configuration access. Implementations may be mocks; this module
/// never opens a PCI, MMIO, or port I/O resource itself.
pub trait PciConfigAccess {
    fn read_config(
        &mut self,
        bdf: Bdf,
        offset: usize,
        buffer: &mut [u8],
    ) -> Result<(), PciAccessError>;

    fn write_config(
        &mut self,
        bdf: Bdf,
        offset: usize,
        buffer: &[u8],
    ) -> Result<(), PciAccessError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PciError {
    Access(PciAccessError),
    Discovery(DiscoveryError),
    Ambiguous,
    InvalidBarSize,
    Allocation(AllocationError),
    RestoreFailed,
}

impl From<DiscoveryError> for PciError {
    fn from(error: DiscoveryError) -> Self {
        Self::Discovery(error)
    }
}

#[derive(Debug, PartialEq)]
pub struct EnumeratedDevice {
    pub bdf: Bdf,
    pub config: [u8; PCI_CONFIG_SPACE_LEN],
    pub discovery: I6300EsbDiscovery,
}

/// Enumerates all conventional PCI BDFs and reads a matching device's complete
/// configuration. Missing functions and other IDs are ignored; a matching ID
/// with an unsafe layout is an error rather than an assignment candidate.
pub fn enumerate_i6300esb<A: PciConfigAccess>(
    access: &mut A,
) -> Result<Option<EnumeratedDevice>, PciError> {
    let mut found = None;
    for bus in 0..=u8::MAX {
        for device in 0..32u8 {
            for function in 0..8u8 {
                let bdf = Bdf {
                    bus,
                    device,
                    function,
                };
                let mut identity = [0u8; 4];
                match access.read_config(bdf, 0, &mut identity) {
                    Ok(()) => {}
                    Err(PciAccessError::NotFound) => continue,
                    Err(error) => return Err(PciError::Access(error)),
                }
                let vendor_id = u16::from_le_bytes([identity[0], identity[1]]);
                if vendor_id == 0xffff {
                    continue;
                }
                let device_id = u16::from_le_bytes([identity[2], identity[3]]);
                if vendor_id != I6300ESB_VENDOR_ID || device_id != I6300ESB_DEVICE_ID {
                    continue;
                }
                let mut config = [0u8; PCI_CONFIG_SPACE_LEN];
                access
                    .read_config(bdf, 0, &mut config)
                    .map_err(PciError::Access)?;
                let parsed = match PciConfig::new(&config) {
                    Ok(parsed) => parsed,
                    Err(_) => return Err(PciError::Access(PciAccessError::ReadFailed)),
                };
                let discovery = discover_i6300esb(&parsed)?;
                if found.is_some() {
                    return Err(PciError::Ambiguous);
                }
                found = Some(EnumeratedDevice {
                    bdf,
                    config,
                    discovery,
                });
            }
        }
    }
    Ok(found)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AllocationError {
    InvalidWindow,
    OutsideWindow,
    InvalidSize,
    InvalidBase,
    Overlap,
    NoSpace,
    TooManyReservations,
    NotFound,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BarRange {
    pub base: u32,
    pub size: u32,
}

impl BarRange {
    pub fn new(base: u32, size: u32) -> Result<Self, AllocationError> {
        if size < 16 || !size.is_power_of_two() {
            return Err(AllocationError::InvalidSize);
        }
        if base as u64 % size as u64 != 0 {
            return Err(AllocationError::InvalidBase);
        }
        Ok(Self { base, size })
    }

    fn end(self) -> u64 {
        self.base as u64 + self.size as u64
    }
}

pub const MAX_BAR_RESERVATIONS: usize = 16;

/// A fixed-capacity allocator for a caller-supplied 32-bit MMIO window.
/// The window is half-open and may end at 2^32. Existing ranges are reservations,
/// not a claim about any physical address map.
pub struct BarAllocator {
    start: u32,
    end: u64,
    ranges: [BarRange; MAX_BAR_RESERVATIONS],
    len: usize,
}

impl BarAllocator {
    pub fn new(start: u32, end_exclusive: u64) -> Result<Self, AllocationError> {
        if end_exclusive > u32::MAX as u64 + 1 || start as u64 >= end_exclusive {
            return Err(AllocationError::InvalidWindow);
        }
        Ok(Self {
            start,
            end: end_exclusive,
            ranges: [BarRange { base: 0, size: 16 }; MAX_BAR_RESERVATIONS],
            len: 0,
        })
    }

    pub fn reserved_len(&self) -> usize {
        self.len
    }

    pub fn reserve(&mut self, base: u32, size: u32) -> Result<(), AllocationError> {
        let range = BarRange::new(base, size)?;
        if (base as u64) < self.start as u64 || range.end() > self.end {
            return Err(AllocationError::OutsideWindow);
        }
        if self.ranges[..self.len]
            .iter()
            .any(|existing| overlaps(range, *existing))
        {
            return Err(AllocationError::Overlap);
        }
        if self.len == MAX_BAR_RESERVATIONS {
            return Err(AllocationError::TooManyReservations);
        }
        self.ranges[self.len] = range;
        self.len += 1;
        Ok(())
    }

    /// Allocates and records the lowest aligned free range in the window.
    pub fn allocate(&mut self, size: u32) -> Result<BarRange, AllocationError> {
        if size < 16 || !size.is_power_of_two() {
            return Err(AllocationError::InvalidSize);
        }
        if self.len == MAX_BAR_RESERVATIONS {
            return Err(AllocationError::TooManyReservations);
        }
        let alignment = size as u64;
        let mut candidate = align_up(self.start as u64, alignment);
        loop {
            let end = candidate + alignment;
            if end > self.end {
                return Err(AllocationError::NoSpace);
            }
            let mut next: Option<u64> = None;
            for existing in &self.ranges[..self.len] {
                let range = BarRange {
                    base: candidate as u32,
                    size,
                };
                if overlaps(range, *existing) {
                    let after = align_up(existing.end(), alignment);
                    next = Some(match next {
                        Some(current) => current.max(after),
                        None => after,
                    });
                }
            }
            if let Some(next) = next {
                candidate = next;
                continue;
            }
            let base = u32::try_from(candidate).map_err(|_| AllocationError::NoSpace)?;
            let range = BarRange { base, size };
            self.ranges[self.len] = range;
            self.len += 1;
            return Ok(range);
        }
    }

    pub fn release(&mut self, base: u32, size: u32) -> Result<(), AllocationError> {
        for index in 0..self.len {
            if self.ranges[index].base == base && self.ranges[index].size == size {
                self.len -= 1;
                self.ranges[index] = self.ranges[self.len];
                return Ok(());
            }
        }
        Err(AllocationError::NotFound)
    }
}

fn align_up(value: u64, alignment: u64) -> u64 {
    (value + alignment - 1) & !(alignment - 1)
}

fn overlaps(first: BarRange, second: BarRange) -> bool {
    (first.base as u64) < second.end() && (second.base as u64) < first.end()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BarAssignment {
    pub bdf: Bdf,
    pub base: u32,
    pub size: u32,
    pub bar0_raw: u32,
}

/// Enumerates, probes BAR0, verifies every restore, and assigns a free range.
/// The original BAR is read back after probing and after a failed final write.
/// No assignment is returned if probing, restoration, allocation, the final
/// write, or either readback verification fails.
pub fn assign_i6300esb<A: PciConfigAccess>(
    access: &mut A,
    allocator: &mut BarAllocator,
) -> Result<Option<BarAssignment>, PciError> {
    let Some(device) = enumerate_i6300esb(access)? else {
        return Ok(None);
    };
    let original = device.discovery.bar0.raw;
    let size = probe_bar0(access, device.bdf, original)?;
    let allocation = allocator.allocate(size).map_err(PciError::Allocation)?;
    let assigned = (allocation.base & !0x0f) | (original & 0x0f);
    let final_write = access.write_config(device.bdf, BAR0_OFFSET, &assigned.to_le_bytes());
    let final_readback = read_bar0(access, device.bdf);
    let verified = match final_readback {
        Ok(raw) => raw == assigned,
        Err(_) => false,
    };
    if final_write.is_err() || !verified {
        let _ = allocator.release(allocation.base, allocation.size);
        restore_bar0(access, device.bdf, original)?;
        if let Err(error) = final_write {
            return Err(PciError::Access(error));
        }
        if final_readback.is_err() {
            return Err(PciError::Access(PciAccessError::ReadFailed));
        }
        return Err(PciError::Access(PciAccessError::WriteFailed));
    }
    Ok(Some(BarAssignment {
        bdf: device.bdf,
        base: allocation.base,
        size: allocation.size,
        bar0_raw: assigned,
    }))
}

fn probe_bar0<A: PciConfigAccess>(
    access: &mut A,
    bdf: Bdf,
    original: u32,
) -> Result<u32, PciError> {
    let probe_write = access.write_config(bdf, BAR0_OFFSET, &u32::MAX.to_le_bytes());
    let probe_read = if probe_write.is_ok() {
        let mut bytes = [0u8; 4];
        access
            .read_config(bdf, BAR0_OFFSET, &mut bytes)
            .map(|_| bytes)
    } else {
        Err(PciAccessError::WriteFailed)
    };
    restore_bar0(access, bdf, original)?;
    if let Err(error) = probe_write {
        return Err(PciError::Access(error));
    }
    let probe_raw = u32::from_le_bytes(match probe_read {
        Ok(bytes) => bytes,
        Err(error) => return Err(PciError::Access(error)),
    });
    Bar0::parse(probe_raw).map_err(|_| PciError::InvalidBarSize)?;
    let mask = probe_raw & !0x0f;
    let size = (!mask).checked_add(1).ok_or(PciError::InvalidBarSize)?;
    if size < 16 || !size.is_power_of_two() || mask == 0 {
        return Err(PciError::InvalidBarSize);
    }
    Ok(size)
}

fn read_bar0<A: PciConfigAccess>(access: &mut A, bdf: Bdf) -> Result<u32, PciAccessError> {
    let mut bytes = [0u8; 4];
    access.read_config(bdf, BAR0_OFFSET, &mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn restore_bar0<A: PciConfigAccess>(
    access: &mut A,
    bdf: Bdf,
    original: u32,
) -> Result<(), PciError> {
    access
        .write_config(bdf, BAR0_OFFSET, &original.to_le_bytes())
        .map_err(|_| PciError::RestoreFailed)?;
    let restored = read_bar0(access, bdf).map_err(|_| PciError::RestoreFailed)?;
    if restored != original {
        return Err(PciError::RestoreFailed);
    }
    Ok(())
}
