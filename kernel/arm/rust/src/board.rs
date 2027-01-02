//! BCM2835-only early boot. The firmware supplies a flattened device tree in r2.
#[cfg(target_arch = "arm")]
use crate::usb::Error;
#[cfg(target_arch = "arm")]
use mantos_core::{BootInfo, MemoryRange};

#[cfg(target_arch = "arm")]
const EARLY_IMAGE_END: u64 = 0x18000;
#[cfg(target_arch = "arm")]
const CHECKPOINT_START: u64 = 0x8000;
#[cfg(target_arch = "arm")]
const CHECKPOINT_END: u64 = EARLY_IMAGE_END;
#[cfg(target_arch = "arm")]
const MAX_DT_RESERVATIONS: usize = 16;

/// Peripheral address used by the BCM2835 SD-host device-tree binding.
pub const SDHOST_DT_PERIPHERAL_BASE: u32 = 0x7e20_2000;
/// CPU physical address after the BCM2835 SoC peripheral translation.
pub const SDHOST_DT_CPU_BASE: u32 = 0x2020_2000;
/// Compatible string required for the BCM2835 SD-host controller.
pub const SDHOST_DT_COMPATIBLE: &[u8] = b"brcm,bcm2835-sdhost";
/// Bytes needed to contain the SDHBLC register (offset 0x50, width four).
pub const SDHOST_DT_MIN_REGISTER_SIZE: u32 = 0x54;

const MAX_DT_DEPTH: usize = 16;
const MAX_DT_RANGES: usize = 16;
const MAX_REFERENCE_BYTES: usize = 32;
const MAX_PINCTRL_NAMES_BYTES: usize = 64;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SdHostDtError {
    InvalidTree,
    MissingSdHost,
    Incompatible,
    MissingStatus,
    Disabled,
    MissingSoc,
    InvalidSoc,
    MissingRanges,
    InvalidRanges,
    AddressMismatch,
    InvalidRegisterWindow,
    MissingInterrupt,
    InvalidInterrupt,
    MissingClock,
    InvalidClock,
    MissingPinctrl,
    InvalidPinctrl,
}

/// Checked, read-only description of an SD-host device-tree node.
///
/// This value contains arithmetic metadata only. It is not a mapping or an MMIO
/// adapter and does not establish that the hardware is usable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SdHostDeviceTree {
    pub peripheral_base: u32,
    pub cpu_base: u32,
    pub register_size: u32,
    pub interrupt_cells: u32,
    pub clock_cells: u32,
    pub pinctrl_cells: u32,
}

#[derive(Clone, Copy)]
struct DtNode<'a> {
    name: &'a [u8],
    compatible: Option<&'a [u8]>,
    status: Option<&'a [u8]>,
    reg: Option<&'a [u8]>,
    ranges: Option<&'a [u8]>,
    address_cells: Option<&'a [u8]>,
    size_cells: Option<&'a [u8]>,
    interrupts: Option<&'a [u8]>,
    clocks: Option<&'a [u8]>,
    pinctrl_names: Option<&'a [u8]>,
    pinctrl_0: Option<&'a [u8]>,
}

impl<'a> DtNode<'a> {
    const fn new(name: &'a [u8]) -> Self {
        Self {
            name,
            compatible: None,
            status: None,
            reg: None,
            ranges: None,
            address_cells: None,
            size_cells: None,
            interrupts: None,
            clocks: None,
            pinctrl_names: None,
            pinctrl_0: None,
        }
    }

    fn set_property(&mut self, name: &[u8], value: &'a [u8]) -> Result<(), SdHostDtError> {
        let slot = match name {
            b"compatible" => &mut self.compatible,
            b"status" => &mut self.status,
            b"reg" => &mut self.reg,
            b"ranges" => &mut self.ranges,
            b"#address-cells" => &mut self.address_cells,
            b"#size-cells" => &mut self.size_cells,
            b"interrupts" => &mut self.interrupts,
            b"clocks" => &mut self.clocks,
            b"pinctrl-names" => &mut self.pinctrl_names,
            b"pinctrl-0" => &mut self.pinctrl_0,
            _ => return Ok(()),
        };
        if slot.is_some() {
            return Err(SdHostDtError::InvalidTree);
        }
        *slot = Some(value);
        Ok(())
    }

    fn validate_strings(&self) -> Result<(), SdHostDtError> {
        if let Some(value) = self.compatible {
            validate_string_list(value)?;
        }
        if let Some(value) = self.status {
            single_string(value)?;
        }
        Ok(())
    }
}

struct ParsedTree<'a> {
    root: DtNode<'a>,
    soc: DtNode<'a>,
    sdhost: Option<DtNode<'a>>,
    named_sdhost: Option<DtNode<'a>>,
}

struct DtBlocks<'a> {
    structure: &'a [u8],
    strings: &'a [u8],
}

fn dt_slice(tree: &[u8], offset: u32, size: u32) -> Result<&[u8], SdHostDtError> {
    let start = offset as usize;
    let end = start
        .checked_add(size as usize)
        .ok_or(SdHostDtError::InvalidTree)?;
    tree.get(start..end).ok_or(SdHostDtError::InvalidTree)
}

impl<'a> DtBlocks<'a> {
    fn new(tree: &'a [u8]) -> Result<Self, SdHostDtError> {
        if tree.len() < 40
            || word(tree, 0) != Some(0xd00d_feed)
            || word(tree, 4).map(|size| size as usize) != Some(tree.len())
            || !matches!(word(tree, 20), Some(16) | Some(17))
            || word(tree, 24).map(|version| version > 17) != Some(false)
        {
            return Err(SdHostDtError::InvalidTree);
        }
        let structure_offset = word(tree, 8).ok_or(SdHostDtError::InvalidTree)?;
        let strings_offset = word(tree, 12).ok_or(SdHostDtError::InvalidTree)?;
        let reservation_offset = word(tree, 16).ok_or(SdHostDtError::InvalidTree)?;
        let strings_size = word(tree, 32).ok_or(SdHostDtError::InvalidTree)?;
        let structure_size = word(tree, 36).ok_or(SdHostDtError::InvalidTree)?;
        if structure_offset & 3 != 0 || reservation_offset & 7 != 0 {
            return Err(SdHostDtError::InvalidTree);
        }
        let structure = dt_slice(tree, structure_offset, structure_size)?;
        let strings = dt_slice(tree, strings_offset, strings_size)?;
        let structure_end = structure_offset as u64 + structure_size as u64;
        let strings_end = strings_offset as u64 + strings_size as u64;
        if (structure_offset as u64) < strings_end
            && (strings_offset as u64) < structure_end
        {
            return Err(SdHostDtError::InvalidTree);
        }

        // The reservation map precedes the structure in a conventional DTB.
        // Bound its scan so a missing terminator cannot run into another block.
        let reservation_end = core::cmp::min(structure_offset, strings_offset) as usize;
        let reservations = tree
            .get(reservation_offset as usize..reservation_end)
            .ok_or(SdHostDtError::InvalidTree)?;
        let mut position = 0usize;
        loop {
            let end = position
                .checked_add(16)
                .ok_or(SdHostDtError::InvalidTree)?;
            let row = reservations
                .get(position..end)
                .ok_or(SdHostDtError::InvalidTree)?;
            position = end;
            if row.iter().all(|byte| *byte == 0) {
                break;
            }
        }
        Ok(Self { structure, strings })
    }
}

fn single_string(value: &[u8]) -> Result<&[u8], SdHostDtError> {
    let end = value
        .iter()
        .position(|byte| *byte == 0)
        .ok_or(SdHostDtError::InvalidTree)?;
    if end == 0 || end + 1 != value.len() {
        return Err(SdHostDtError::InvalidTree);
    }
    Ok(&value[..end])
}

fn validate_string_list(value: &[u8]) -> Result<(), SdHostDtError> {
    if value.is_empty() {
        return Err(SdHostDtError::InvalidTree);
    }
    let mut rest = value;
    while !rest.is_empty() {
        let end = rest
            .iter()
            .position(|byte| *byte == 0)
            .ok_or(SdHostDtError::InvalidTree)?;
        if end == 0 {
            return Err(SdHostDtError::InvalidTree);
        }
        rest = &rest[end + 1..];
    }
    Ok(())
}

fn string_list_contains(value: &[u8], expected: &[u8]) -> Result<bool, SdHostDtError> {
    validate_string_list(value)?;
    Ok(value
        .split(|byte| *byte == 0)
        .any(|string| !string.is_empty() && string == expected))
}

fn one_cell(value: Option<&[u8]>) -> Result<u32, SdHostDtError> {
    let value = value.ok_or(SdHostDtError::InvalidSoc)?;
    if value.len() != 4 {
        return Err(SdHostDtError::InvalidSoc);
    }
    word(value, 0).ok_or(SdHostDtError::InvalidSoc)
}

fn parse_tree(tree: &[u8]) -> Result<ParsedTree<'_>, SdHostDtError> {
    let blocks = DtBlocks::new(tree)?;
    let mut stack = [DtNode::new(b""); MAX_DT_DEPTH];
    let mut depth = 0usize;
    let mut position = 0usize;
    let mut root = None;
    let mut soc = None;
    let mut sdhost = None;
    let mut named_sdhost = None;

    loop {
        let token = word(blocks.structure, position).ok_or(SdHostDtError::InvalidTree)?;
        position = position
            .checked_add(4)
            .ok_or(SdHostDtError::InvalidTree)?;
        match token {
            1 => {
                if depth >= MAX_DT_DEPTH {
                    return Err(SdHostDtError::InvalidTree);
                }
                let name = c_string(blocks.structure.get(position..).ok_or(SdHostDtError::InvalidTree)?)
                    .ok_or(SdHostDtError::InvalidTree)?;
                let advance = name
                    .len()
                    .checked_add(4)
                    .ok_or(SdHostDtError::InvalidTree)?
                    & !3;
                if name.len() >= advance
                    || position
                        .checked_add(advance)
                        .ok_or(SdHostDtError::InvalidTree)?
                        > blocks.structure.len()
                {
                    return Err(SdHostDtError::InvalidTree);
                }
                position = position
                    .checked_add(advance)
                    .ok_or(SdHostDtError::InvalidTree)?;
                stack[depth] = DtNode::new(name);
                depth += 1;
            }
            2 => {
                if depth == 0 {
                    return Err(SdHostDtError::InvalidTree);
                }
                let node = stack[depth - 1];
                node.validate_strings()?;
                if depth == 1 {
                    if !node.name.is_empty() || root.is_some() {
                        return Err(SdHostDtError::InvalidTree);
                    }
                    root = Some(node);
                } else if depth == 2 && node.name == b"soc" {
                    if soc.is_some() {
                        return Err(SdHostDtError::InvalidTree);
                    }
                    soc = Some(node);
                }

                let under_soc = depth == 3
                    && stack
                        .get(1)
                        .map(|parent| parent.name == b"soc")
                        .unwrap_or(false);
                if under_soc {
                    if valid_sdhost_name(node.name, SDHOST_DT_PERIPHERAL_BASE) {
                        if named_sdhost.is_some() {
                            return Err(SdHostDtError::InvalidTree);
                        }
                        named_sdhost = Some(node);
                    }
                    if let Some(compatible) = node.compatible {
                        if string_list_contains(compatible, SDHOST_DT_COMPATIBLE)? {
                            if sdhost.is_some() {
                                return Err(SdHostDtError::InvalidTree);
                            }
                            sdhost = Some(node);
                        }
                    }
                } else if let Some(compatible) = node.compatible {
                    if string_list_contains(compatible, SDHOST_DT_COMPATIBLE)? {
                        return Err(SdHostDtError::InvalidTree);
                    }
                }
                depth -= 1;
            }
            3 => {
                if depth == 0 {
                    return Err(SdHostDtError::InvalidTree);
                }
                let length = word(blocks.structure, position)
                    .ok_or(SdHostDtError::InvalidTree)?
                    as usize;
                let name_offset = word(
                    blocks.structure,
                    position
                        .checked_add(4)
                        .ok_or(SdHostDtError::InvalidTree)?,
                )
                .ok_or(SdHostDtError::InvalidTree)?
                as usize;
                let name = c_string(
                    blocks
                        .strings
                        .get(name_offset..)
                        .ok_or(SdHostDtError::InvalidTree)?,
                )
                .ok_or(SdHostDtError::InvalidTree)?;
                if name.is_empty() {
                    return Err(SdHostDtError::InvalidTree);
                }
                position = position
                    .checked_add(8)
                    .ok_or(SdHostDtError::InvalidTree)?;
                let value_end = position
                    .checked_add(length)
                    .ok_or(SdHostDtError::InvalidTree)?;
                let value = blocks
                    .structure
                    .get(position..value_end)
                    .ok_or(SdHostDtError::InvalidTree)?;
                let advance = length
                    .checked_add(3)
                    .ok_or(SdHostDtError::InvalidTree)?
                    & !3;
                position = position
                    .checked_add(advance)
                    .ok_or(SdHostDtError::InvalidTree)?;
                if position > blocks.structure.len() {
                    return Err(SdHostDtError::InvalidTree);
                }
                stack[depth - 1].set_property(name, value)?;
            }
            4 => {}
            9 => {
                if depth != 0 {
                    return Err(SdHostDtError::InvalidTree);
                }
                break;
            }
            _ => return Err(SdHostDtError::InvalidTree),
        }
    }
    if !blocks.structure[position..]
        .iter()
        .all(|byte| *byte == 0)
    {
        return Err(SdHostDtError::InvalidTree);
    }
    Ok(ParsedTree {
        root: root.ok_or(SdHostDtError::InvalidTree)?,
        soc: soc.ok_or(SdHostDtError::MissingSoc)?,
        sdhost,
        named_sdhost,
    })
}

fn valid_sdhost_name(name: &[u8], peripheral_base: u32) -> bool {
    if name == b"mmc" {
        return true;
    }
    if name.len() <= 4 || &name[..4] != b"mmc@" {
        return false;
    }
    let mut value = 0u32;
    for digit in &name[4..] {
        let digit = match digit {
            b'0'..=b'9' => (digit - b'0') as u32,
            b'a'..=b'f' => (digit - b'a' + 10) as u32,
            b'A'..=b'F' => (digit - b'A' + 10) as u32,
            _ => return false,
        };
        let Some(next) = value.checked_mul(16).and_then(|v| v.checked_add(digit)) else {
            return false;
        };
        value = next;
    }
    value == peripheral_base
}

fn bounded_cells(value: &[u8], minimum: usize) -> Result<u32, SdHostDtError> {
    if value.is_empty()
        || value.len() % 4 != 0
        || value.len() > MAX_REFERENCE_BYTES
        || value.len() / 4 < minimum
    {
        return Err(SdHostDtError::InvalidTree);
    }
    Ok((value.len() / 4) as u32)
}

/// Validates a synthetic or firmware-provided BCM2835 SD-host DTB without
/// allocation, MMIO, mapping creation, or device configuration.
pub fn validate_sdhost_dt(tree: &[u8]) -> Result<SdHostDeviceTree, SdHostDtError> {
    let parsed = parse_tree(tree)?;
    let node = match (parsed.sdhost, parsed.named_sdhost) {
        (Some(node), Some(named)) if node.name == named.name => node,
        (Some(_), Some(_)) => return Err(SdHostDtError::InvalidTree),
        (Some(node), None) => node,
        (None, Some(_)) => return Err(SdHostDtError::Incompatible),
        (None, None) => return Err(SdHostDtError::MissingSdHost),
    };
    if one_cell(parsed.root.address_cells)? != 1 || one_cell(parsed.root.size_cells)? != 1 {
        return Err(SdHostDtError::InvalidSoc);
    }
    if one_cell(parsed.soc.address_cells)? != 1 || one_cell(parsed.soc.size_cells)? != 1 {
        return Err(SdHostDtError::InvalidSoc);
    }

    let status = node.status.ok_or(SdHostDtError::MissingStatus)?;
    match single_string(status)? {
        b"okay" | b"ok" => {}
        _ => return Err(SdHostDtError::Disabled),
    }
    let compatible = node.compatible.ok_or(SdHostDtError::Incompatible)?;
    if !string_list_contains(compatible, SDHOST_DT_COMPATIBLE)? {
        return Err(SdHostDtError::Incompatible);
    }

    let reg = node.reg.ok_or(SdHostDtError::InvalidRegisterWindow)?;
    if reg.len() != 8 {
        return Err(SdHostDtError::InvalidRegisterWindow);
    }
    let peripheral_base = word(reg, 0).ok_or(SdHostDtError::InvalidRegisterWindow)?;
    let register_size = word(reg, 4).ok_or(SdHostDtError::InvalidRegisterWindow)?;
    if peripheral_base != SDHOST_DT_PERIPHERAL_BASE
        || register_size < SDHOST_DT_MIN_REGISTER_SIZE
        || register_size & 3 != 0
        || SDHOST_DT_CPU_BASE as u64 + register_size as u64 > 1u64 << 32
        || !valid_sdhost_name(node.name, peripheral_base)
    {
        return Err(SdHostDtError::InvalidRegisterWindow);
    }

    let ranges = parsed.soc.ranges.ok_or(SdHostDtError::MissingRanges)?;
    if ranges.is_empty()
        || ranges.len() % 12 != 0
        || ranges.len() / 12 > MAX_DT_RANGES
    {
        return Err(SdHostDtError::InvalidRanges);
    }
    let mut cpu_base = None;
    for entry in ranges.chunks_exact(12) {
        let child_base = word(entry, 0).ok_or(SdHostDtError::InvalidRanges)?;
        let parent_base = word(entry, 4).ok_or(SdHostDtError::InvalidRanges)?;
        let child_size = word(entry, 8).ok_or(SdHostDtError::InvalidRanges)?;
        let child_end = child_base as u64 + child_size as u64;
        let parent_end = parent_base as u64 + child_size as u64;
        if child_size == 0 || child_end > 1u64 << 32 || parent_end > 1u64 << 32 {
            return Err(SdHostDtError::InvalidRanges);
        }
        if peripheral_base < child_base {
            continue;
        }
        let offset = peripheral_base as u64 - child_base as u64;
        if offset >= child_size as u64 {
            continue;
        }
        if cpu_base.is_some() {
            return Err(SdHostDtError::InvalidRanges);
        }
        if offset + register_size as u64 > child_size as u64 {
            return Err(SdHostDtError::InvalidRanges);
        }
        let translated_base = parent_base as u64 + offset;
        if translated_base != SDHOST_DT_CPU_BASE as u64 {
            return Err(SdHostDtError::AddressMismatch);
        }
        cpu_base = Some(translated_base as u32);
    }
    let cpu_base = cpu_base.ok_or(SdHostDtError::AddressMismatch)?;

    let interrupts = node
        .interrupts
        .ok_or(SdHostDtError::MissingInterrupt)?;
    let interrupt_cells = bounded_cells(interrupts, 1)
        .map_err(|_| SdHostDtError::InvalidInterrupt)?;
    let clocks = node.clocks.ok_or(SdHostDtError::MissingClock)?;
    let clock_cells = bounded_cells(clocks, 1).map_err(|_| SdHostDtError::InvalidClock)?;
    if word(clocks, 0) == Some(0) {
        return Err(SdHostDtError::InvalidClock);
    }
    let pinctrl_names = node
        .pinctrl_names
        .ok_or(SdHostDtError::MissingPinctrl)?;
    if pinctrl_names.len() > MAX_PINCTRL_NAMES_BYTES {
        return Err(SdHostDtError::InvalidPinctrl);
    }
    validate_string_list(pinctrl_names).map_err(|_| SdHostDtError::InvalidPinctrl)?;
    let name_count = pinctrl_names
        .iter()
        .filter(|byte| **byte == 0)
        .count();
    if name_count != 1 {
        return Err(SdHostDtError::InvalidPinctrl);
    }
    let pinctrl = node.pinctrl_0.ok_or(SdHostDtError::MissingPinctrl)?;
    let pinctrl_cells =
        bounded_cells(pinctrl, 1).map_err(|_| SdHostDtError::InvalidPinctrl)?;
    if word(pinctrl, 0) == Some(0) {
        return Err(SdHostDtError::InvalidPinctrl);
    }

    Ok(SdHostDeviceTree {
        peripheral_base,
        cpu_base,
        register_size,
        interrupt_cells,
        clock_cells,
        pinctrl_cells,
    })
}


fn word(bytes: &[u8], pos: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(pos..pos.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn c_string(bytes: &[u8]) -> Option<&[u8]> {
    Some(&bytes[..bytes.iter().position(|b| *b == 0)?])
}

// The image, stack and all DMA buffers are statically linked inside this window.
#[cfg(target_arch = "arm")]
fn overlaps_until(start: u64, size: u64, image_end: u64) -> bool {
    size != 0 && start < image_end && start.saturating_add(size) > CHECKPOINT_START
}

#[cfg(target_arch = "arm")]
fn push_range(
    ranges: &mut [MemoryRange; MAX_DT_RESERVATIONS + 1],
    count: &mut usize,
    base: u64,
    size: u64,
) -> Option<()> {
    if size == 0 || *count >= MAX_DT_RESERVATIONS {
        return None;
    }
    *ranges.get_mut(*count)? = MemoryRange::from_start_len(base, size).ok()?;
    *count += 1;
    Some(())
}

/// Whether the device tree's `compatible` names a board MantOS knows. They
/// share the BCM2835; the Zero boards lack the USB hub and the wired network.
#[cfg(any(target_arch = "arm", test))]
fn supported_board(compatible: &[u8]) -> bool {
    compatible.split(|b| *b == 0).any(|name| {
        matches!(
            name,
            b"raspberrypi,model-b-plus" | b"raspberrypi,model-zero-w" | b"raspberrypi,model-zero"
        )
    })
}

#[cfg(target_arch = "arm")]
fn tree_matches(tree: &[u8], image_end: u64) -> Option<mantos_core::boot::Initialization> {
    if image_end <= CHECKPOINT_START
        || word(tree, 0)? != 0xd00dfeed
        || word(tree, 4)? as usize != tree.len()
    {
        return None;
    }
    let block = |offset, size| {
        let start = word(tree, offset)? as usize;
        tree.get(start..start.checked_add(word(tree, size)? as usize)?)
    };
    let structure = block(8, 36)?;
    let strings = block(12, 32)?;
    let mut reservation_ranges = [MemoryRange::new(0, 0).ok()?; MAX_DT_RESERVATIONS + 1];
    let mut reservation_count = 0;
    let mut reservations = tree.get(word(tree, 16)? as usize..)?;
    loop {
        let row = reservations.get(..16)?;
        let base = u64::from_be_bytes(row[..8].try_into().ok()?);
        let size = u64::from_be_bytes(row[8..].try_into().ok()?);
        if (base, size) == (0, 0) {
            break;
        }
        if size == 0 || overlaps_until(base, size, image_end) {
            return None;
        }
        push_range(
            &mut reservation_ranges,
            &mut reservation_count,
            base,
            size,
        )?;
        reservations = &reservations[16..];
    }

    let (mut board, mut dma, mut mmio) = (false, false, false);
    let mut ram = None;
    let mut pos = 0;
    let mut depth = 0usize;
    let mut branch: &[u8] = b"";
    loop {
        let token = word(structure, pos)?;
        pos = pos.checked_add(4)?;
        match token {
            1 => {
                let name = c_string(structure.get(pos..)?)?;
                pos = pos.checked_add((name.len() + 4) & !3)?;
                depth = depth.checked_add(1)?;
                if depth == 2 {
                    branch = name;
                }
            }
            2 => depth = depth.checked_sub(1)?,
            3 => {
                let len = word(structure, pos)? as usize;
                let name_offset = word(structure, pos.checked_add(4)?)? as usize;
                let name = c_string(strings.get(name_offset..)?)?;
                pos = pos.checked_add(8)?;
                let value = structure.get(pos..pos.checked_add(len)?)?;
                pos = pos.checked_add(len.checked_add(3)? & !3)?;
                match (depth, branch, name) {
                    (1, _, b"compatible") => {
                        board = supported_board(value);
                    }
                    (1, _, b"#address-cells" | b"#size-cells")
                    | (2, b"reserved-memory" | b"soc", b"#address-cells" | b"#size-cells") => {
                        if word(value, 0)? != 1 {
                            return None;
                        }
                    }
                    (2, b"memory@0" | b"memory", b"reg") => {
                        if len != 8 || ram.is_some() {
                            return None;
                        }
                        let base = word(value, 0)? as u64;
                        let size = word(value, 4)? as u64;
                        if base != 0 || size < image_end {
                            return None;
                        }
                        ram = Some(MemoryRange::from_start_len(base, size).ok()?);
                    }
                    (3, b"reserved-memory", b"reg") => {
                        if len % 8 != 0 {
                            return None;
                        }
                        for range in value.chunks_exact(8) {
                            let base = word(range, 0)? as u64;
                            let size = word(range, 4)? as u64;
                            if size == 0 || overlaps_until(base, size, image_end) {
                                return None;
                            }
                            push_range(
                                &mut reservation_ranges,
                                &mut reservation_count,
                                base,
                                size,
                            )?;
                        }
                    }
                    (2, b"soc", b"dma-ranges") => {
                        dma = word(value, 0)? == 0x80000000
                            && word(value, 4)? == 0
                            && word(value, 8)? as u64 >= image_end;
                    }
                    (2, b"soc", b"ranges") => {
                        mmio = word(value, 0)? == 0x7e000000
                            && word(value, 4)? == 0x20000000
                            && word(value, 8)? >= 0x990000;
                    }
                    _ => {}
                }
            }
            4 => {}
            9 => {
                if depth != 0 || !board || !dma || !mmio {
                    return None;
                }
                ram?;
                let window = MemoryRange::from_start_len(CHECKPOINT_START, image_end - CHECKPOINT_START).ok()?;
                // The memory node proves the firmware's real RAM extent. Build
                // only the fixed window as usable; reservations remain checked.
                let usable = [window];
                let info = BootInfo::new(&usable, &reservation_ranges[..reservation_count]).ok()?;
                return mantos_core::boot::Initialization::new(&info, window).ok();
            }
            _ => return None,
        }
    }
}

/// Requires a firmware-provided pointer to readable ARM RAM. Never enable DMA
/// with a raw, unpatched board DTB, an overlapping tree or an unknown mapping.
#[cfg(target_arch = "arm")]
pub unsafe fn check_tree(address: usize) -> Result<mantos_core::boot::Initialization, Error> {
    check_tree_with_image_end(address, CHECKPOINT_END)
}

/// Validates the firmware tree and reserves the complete image window through
/// `image_end` (exclusive). The caller supplies the linker's stack-top symbol.
#[cfg(target_arch = "arm")]
pub unsafe fn check_tree_with_image_end(
    address: usize,
    image_end: u64,
) -> Result<mantos_core::boot::Initialization, Error> {
    if image_end <= CHECKPOINT_START || image_end > 0x2000_0000 {
        return Err(Error::Descriptor);
    }
    // The low-RAM DMA alias assumes identity mapping and no dirty D-cache lines.
    let control: u32;
    core::arch::asm!("mrc p15, 0, {}, c1, c0, 0", out(reg) control, options(nostack, preserves_flags));
    if control & 5 != 0 {
        return Err(Error::Unsupported);
    }
    if address == 0 || address & 3 != 0 || address > 0x20000000 - 40 {
        return Err(Error::Descriptor);
    }
    let header = core::slice::from_raw_parts(address as *const u8, 40);
    let size = word(header, 4).ok_or(Error::Descriptor)? as usize;
    if !(40..=1024 * 1024).contains(&size)
        || address + size > 0x20000000
        || overlaps_until(address as u64, size as u64, image_end)
        || (address as u64) < image_end
            && (address as u64).saturating_add(size as u64) > CHECKPOINT_START
    {
        return Err(Error::Descriptor);
    }
    tree_matches(core::slice::from_raw_parts(address as *const u8, size), image_end)
        .ok_or(Error::Unsupported)
}

/// The bytes of a device tree.
///
/// # Safety
/// [`check_tree_with_image_end`] must have accepted it, and it must not change.
#[cfg(target_arch = "arm")]
pub unsafe fn device_tree(address: usize) -> &'static [u8] {
    let size = (address as *const u32).add(1).read();
    core::slice::from_raw_parts(address as *const u8, u32::from_be(size) as usize)
}

#[cfg(target_arch = "arm")]
pub fn drain() {
    // Not `cpu::drain`, because mantos-ethernet compiles this module on its own.
    #[cfg(not(armv7))]
    unsafe {
        core::arch::asm!("mcr p15, 0, {}, c7, c10, 4", in(reg) 0u32, options(nostack, preserves_flags));
    }
    // Only Pi drivers call this, but they are part of the tablet's library too.
    #[cfg(armv7)]
    unsafe {
        core::arch::asm!("dsb", options(nostack, preserves_flags));
    }
}

#[cfg(target_arch = "arm")]
pub fn now() -> u32 {
    drain();
    let time = unsafe { core::ptr::read_volatile(0x20003004 as *const u32) };
    drain();
    time
}

/// B+ ACT only. The watchdog stays armed even if the timer or USB has stopped.
#[cfg(target_arch = "arm")]
pub unsafe fn signal(stage: u8) {
    use core::ptr::{read_volatile, write_volatile};
    const SELECT: *mut u32 = 0x20200010 as *mut u32;
    const SET: *mut u32 = 0x20200020 as *mut u32;
    const CLEAR: *mut u32 = 0x2020002c as *mut u32;
    const ACT: u32 = 1 << 15;
    write_volatile(CLEAR, ACT);
    write_volatile(SELECT, (read_volatile(SELECT) & !(7 << 21)) | (1 << 21));
    if stage == 0 {
        write_volatile(SET, ACT);
        drain();
        return;
    }
    let delay = |us| {
        let start = now();
        while now().wrapping_sub(start) < us {}
    };
    // Repeat until hardware reset, leaving a visible gap between groups.
    loop {
        delay(950_000);
        for _ in 0..stage {
            write_volatile(SET, ACT);
            delay(250_000);
            write_volatile(CLEAR, ACT);
            delay(250_000);
        }
    }
}

/// What the firmware mailbox did with one request, for diagnostics.
#[cfg(target_arch = "arm")]
#[derive(Clone, Copy)]
pub struct Mailbox {
    pub sent: u32,
    pub reply: u32,
    pub replies: u32,
    pub status: u32,
    pub code: u32,
    pub tag: u32,
    pub elapsed: u32,
}

/// Sends an initialized property buffer and waits for its reply.
/// `bus` selects the VideoCore alias of the buffer.
#[cfg(target_arch = "arm")]
pub unsafe fn property_buffer(
    tag: u32,
    buffer: *mut u32,
    bus: u32,
    limit: u32,
) -> (Result<(), Error>, Mailbox) {
    use core::ptr::{read_volatile, write_volatile};
    const MBOX: usize = 0x2000b880;
    const REPLY: *const u32 = MBOX as *const u32;
    const REPLY_STATUS: *const u32 = (MBOX + 0x18) as *const u32;
    const REQUEST: *mut u32 = (MBOX + 0x20) as *mut u32;
    const REQUEST_STATUS: *const u32 = (MBOX + 0x38) as *const u32;
    const FULL: u32 = 1 << 31;
    const EMPTY: u32 = 1 << 30;
    const DONE: u32 = 1 << 31;
    const PROPERTY_CHANNEL: u32 = 8;

    let mut mailbox = Mailbox {
        sent: 0,
        reply: 0,
        replies: 0,
        status: 0,
        code: 0,
        tag: 0,
        elapsed: 0,
    };
    let message = buffer as u32 | bus | PROPERTY_CHANNEL;
    let start = now();
    let mut done = false;
    loop {
        mailbox.elapsed = now().wrapping_sub(start);
        if mailbox.elapsed >= limit {
            break;
        }
        if mailbox.sent == 0 {
            if read_volatile(REQUEST_STATUS) & FULL == 0 {
                write_volatile(REQUEST, message);
                mailbox.sent = message;
            }
        } else if read_volatile(REPLY_STATUS) & EMPTY == 0 {
            mailbox.reply = read_volatile(REPLY);
            mailbox.replies += 1;
            drain();
            // The buffer proves completion. Like Linux, do not require the
            // firmware to repeat the address in the same form.
            if mailbox.reply & 15 == PROPERTY_CHANNEL && read_volatile(buffer.add(1)) & DONE != 0 {
                done = true;
                break;
            }
        }
    }
    drain();
    mailbox.status = read_volatile(REPLY_STATUS);
    mailbox.code = read_volatile(buffer.add(1));
    mailbox.tag = read_volatile(buffer.add(4));
    let result = if !done {
        Err(Error::Timeout)
    } else if mailbox.code != DONE
        || mailbox.tag & DONE == 0
        || read_volatile(buffer.add(2)) != tag
    {
        Err(Error::Transfer)
    } else {
        Ok(())
    };
    (result, mailbox)
}

/// Sends one property tag with an eight-byte value and waits for its reply.
#[cfg(target_arch = "arm")]
pub unsafe fn property(
    tag: u32,
    value: [u32; 2],
    bus: u32,
    limit: u32,
) -> (Result<[u32; 2], Error>, Mailbox) {
    use core::ptr::{addr_of_mut, read_volatile, write_volatile};
    #[repr(align(64))]
    #[derive(Clone, Copy)]
    struct Buffer([u32; 8]);
    // One buffer per request: after a timeout the firmware may still own it.
    static mut BUFFERS: [Buffer; 8] = [Buffer([0; 8]); 8];
    static mut USED: usize = 0;

    let index = USED;
    if index >= 8 {
        return (
            Err(Error::Buffer),
            Mailbox {
                sent: 0,
                reply: 0,
                replies: 0,
                status: 0,
                code: 0,
                tag: 0,
                elapsed: 0,
            },
        );
    }
    USED = index + 1;
    let buffer = addr_of_mut!(BUFFERS[index].0).cast::<u32>();
    for (i, word) in [32, 0, tag, 8, 0, value[0], value[1], 0]
        .into_iter()
        .enumerate()
    {
        write_volatile(buffer.add(i), word);
    }
    let (result, mailbox) = property_buffer(tag, buffer, bus, limit);
    let values = [
        read_volatile(buffer.add(5)),
        read_volatile(buffer.add(6)),
    ];
    (result.map(|_| values), mailbox)
}

#[cfg(target_arch = "arm")]
static mut BUS_ALIAS: u32 = 0;

/// The VideoCore alias selected by the firmware questions, if one answered.
#[cfg(target_arch = "arm")]
pub unsafe fn mailbox_bus() -> Option<u32> {
    if BUS_ALIAS != 0 {
        return Some(BUS_ALIAS);
    }
    for alias in [0x8000_0000, 0xc000_0000, 0x4000_0000] {
        let (result, _) = property(0x0000_0001, [0; 2], alias, 1_000_000);
        if result.is_ok() {
            BUS_ALIAS = alias;
            return Some(alias);
        }
    }
    None
}

/// Reads the board MAC and powers the USB block. `report` receives every
/// request in turn; its label names the request.
#[cfg(target_arch = "arm")]
pub unsafe fn power_and_mac(
    mut report: impl FnMut(&str, Option<Error>, &Mailbox),
) -> Result<[u8; 6], Error> {
    const REVISION: u32 = 0x0000_0001;
    const MAC: u32 = 0x0001_0003;
    const POWER: u32 = 0x0002_8001;
    const USB: u32 = 3;
    let mut request = |label: &str, tag, value, bus, limit| {
        let (result, mailbox) = property(tag, value, bus, limit);
        report(label, result.err(), &mailbox);
        result
    };

    // Linux uses the first alias on this board. The others only help to show
    // why a request fails.
    let mut answer = Err(Error::Timeout);
    let mut bus = 0;
    for alias in [0x8000_0000, 0xc000_0000, 0x4000_0000] {
        bus = alias;
        answer = request("firmware", REVISION, [0; 2], bus, 1_000_000);
        if answer.is_ok() {
            BUS_ALIAS = bus;
            break;
        }
    }
    answer?;

    let [low, high] = request("MAC", MAC, [0; 2], bus, 1_000_000)?;
    let mut mac = [0; 6];
    mac[..4].copy_from_slice(&low.to_le_bytes());
    mac[4..].copy_from_slice(&high.to_le_bytes()[..2]);
    if mac == [0; 6] || mac[0] & 1 != 0 {
        return Err(Error::Descriptor);
    }
    let [device, state] = request("USB power", POWER, [USB, 1], bus, 3_000_000)?;
    if device != USB || state & 3 != 1 {
        return Err(Error::Transfer);
    }
    Ok(mac)
}

#[cfg(test)]
mod tests {
    #[test]
    fn knows_the_b_plus_and_zero_boards() {
        for board in ["model-b-plus", "model-zero-w", "model-zero"] {
            let compatible = [b"raspberrypi,", board.as_bytes(), b"\0brcm,bcm2835\0"].concat();
            assert!(super::supported_board(&compatible), "{board}");
        }
        assert!(!super::supported_board(b"raspberrypi,model-zero-2-w\0brcm,bcm2837\0"));
        assert!(!super::supported_board(b"brcm,bcm2835\0"));
    }
}
