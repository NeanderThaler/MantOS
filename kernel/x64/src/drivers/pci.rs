use crate::drivers::port::{inl, inw, outl, outw};

const CONFIG_ADDRESS: u16 = 0xcf8;
const CONFIG_DATA: u16 = 0xcfc;

#[derive(Clone, Copy)]
pub struct PciDevice {
    pub bus: u8,
    pub slot: u8,
    pub function: u8,
    pub vendor: u16,
    pub bar0: u32,
    pub command: u16,
}

fn decode_memory_bar(low: u32, high: u32) -> Option<u64> {
    if low & 1 != 0 {
        return None;
    }
    let high = match low & 0x6 {
        0x0 => 0,
        0x4 => high,
        _ => return None,
    };
    let address = u64::from(low & !0xf) | (u64::from(high) << 32);
    (address != 0 && address & 0xfff == 0).then_some(address)
}

/// Returns the page-aligned BAR0 memory address, including a 64-bit upper half.
pub fn memory_bar(device: &PciDevice) -> Option<u64> {
    let high = if device.bar0 & 0x6 == 0x4 {
        read32(device.bus, device.slot, device.function, 0x14)
    } else {
        0
    };
    decode_memory_bar(device.bar0, high)
}

#[cfg(test)]
mod tests {
    use super::decode_memory_bar;

    #[test]
    fn memory_bar_accepts_only_32_bit_and_64_bit_memory_encodings() {
        assert_eq!(decode_memory_bar(0x0000_1000, 0), Some(0x1000));
        assert_eq!(decode_memory_bar(0x0000_1000, u32::MAX), Some(0x1000));
        assert_eq!(decode_memory_bar(0x0000_1004, 1), Some(0x1_0000_1000));
        assert_eq!(decode_memory_bar(0x0000_1002, 0), None);
        assert_eq!(decode_memory_bar(0x0000_1006, 0), None);
        assert_eq!(decode_memory_bar(0x0000_1001, 0), None);
    }

    #[test]
    fn memory_bar_rejects_zero_and_unaligned_addresses() {
        assert_eq!(decode_memory_bar(0, 0), None);
        assert_eq!(decode_memory_bar(0x0000_1010, 0), None);
    }
}

fn address(bus: u8, slot: u8, function: u8, offset: u8) -> u32 {
    0x8000_0000
        | (u32::from(bus) << 16)
        | (u32::from(slot) << 11)
        | (u32::from(function) << 8)
        | u32::from(offset & 0xfc)
}

pub fn read32(bus: u8, slot: u8, function: u8, offset: u8) -> u32 {
    outl(CONFIG_ADDRESS, address(bus, slot, function, offset));
    inl(CONFIG_DATA)
}

pub fn read16(bus: u8, slot: u8, function: u8, offset: u8) -> u16 {
    outl(
        CONFIG_ADDRESS,
        address(bus, slot, function, offset),
    );
    inw(CONFIG_DATA + u16::from(offset & 2))
}

pub fn write16(bus: u8, slot: u8, function: u8, offset: u8, value: u16) {
    outl(
        CONFIG_ADDRESS,
        address(bus, slot, function, offset),
    );
    outw(CONFIG_DATA + u16::from(offset & 2), value);
}

pub fn interrupt_line(bus: u8, slot: u8, function: u8) -> u8 {
    read32(bus, slot, function, 0x3c) as u8
}

pub fn write32(bus: u8, slot: u8, function: u8, offset: u8, value: u32) {
    outl(CONFIG_ADDRESS, address(bus, slot, function, offset));
    outl(CONFIG_DATA, value);
}

/// Forbids every device but the bridges to read or write memory by itself. A
/// driver allows it again when it sets its device up.
#[cfg(all(not(test), target_os = "none"))]
pub fn stop_dma() {
    const COMMAND: u8 = 0x04;
    const BUS_MASTER: u16 = 1 << 2;
    const BRIDGE: u32 = 0x06;
    for (bus, slot) in (0..=255u8).flat_map(|bus| (0..32u8).map(move |slot| (bus, slot))) {
        for function in 0..8u8 {
            if read32(bus, slot, function, 0) & 0xffff == 0xffff
                || read32(bus, slot, function, 0x08) >> 24 == BRIDGE
            {
                continue;
            }
            let command = read16(bus, slot, function, COMMAND);
            if command & BUS_MASTER != 0 {
                write16(bus, slot, function, COMMAND, command & !BUS_MASTER);
            }
        }
    }
}

/// The first device with this class, subclass and programming interface.
pub fn find_class(class: u32) -> Option<PciDevice> {
    for (bus, slot) in (0..=255u8).flat_map(|bus| (0..32u8).map(move |slot| (bus, slot))) {
        for function in 0..8u8 {
            let id = read32(bus, slot, function, 0);
            if id & 0xffff == 0xffff || read32(bus, slot, function, 0x08) >> 8 != class {
                continue;
            }
            return Some(PciDevice {
                bus,
                slot,
                function,
                vendor: id as u16,
                bar0: read32(bus, slot, function, 0x10),
                command: read16(bus, slot, function, 0x04),
            });
        }
    }
    None
}

pub fn find(vendor: u16, device: u16) -> Option<PciDevice> {
    for (bus, slot) in (0..=255u8).flat_map(|bus| (0..32u8).map(move |slot| (bus, slot))) {
        for function in 0..8u8 {
            let id = read32(bus, slot, function, 0);
            if id & 0xffff != u32::from(vendor) || (id >> 16) != u32::from(device) {
                continue;
            }
            return Some(PciDevice {
                bus,
                slot,
                function,
                vendor,
                bar0: read32(bus, slot, function, 0x10),
                command: read16(bus, slot, function, 0x04),
            });
        }
    }
    None
}
