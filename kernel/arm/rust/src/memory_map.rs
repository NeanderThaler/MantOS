//! Which memory of the board the kernel may use: from the device tree of the
//! firmware, or fixed for a board without one.

use mantos_core::pages::MemoryRegion;

use crate::platform::MemoryLayout;

pub const MAX_REGIONS: usize = 24;

pub struct MemoryMap {
    regions: [MemoryRegion; MAX_REGIONS],
    count: usize,
}

impl MemoryMap {
    /// Returns None if the tree is damaged or describes something unexpected.
    pub fn read(tree: &[u8], tree_address: u64) -> Option<Self> {
        if word(tree, 0)? != 0xd00d_feed || word(tree, 4)? as usize != tree.len() {
            return None;
        }
        let structure = block(tree, 8, 36)?;
        let strings = block(tree, 12, 32)?;
        let mut map = Self::empty();
        let mut reservations = tree.get(word(tree, 16)? as usize..)?;
        loop {
            let row = reservations.get(..16)?;
            let base = word64(row, 0)?;
            let size = word64(row, 8)?;
            if (base, size) == (0, 0) {
                break;
            }
            map.push_reserved(base, size)?;
            reservations = reservations.get(16..)?;
        }

        let mut ram = None;
        parse_structure(structure, strings, &mut map, &mut ram)?;
        let tree_length = u64::try_from(tree.len()).ok()?;
        map.push_reserved(tree_address, tree_length)?;
        let ram = ram?;
        if map.count >= MAX_REGIONS {
            return None;
        }
        for index in (0..map.count).rev() {
            let region = *map.regions.get(index)?;
            *map.regions.get_mut(index + 1)? = region;
        }
        *map.regions.get_mut(0)? = ram;
        map.count += 1;
        Some(map)
    }

    /// All RAM of the layout, of which the kept ranges are reserved.
    pub fn fixed(layout: &MemoryLayout) -> Option<Self> {
        let mut map = Self::empty();
        let ram = (layout.ram_limit - layout.ram_start) as u64;
        *map.regions.get_mut(0)? = MemoryRegion::new(layout.ram_start as u64, ram, 1);
        map.count = 1;
        for &(start, end) in layout.kept {
            map.push_reserved(start as u64, (end - start) as u64)?;
        }
        Some(map)
    }

    pub fn regions(&self) -> &[MemoryRegion] {
        self.regions.get(..self.count).unwrap_or(&[])
    }

    fn empty() -> Self {
        Self {
            regions: [MemoryRegion::EMPTY; MAX_REGIONS],
            count: 0,
        }
    }

    fn push_reserved(&mut self, base: u64, length: u64) -> Option<()> {
        if length == 0 {
            return Some(());
        }
        base.checked_add(length)?;
        if self.count >= MAX_REGIONS - 1 {
            return None;
        }
        *self.regions.get_mut(self.count)? = MemoryRegion::new(base, length, 2);
        self.count += 1;
        Some(())
    }
}

fn word(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    Some(u32::from_be_bytes(bytes.get(offset..end)?.try_into().ok()?))
}

fn word64(bytes: &[u8], offset: usize) -> Option<u64> {
    let end = offset.checked_add(8)?;
    Some(u64::from_be_bytes(bytes.get(offset..end)?.try_into().ok()?))
}

fn block(tree: &[u8], offset: usize, size_offset: usize) -> Option<&[u8]> {
    let start = word(tree, offset)? as usize;
    let end = start.checked_add(word(tree, size_offset)? as usize)?;
    tree.get(start..end)
}

fn c_string(bytes: &[u8]) -> Option<(&[u8], usize)> {
    let end = bytes.iter().position(|byte| *byte == 0)?;
    Some((bytes.get(..end)?, end + 1))
}

fn padded(length: usize) -> Option<usize> {
    length.checked_add(3).map(|value| value & !3)
}

fn one_cell(value: &[u8]) -> bool {
    value.len() == 4 && word(value, 0) == Some(1)
}

fn parse_structure(
    structure: &[u8],
    strings: &[u8],
    map: &mut MemoryMap,
    ram: &mut Option<MemoryRegion>,
) -> Option<()> {
    let mut position = 0usize;
    let mut depth = 0usize;
    let mut branch: &[u8] = b"";
    let mut root_seen = false;
    let mut root_open = false;
    let mut ended = false;

    loop {
        let token = word(structure, position)?;
        position = position.checked_add(4)?;
        match token {
            1 => {
                let (name, consumed) = c_string(structure.get(position..)?)?;
                let advance = name.len().checked_add(4)? & !3;
                if consumed > advance {
                    return None;
                }
                position = position.checked_add(advance)?;
                if position > structure.len() {
                    return None;
                }
                depth = depth.checked_add(1)?;
                if depth == 1 {
                    if root_seen || !name.is_empty() {
                        return None;
                    }
                    root_open = true;
                }
                if depth == 2 {
                    branch = name;
                }
            }
            2 => {
                if depth == 0 {
                    return None;
                }
                if depth == 1 {
                    if !root_open {
                        return None;
                    }
                    root_open = false;
                    root_seen = true;
                }
                depth = depth.checked_sub(1)?;
            }
            3 => {
                if depth == 0 {
                    return None;
                }
                let length = word(structure, position)? as usize;
                let name_offset = word(structure, position.checked_add(4)?)? as usize;
                let (name, _) = c_string(strings.get(name_offset..)?)?;
                if name.is_empty() {
                    return None;
                }
                position = position.checked_add(8)?;
                let value_end = position.checked_add(length)?;
                let value = structure.get(position..value_end)?;
                position = position.checked_add(padded(length)?)?;
                if position > structure.len() {
                    return None;
                }
                match (depth, branch, name) {
                    (1, _, b"#address-cells" | b"#size-cells") => {
                        if !one_cell(value) {
                            return None;
                        }
                    }
                    (2, b"reserved-memory", b"#address-cells" | b"#size-cells") => {
                        if !one_cell(value) {
                            return None;
                        }
                    }
                    (2, b"memory@0" | b"memory", b"reg") => {
                        if value.len() != 8 || ram.is_some() {
                            return None;
                        }
                        let base = word(value, 0)? as u64;
                        let size = word(value, 4)? as u64;
                        if base != 0 || size == 0 {
                            return None;
                        }
                        base.checked_add(size)?;
                        *ram = Some(MemoryRegion::new(base, size, 1));
                    }
                    (3, b"reserved-memory", b"reg") => {
                        if value.len() % 8 != 0 {
                            return None;
                        }
                        for pair in value.chunks_exact(8) {
                            let base = word(pair, 0)? as u64;
                            let size = word(pair, 4)? as u64;
                            map.push_reserved(base, size)?;
                        }
                    }
                    _ => {}
                }
            }
            4 => {}
            9 => {
                if depth != 0 || !root_seen || root_open {
                    return None;
                }
                ended = true;
                break;
            }
            _ => return None,
        }
    }
    if !ended || !structure.get(position..)?.iter().all(|byte| *byte == 0) {
        return None;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use mantos_core::blocks::usable_ranges;
    use std::vec;
    use std::vec::Vec;

    const RAM_SIZE: u32 = 448 * 1024 * 1024;
    const TREE_ADDRESS: u64 = 0x0030_0000;

    struct Builder {
        structure: Vec<u8>,
        strings: Vec<u8>,
        reservations: Vec<u8>,
    }

    impl Builder {
        fn new() -> Self {
            Self {
                structure: Vec::new(),
                strings: Vec::new(),
                reservations: Vec::new(),
            }
        }

        fn reservation(&mut self, base: u64, size: u64) {
            self.reservations.extend_from_slice(&base.to_be_bytes());
            self.reservations.extend_from_slice(&size.to_be_bytes());
        }

        fn begin(&mut self, name: &str) {
            self.structure.extend_from_slice(&1u32.to_be_bytes());
            self.structure.extend_from_slice(name.as_bytes());
            self.structure.push(0);
            while self.structure.len() % 4 != 0 {
                self.structure.push(0);
            }
        }

        fn end_node(&mut self) {
            self.structure.extend_from_slice(&2u32.to_be_bytes());
        }

        fn prop(&mut self, name: &str, value: &[u8]) {
            let offset = self.strings.len() as u32;
            self.strings.extend_from_slice(name.as_bytes());
            self.strings.push(0);
            self.structure.extend_from_slice(&3u32.to_be_bytes());
            self.structure
                .extend_from_slice(&(value.len() as u32).to_be_bytes());
            self.structure.extend_from_slice(&offset.to_be_bytes());
            self.structure.extend_from_slice(value);
            while self.structure.len() % 4 != 0 {
                self.structure.push(0);
            }
        }

        fn finish(mut self) -> Vec<u8> {
            self.reservations.extend_from_slice(&[0; 16]);
            let reservation_offset = 40usize;
            let structure_offset = reservation_offset + self.reservations.len();
            let strings_offset = structure_offset + self.structure.len();
            let total = strings_offset + self.strings.len();
            let mut tree = vec![0; total];
            put_u32(&mut tree, 0, 0xd00d_feed);
            put_u32(&mut tree, 4, total as u32);
            put_u32(&mut tree, 8, structure_offset as u32);
            put_u32(&mut tree, 12, strings_offset as u32);
            put_u32(&mut tree, 16, reservation_offset as u32);
            put_u32(&mut tree, 20, 17);
            put_u32(&mut tree, 24, 16);
            put_u32(&mut tree, 32, self.strings.len() as u32);
            put_u32(&mut tree, 36, self.structure.len() as u32);
            tree[reservation_offset..structure_offset].copy_from_slice(&self.reservations);
            tree[structure_offset..strings_offset].copy_from_slice(&self.structure);
            tree[strings_offset..].copy_from_slice(&self.strings);
            tree
        }
    }

    fn put_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    }

    fn cells(builder: &mut Builder) {
        builder.prop("#address-cells", &1u32.to_be_bytes());
        builder.prop("#size-cells", &1u32.to_be_bytes());
    }

    fn valid_tree() -> Vec<u8> {
        let mut builder = Builder::new();
        builder.reservation(0x0010_0000, 0x2000);
        builder.reservation(0x0040_0000, 0);
        builder.begin("");
        cells(&mut builder);
        builder.begin("memory@0");
        let mut ram = Vec::new();
        ram.extend_from_slice(&0u32.to_be_bytes());
        ram.extend_from_slice(&RAM_SIZE.to_be_bytes());
        builder.prop("reg", &ram);
        builder.end_node();
        builder.begin("reserved-memory");
        cells(&mut builder);
        builder.begin("child");
        let mut reserved = Vec::new();
        for (base, size) in [(0x0020_0000u32, 0x3000u32), (0x0028_0000, 0x1000)] {
            reserved.extend_from_slice(&base.to_be_bytes());
            reserved.extend_from_slice(&size.to_be_bytes());
        }
        builder.prop("reg", &reserved);
        builder.end_node();
        builder.begin("os-owned");
        builder.prop("size", &0x1000u32.to_be_bytes());
        builder.end_node();
        builder.end_node();
        builder.end_node();
        builder.structure.extend_from_slice(&9u32.to_be_bytes());
        builder.finish()
    }

    #[test]
    fn reads_ram_reservations_and_the_tree() {
        let tree = valid_tree();
        let map = MemoryMap::read(&tree, TREE_ADDRESS).unwrap();
        let regions = map.regions();
        assert_eq!(regions.len(), 5);
        assert_eq!(
            (regions[0].base, regions[0].length, regions[0].kind),
            (0, RAM_SIZE as u64, 1)
        );
        assert_eq!(
            (regions[1].base, regions[1].length, regions[1].kind),
            (0x0010_0000, 0x2000, 2)
        );
        assert_eq!((regions[2].base, regions[2].length), (0x0020_0000, 0x3000));
        assert_eq!((regions[3].base, regions[3].length), (0x0028_0000, 0x1000));
        assert_eq!(
            (regions[4].base, regions[4].length, regions[4].kind),
            (TREE_ADDRESS, tree.len() as u64, 2)
        );
        assert!(regions.iter().all(|region| region.base != 0x0040_0000));
    }

    #[test]
    fn child_without_reg_is_ignored() {
        let tree = valid_tree();
        let map = MemoryMap::read(&tree, TREE_ADDRESS).unwrap();
        assert!(!map
            .regions()
            .iter()
            .any(|region| region.base == 0x0050_0000));
        assert_eq!(map.regions().len(), 5);
    }

    #[test]
    fn reserved_ranges_are_not_handed_out() {
        let tree = valid_tree();
        let map = MemoryMap::read(&tree, TREE_ADDRESS).unwrap();
        let mut ranges = Vec::new();
        usable_ranges(map.regions(), &[], &mut |start, end| ranges.push((start, end)));
        assert!(ranges.iter().any(|&(start, _)| start == 0x0010_2000));
        assert!(ranges.iter().all(|&(start, end)| end <= 0x0010_0000 || start >= 0x0010_2000));
    }

    #[test]
    fn duplicate_memory_reg_is_rejected() {
        let mut builder = Builder::new();
        builder.begin("");
        cells(&mut builder);
        builder.begin("memory");
        let reg = [0u32.to_be_bytes(), RAM_SIZE.to_be_bytes()].concat();
        builder.prop("reg", &reg);
        builder.prop("reg", &reg);
        builder.end_node();
        builder.end_node();
        builder.structure.extend_from_slice(&9u32.to_be_bytes());
        let tree = builder.finish();
        assert!(MemoryMap::read(&tree, TREE_ADDRESS).is_none());
    }

    #[test]
    fn wrong_cell_sizes_are_rejected() {
        for reserved in [false, true] {
            let mut builder = Builder::new();
            builder.begin("");
            builder.prop(
                "#address-cells",
                &if reserved { 1u32 } else { 2 }.to_be_bytes(),
            );
            builder.prop("#size-cells", &1u32.to_be_bytes());
            builder.begin("memory");
            let reg = [0u32.to_be_bytes(), RAM_SIZE.to_be_bytes()].concat();
            builder.prop("reg", &reg);
            builder.end_node();
            builder.begin("reserved-memory");
            builder.prop(
                "#address-cells",
                &if reserved { 2u32 } else { 1 }.to_be_bytes(),
            );
            builder.prop("#size-cells", &1u32.to_be_bytes());
            builder.end_node();
            builder.end_node();
            builder.structure.extend_from_slice(&9u32.to_be_bytes());
            let tree = builder.finish();
            assert!(MemoryMap::read(&tree, TREE_ADDRESS).is_none());
        }
    }

    #[test]
    fn damaged_header_is_rejected() {
        let mut tree = valid_tree();
        tree[0] = 0;
        assert!(MemoryMap::read(&tree, TREE_ADDRESS).is_none());
        let mut tree = valid_tree();
        let wrong_size = tree.len() as u32 + 1;
        put_u32(&mut tree, 4, wrong_size);
        assert!(MemoryMap::read(&tree, TREE_ADDRESS).is_none());
    }

    #[test]
    fn too_many_reservations_are_rejected() {
        let mut builder = Builder::new();
        for index in 0..MAX_REGIONS - 1 {
            builder.reservation(0x0100_0000 + (index as u64) * 0x1000, 0x1000);
        }
        builder.begin("");
        builder.begin("memory");
        let reg = [0u32.to_be_bytes(), RAM_SIZE.to_be_bytes()].concat();
        builder.prop("reg", &reg);
        builder.end_node();
        builder.end_node();
        builder.structure.extend_from_slice(&9u32.to_be_bytes());
        let tree = builder.finish();
        assert!(MemoryMap::read(&tree, TREE_ADDRESS).is_none());
    }

    #[test]
    fn truncation_and_byte_changes_never_panic() {
        let tree = valid_tree();
        for length in 0..tree.len() {
            let mut truncated = tree[..length].to_vec();
            let _ = MemoryMap::read(&truncated, TREE_ADDRESS);
            if length >= 8 {
                put_u32(&mut truncated, 4, length as u32);
                let _ = MemoryMap::read(&truncated, TREE_ADDRESS);
            }
        }
        for index in 0..tree.len() {
            let original = tree[index];
            for value in 0..=u8::MAX {
                if value == original {
                    continue;
                }
                let mut changed = tree.clone();
                changed[index] = value;
                let _ = MemoryMap::read(&changed, TREE_ADDRESS);
            }
        }
    }
}
