#[path = "../src/watchdog_pci.rs"]
mod watchdog_pci;

use watchdog_pci::{
    assign_i6300esb, discover_i6300esb, enumerate_i6300esb, AllocationError, BarAllocator, Bdf,
    BdfError, ConfigError, DiscoveryError, PciAccessError, PciConfig, PciConfigAccess, PciError,
    I6300ESB_CLASS_CODE, I6300ESB_DEVICE_ID, I6300ESB_QEMU_MMIO_SPAN, I6300ESB_VENDOR_ID,
    PCI_CONFIG_SPACE_LEN,
};

fn config() -> [u8; PCI_CONFIG_SPACE_LEN] {
    let mut bytes = [0; PCI_CONFIG_SPACE_LEN];
    put_u16(&mut bytes, 0x00, I6300ESB_VENDOR_ID);
    put_u16(&mut bytes, 0x02, I6300ESB_DEVICE_ID);
    bytes[0x09] = 0;
    bytes[0x0a] = 0x80;
    bytes[0x0b] = 0x08;
    bytes[0x0e] = 0;
    put_u32(&mut bytes, 0x10, 0x0000_1000);
    bytes
}

fn put_u16(bytes: &mut [u8], offset: usize, value: u16) {
    bytes[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[test]
fn parses_qemu_identity_and_bar0_without_device_io() {
    let bytes = config();
    let discovery = discover_i6300esb(&PciConfig::new(&bytes).unwrap()).unwrap();
    assert_eq!(discovery.vendor_id, 0x8086);
    assert_eq!(discovery.device_id, 0x25ab);
    assert_eq!(discovery.class_code, I6300ESB_CLASS_CODE);
    assert_eq!(discovery.bar0.base_address(), 0x1000);
    assert!(discovery.bar0.is_assigned());
    assert!(!discovery.bar0.is_prefetchable());
    assert_eq!(discovery.qemu_mmio_span, I6300ESB_QEMU_MMIO_SPAN);
    assert_eq!(discovery.qemu_mmio_span, 0x10);
}

#[test]
fn rejects_short_configuration_and_wrong_identity() {
    assert_eq!(PciConfig::new(&[0; 32]), Err(ConfigError::TooShort));

    let mut bytes = config();
    put_u16(&mut bytes, 0x00, 0x1234);
    assert_eq!(
        discover_i6300esb(&PciConfig::new(&bytes).unwrap()),
        Err(DiscoveryError::WrongVendor(0x1234))
    );

    let mut bytes = config();
    put_u16(&mut bytes, 0x02, 0x1234);
    assert_eq!(
        discover_i6300esb(&PciConfig::new(&bytes).unwrap()),
        Err(DiscoveryError::WrongDevice(0x1234))
    );
}

#[test]
fn rejects_unexpected_class_header_and_bar_layout() {
    let mut bytes = config();
    bytes[0x0b] = 0x02;
    assert_eq!(
        discover_i6300esb(&PciConfig::new(&bytes).unwrap()),
        Err(DiscoveryError::UnexpectedClass(0x02_80_00))
    );

    let mut bytes = config();
    bytes[0x0e] = 1;
    assert_eq!(
        discover_i6300esb(&PciConfig::new(&bytes).unwrap()),
        Err(DiscoveryError::UnexpectedHeaderType(1))
    );

    let mut bytes = config();
    put_u32(&mut bytes, 0x10, 0x0000_1001);
    assert_eq!(
        discover_i6300esb(&PciConfig::new(&bytes).unwrap()),
        Err(DiscoveryError::UnsupportedBar(0x0000_1001))
    );

    let mut bytes = config();
    put_u32(&mut bytes, 0x10, 0x0000_1004);
    assert_eq!(
        discover_i6300esb(&PciConfig::new(&bytes).unwrap()),
        Err(DiscoveryError::UnsupportedBar(0x0000_1004))
    );
}

#[test]
fn reports_prefetch_flag_without_turning_it_into_hardware_claim() {
    let mut bytes = config();
    put_u32(&mut bytes, 0x10, 0x0000_1008);
    let discovery = discover_i6300esb(&PciConfig::new(&bytes).unwrap()).unwrap();
    assert!(discovery.bar0.is_prefetchable());
    assert_eq!(discovery.bar0.base_address(), 0x1000);
}

use std::collections::BTreeMap;

struct MockPci {
    devices: BTreeMap<Bdf, [u8; PCI_CONFIG_SPACE_LEN]>,
    bar_sizes: BTreeMap<Bdf, u32>,
    writes: usize,
    fail_write: Option<usize>,
    ignore_write: Option<usize>,
    fail_bar_read_at_write: Option<usize>,
}

impl MockPci {
    fn new() -> Self {
        Self {
            devices: BTreeMap::new(),
            bar_sizes: BTreeMap::new(),
            writes: 0,
            fail_write: None,
            ignore_write: None,
            fail_bar_read_at_write: None,
        }
    }

    fn insert(&mut self, bdf: Bdf, bytes: [u8; PCI_CONFIG_SPACE_LEN], bar_size: u32) {
        self.devices.insert(bdf, bytes);
        self.bar_sizes.insert(bdf, bar_size);
    }

    fn bar_raw(&self, bdf: Bdf) -> u32 {
        let bytes = &self.devices[&bdf];
        u32::from_le_bytes(bytes[0x10..0x14].try_into().unwrap())
    }
}

impl PciConfigAccess for MockPci {
    fn read_config(
        &mut self,
        bdf: Bdf,
        offset: usize,
        buffer: &mut [u8],
    ) -> Result<(), PciAccessError> {
        if offset == 0x10 && self.fail_bar_read_at_write == Some(self.writes) {
            return Err(PciAccessError::ReadFailed);
        }
        let config = self.devices.get(&bdf).ok_or(PciAccessError::NotFound)?;
        let end = offset
            .checked_add(buffer.len())
            .ok_or(PciAccessError::InvalidOffset)?;
        if end > config.len() {
            return Err(PciAccessError::InvalidOffset);
        }
        buffer.copy_from_slice(&config[offset..end]);
        Ok(())
    }

    fn write_config(
        &mut self,
        bdf: Bdf,
        offset: usize,
        buffer: &[u8],
    ) -> Result<(), PciAccessError> {
        self.writes += 1;
        if self.fail_write == Some(self.writes) {
            return Err(PciAccessError::WriteFailed);
        }
        if self.ignore_write == Some(self.writes) {
            return Ok(());
        }
        if offset != 0x10 || buffer.len() != 4 {
            return Err(PciAccessError::InvalidOffset);
        }
        let old = self.bar_raw(bdf);
        let config = self.devices.get_mut(&bdf).ok_or(PciAccessError::NotFound)?;
        if buffer == [0xff; 4] {
            let size = self.bar_sizes[&bdf];
            let probe = if size == 0 {
                0
            } else {
                (!(size - 1) & !0x0f) | (old & 0x0f)
            };
            config[0x10..0x14].copy_from_slice(&probe.to_le_bytes());
        } else {
            config[0x10..0x14].copy_from_slice(buffer);
        }
        Ok(())
    }
}

fn bdf(device: u8) -> Bdf {
    Bdf::new(0, device, 0).unwrap()
}

#[test]
fn enumeration_handles_missing_wrong_and_matching_devices() {
    let mut pci = MockPci::new();
    assert_eq!(enumerate_i6300esb(&mut pci), Ok(None));

    let mut wrong = config();
    put_u16(&mut wrong, 0x00, 0x1234);
    pci.insert(bdf(1), wrong, 0x1000);
    assert_eq!(enumerate_i6300esb(&mut pci), Ok(None));

    pci.insert(bdf(2), config(), 0x1000);
    let found = enumerate_i6300esb(&mut pci).unwrap().unwrap();
    assert_eq!(found.bdf, bdf(2));
    assert_eq!(found.discovery.device_id, I6300ESB_DEVICE_ID);
    assert_eq!(found.config, config());

    pci.insert(bdf(3), config(), 0x1000);
    assert_eq!(enumerate_i6300esb(&mut pci), Err(PciError::Ambiguous));
}

#[test]
fn enumeration_rejects_unsafe_matching_layouts() {
    let mut pci = MockPci::new();
    let mut wrong_class = config();
    wrong_class[0x0b] = 0x02;
    pci.insert(bdf(1), wrong_class, 0x1000);
    assert!(matches!(
        enumerate_i6300esb(&mut pci),
        Err(PciError::Discovery(DiscoveryError::UnexpectedClass(_)))
    ));

    let mut pci = MockPci::new();
    let mut wrong_header = config();
    wrong_header[0x0e] = 1;
    pci.insert(bdf(1), wrong_header, 0x1000);
    assert!(matches!(
        enumerate_i6300esb(&mut pci),
        Err(PciError::Discovery(DiscoveryError::UnexpectedHeaderType(1)))
    ));

    let mut pci = MockPci::new();
    let mut io_bar = config();
    put_u32(&mut io_bar, 0x10, 1);
    pci.insert(bdf(1), io_bar, 0x1000);
    assert!(matches!(
        enumerate_i6300esb(&mut pci),
        Err(PciError::Discovery(DiscoveryError::UnsupportedBar(_)))
    ));
}

#[test]
fn allocator_rejects_overlap_and_allocates_free_aligned_ranges() {
    let mut allocator = BarAllocator::new(0x1000, 0x4000).unwrap();
    allocator.reserve(0x1000, 0x1000).unwrap();
    assert_eq!(
        allocator.reserve(0x1800, 0x1000),
        Err(AllocationError::InvalidBase)
    );
    assert_eq!(
        allocator.reserve(0x1000, 0x1000),
        Err(AllocationError::Overlap)
    );
    assert_eq!(allocator.allocate(0x1000).unwrap().base, 0x2000);
    assert_eq!(allocator.allocate(0x1000).unwrap().base, 0x3000);
    assert_eq!(allocator.allocate(0x1000), Err(AllocationError::NoSpace));
    assert_eq!(
        BarAllocator::new(0x1000, 0x2000).unwrap().allocate(3),
        Err(AllocationError::InvalidSize)
    );
    assert_eq!(Bdf::new(0, 32, 0), Err(BdfError::InvalidDevice));
    assert_eq!(Bdf::new(0, 0, 8), Err(BdfError::InvalidFunction));
}

#[test]
fn assignment_probes_restores_and_writes_a_free_bar() {
    let mut pci = MockPci::new();
    pci.insert(bdf(2), config(), 0x1000);
    let mut allocator = BarAllocator::new(0x4000, 0x8000).unwrap();
    allocator.reserve(0x4000, 0x1000).unwrap();
    let assignment = assign_i6300esb(&mut pci, &mut allocator).unwrap().unwrap();
    assert_eq!(assignment.base, 0x5000);
    assert_eq!(assignment.size, 0x1000);
    assert_eq!(assignment.bar0_raw, 0x5000);
    assert_eq!(pci.bar_raw(bdf(2)), 0x5000);
    assert_eq!(allocator.reserved_len(), 2);
}

#[test]
fn unsafe_probe_or_write_failures_return_no_assignment() {
    let mut pci = MockPci::new();
    pci.insert(bdf(2), config(), 0);
    let mut allocator = BarAllocator::new(0x4000, 0x8000).unwrap();
    assert!(matches!(
        assign_i6300esb(&mut pci, &mut allocator),
        Err(PciError::InvalidBarSize)
    ));
    assert_eq!(allocator.reserved_len(), 0);

    let mut pci = MockPci::new();
    pci.insert(bdf(2), config(), 0x1000);
    pci.fail_write = Some(3);
    let mut allocator = BarAllocator::new(0x4000, 0x8000).unwrap();
    assert!(matches!(
        assign_i6300esb(&mut pci, &mut allocator),
        Err(PciError::Access(PciAccessError::WriteFailed))
    ));
    assert_eq!(allocator.reserved_len(), 0);
    assert_eq!(pci.bar_raw(bdf(2)), 0x1000);

    let mut pci = MockPci::new();
    pci.insert(bdf(2), config(), 0x1000);
    pci.fail_write = Some(2);
    let mut allocator = BarAllocator::new(0x4000, 0x8000).unwrap();
    assert_eq!(
        assign_i6300esb(&mut pci, &mut allocator),
        Err(PciError::RestoreFailed)
    );
    assert_eq!(allocator.reserved_len(), 0);
}

#[test]
fn restore_readback_detects_ignored_writes_and_read_errors() {
    let mut pci = MockPci::new();
    pci.insert(bdf(2), config(), 0x1000);
    pci.ignore_write = Some(2);
    let mut allocator = BarAllocator::new(0x4000, 0x8000).unwrap();
    assert_eq!(
        assign_i6300esb(&mut pci, &mut allocator),
        Err(PciError::RestoreFailed)
    );
    assert_eq!(allocator.reserved_len(), 0);
    assert_ne!(pci.bar_raw(bdf(2)), 0x1000);

    let mut pci = MockPci::new();
    pci.insert(bdf(2), config(), 0x1000);
    pci.fail_bar_read_at_write = Some(2);
    let mut allocator = BarAllocator::new(0x4000, 0x8000).unwrap();
    assert_eq!(
        assign_i6300esb(&mut pci, &mut allocator),
        Err(PciError::RestoreFailed)
    );
    assert_eq!(allocator.reserved_len(), 0);
}

#[test]
fn final_assignment_readback_detects_ignored_writes_and_read_errors() {
    let mut pci = MockPci::new();
    pci.insert(bdf(2), config(), 0x1000);
    pci.ignore_write = Some(3);
    let mut allocator = BarAllocator::new(0x4000, 0x8000).unwrap();
    assert_eq!(
        assign_i6300esb(&mut pci, &mut allocator),
        Err(PciError::Access(PciAccessError::WriteFailed))
    );
    assert_eq!(allocator.reserved_len(), 0);
    assert_eq!(pci.bar_raw(bdf(2)), 0x1000);

    let mut pci = MockPci::new();
    pci.insert(bdf(2), config(), 0x1000);
    pci.fail_bar_read_at_write = Some(3);
    let mut allocator = BarAllocator::new(0x4000, 0x8000).unwrap();
    assert_eq!(
        assign_i6300esb(&mut pci, &mut allocator),
        Err(PciError::Access(PciAccessError::ReadFailed))
    );
    assert_eq!(allocator.reserved_len(), 0);
    assert_eq!(pci.bar_raw(bdf(2)), 0x1000);
}
