//! Address spaces: the kernel in 1 MiB sections, programs in 4 KiB pages.
//!
//! Every process sees its program at 4 MiB and its stack below 8 MiB, like on the
//! PC. The rest of the first 32 MiB is the same for all and closed to programs.
//! The processor finds it through TTBR0, which changes with the process, and
//! everything above through TTBR1, which does not.

use mantos_core::sched::MAX_PROCESSES;

use crate::elf32::ElfImage;

pub const IMAGE_START: u32 = 0x40_0000;
pub const STACK_START: u32 = 0x70_0000;
pub const STACK_END: u32 = STACK_START + SECTION as u32;
/// The memory of processes: one section for the program and one for the stack.
const POOL: usize = 0x100_0000;
/// The kernel uses no memory from here on, except device registers.
pub const MEMORY_END: usize = POOL + POOL_SIZE;
pub const POOL_SIZE: usize = 2 * SECTION * MAX_PROCESSES;

const SECTION: usize = 1 << 20;
/// The kernel's code and data. Its code must be in the first section.
const KERNEL_SECTIONS: usize = 2;
/// Memory that devices read and write by themselves, so it is never cached.
pub const DEVICE_MEMORY: usize = KERNEL_SECTIONS * SECTION;
pub const PAGE: usize = 4096;
/// Pages in a section, and the pages of a program or a stack.
pub const SECTION_PAGES: usize = SECTION / PAGE;
const LOW_SECTIONS: usize = 128;

const PF_X: u32 = 1;
const PF_W: u32 = 2;

// Descriptors in the ARMv6 format without subpages.
const TABLE: u32 = 0b01;
const SECTION_ENTRY: u32 = 0b10;
const SECTION_NOT_EXECUTABLE: u32 = 1 << 4;
const SECTION_KERNEL_ONLY: u32 = 0b01 << 10;
const PAGE_ENTRY: u32 = 0b10;
const PAGE_NOT_EXECUTABLE: u32 = 1;
const PAGE_USER_READ: u32 = 0b10 << 4;
const PAGE_USER_WRITE: u32 = 0b11 << 4;
const PAGE_ACCESS: u32 = 0b11 << 4;
const PAGE_NOT_GLOBAL: u32 = 1 << 11;
const CACHED: u32 = 0b11 << 2;
const DEVICE: u32 = 0b01 << 2;
const SECTION_UNCACHED: u32 = 0b001 << 12;

/// The page tables of one process. The first two must be aligned to 1 KiB, the
/// last one to 512 bytes.
#[repr(C, align(1024))]
pub struct AddressSpace {
    image: [u32; SECTION_PAGES],
    stack: [u32; SECTION_PAGES],
    sections: [u32; LOW_SECTIONS],
}

fn kernel_section(number: usize) -> u32 {
    let kind = if number == DEVICE_MEMORY / SECTION { SECTION_UNCACHED } else { CACHED };
    let entry = (number * SECTION) as u32 | SECTION_ENTRY | SECTION_KERNEL_ONLY | kind;
    // The kernel's own code is in the first section.
    if number == 0 {
        entry
    } else {
        entry | SECTION_NOT_EXECUTABLE
    }
}

fn device_section(number: usize) -> u32 {
    (number * SECTION) as u32
        | SECTION_ENTRY
        | SECTION_KERNEL_ONLY
        | SECTION_NOT_EXECUTABLE
        | DEVICE
}

fn page(physical: usize, writable: bool, executable: bool) -> u32 {
    physical as u32
        | PAGE_ENTRY
        | PAGE_NOT_GLOBAL
        | CACHED
        | if writable { PAGE_USER_WRITE } else { PAGE_USER_READ }
        | if executable { 0 } else { PAGE_NOT_EXECUTABLE }
}

impl AddressSpace {
    pub const EMPTY: Self = Self {
        image: [0; SECTION_PAGES],
        stack: [0; SECTION_PAGES],
        sections: [0; LOW_SECTIONS],
    };

    fn map_kernel(&mut self) {
        for (number, entry) in self.sections[..MEMORY_END / SECTION].iter_mut().enumerate() {
            *entry = kernel_section(number);
        }
    }

    /// Maps the pages that a program uses, each only as its segments allow, and
    /// its stack. Returns the number of program pages.
    fn map_program(&mut self, program: &ElfImage, physical: usize) -> u32 {
        let segments = &program.segments[..program.segment_count];
        let mut used = 0;
        for (number, entry) in self.image.iter_mut().enumerate() {
            let start = u64::from(IMAGE_START) + (number * PAGE) as u64;
            let flags = segments
                .iter()
                .filter(|segment| {
                    segment.vaddr < start + PAGE as u64 && start < segment.vaddr + segment.mem_size
                })
                .map(|segment| segment.flags)
                .reduce(|all, flags| all | flags);
            *entry = flags.map_or(0, |flags| {
                used += 1;
                page(physical + number * PAGE, flags & PF_W != 0, flags & PF_X != 0)
            });
        }
        for (number, entry) in self.stack.iter_mut().enumerate() {
            *entry = page(physical + SECTION + number * PAGE, true, false);
        }
        used
    }

    fn connect_tables(&mut self, image: u32, stack: u32) {
        self.sections[IMAGE_START as usize / SECTION] = image | TABLE;
        self.sections[STACK_START as usize / SECTION] = stack | TABLE;
    }

    /// Whether the program may read, or also write, all of this memory. The
    /// kernel itself could access more, so it must ask first.
    pub fn allows(&self, address: u64, length: usize, write: bool) -> bool {
        let Some(end) = address.checked_add(length as u64) else {
            return false;
        };
        let mut next = address;
        while next < end {
            let table = match next >> 20 {
                section if section == u64::from(IMAGE_START >> 20) => &self.image,
                section if section == u64::from(STACK_START >> 20) => &self.stack,
                _ => return false,
            };
            let access = table[next as usize / PAGE % SECTION_PAGES] & PAGE_ACCESS;
            if access != PAGE_USER_WRITE && (write || access != PAGE_USER_READ) {
                return false;
            }
            next = (next | (PAGE as u64 - 1)) + 1;
        }
        true
    }
}

#[cfg(target_arch = "arm")]
pub use hardware::*;

#[cfg(target_arch = "arm")]
mod hardware {
    use core::arch::asm;
    use core::ptr::{addr_of, addr_of_mut};

    use super::*;
    use crate::board::drain;
    use crate::elf32::{load_segments, parse_elf32};
    use crate::interrupts::{interrupt_restore, interrupt_save};

    const DEVICES: usize = 0x2000_0000;
    const DEVICE_SECTIONS: usize = 16;
    const CACHE_LINE: usize = 32;

    #[repr(align(16384))]
    struct HighSections([u32; 4096]);

    static mut KERNEL_HIGH: HighSections = HighSections([0; 4096]);
    static mut KERNEL_LOW: AddressSpace = AddressSpace::EMPTY;
    static mut SPACES: [AddressSpace; MAX_PROCESSES] =
        [const { AddressSpace::EMPTY }; MAX_PROCESSES];
    static mut ACTIVE: usize = 0;

    /// Turns on memory protection and the caches.
    ///
    /// # Safety
    /// Call once at boot, in supervisor mode with interrupts disabled and the
    /// MMU and caches off. The kernel image must end below [`DEVICE_MEMORY`], and memory up
    /// to [`MEMORY_END`] must exist and belong to the kernel.
    pub unsafe fn initialize() {
        let high = &mut *addr_of_mut!(KERNEL_HIGH.0);
        for number in DEVICES / SECTION..DEVICES / SECTION + DEVICE_SECTIONS {
            high[number] = device_section(number);
        }
        let low = &mut *addr_of_mut!(KERNEL_LOW);
        low.map_kernel();
        ACTIVE = low.sections.as_ptr() as usize;

        let mut control: u32;
        asm!("mrc p15, 0, {}, c1, c0, 0", out(reg) control, options(nostack));
        control &= !(1 << 1 | 1 << 28 | 1 << 29); // no alignment checks, no remapping
        // MMU, data cache, branch prediction, instruction cache, unaligned
        // access, and descriptors without subpages.
        control |= 1 | 1 << 2 | 1 << 11 | 1 << 12 | 1 << 22 | 1 << 23;
        drain();
        asm!(
            "mcr p15, 0, {zero}, c7, c7, 0",  // forget what the caches contain
            "mcr p15, 0, {zero}, c8, c7, 0",  // and all translations
            "mcr p15, 0, {split}, c2, c0, 2", // TTBR0 covers the first 32 MiB
            "mcr p15, 0, {low}, c2, c0, 0",
            "mcr p15, 0, {high}, c2, c0, 1",
            "mcr p15, 0, {check}, c3, c0, 0", // domain 0 obeys the permissions
            "mcr p15, 0, {zero}, c7, c10, 4",
            "mcr p15, 0, {control}, c1, c0, 0",
            "mrc p15, 0, {control}, c1, c0, 0",
            "mcr p15, 0, {zero}, c7, c5, 4",
            zero = in(reg) 0u32,
            split = in(reg) 7u32,
            low = in(reg) ACTIVE,
            high = in(reg) high.as_ptr(),
            check = in(reg) 1u32,
            control = inout(reg) control => _,
            options(nostack),
        );
        forget_instructions();
    }

    /// Empties the instruction cache and the branch predictor. The ARM1176 may
    /// ignore a single request (erratum 411920), so this follows Linux.
    fn forget_instructions() {
        let status = interrupt_save();
        unsafe {
            asm!(
                "mcr p15, 0, {zero}, c7, c5, 0",
                "mcr p15, 0, {zero}, c7, c5, 0",
                "mcr p15, 0, {zero}, c7, c5, 0",
                "mcr p15, 0, {zero}, c7, c5, 0",
                ".rept 11",
                "nop",
                ".endr",
                "mcr p15, 0, {zero}, c7, c5, 6",
                "mcr p15, 0, {zero}, c7, c10, 4",
                "mcr p15, 0, {zero}, c7, c5, 4",
                zero = in(reg) 0u32,
                options(nostack),
            );
        }
        interrupt_restore(status);
    }

    /// Writes cached data to memory, where instruction fetches and page table
    /// walks look for it.
    fn write_back(start: usize, length: usize) {
        for line in (start & !(CACHE_LINE - 1)..start + length).step_by(CACHE_LINE) {
            unsafe { asm!("mcr p15, 0, {}, c7, c10, 1", in(reg) line, options(nostack)) };
        }
        drain();
    }

    /// The address space of kernel threads.
    pub fn kernel_space() -> usize {
        unsafe { addr_of!(KERNEL_LOW.sections) as usize }
    }

    /// Switches to an address space. Interrupts must be disabled.
    pub unsafe fn activate(space: usize) {
        if ACTIVE == space {
            return;
        }
        ACTIVE = space;
        drain();
        asm!(
            "mcr p15, 0, {space}, c2, c0, 0",
            "mcr p15, 0, {zero}, c7, c5, 4",
            "mcr p15, 0, {zero}, c8, c7, 0",
            "mcr p15, 0, {zero}, c7, c5, 6",
            "mcr p15, 0, {zero}, c7, c10, 4",
            "mcr p15, 0, {zero}, c7, c5, 4",
            space = in(reg) space,
            zero = in(reg) 0u32,
            options(nostack),
        );
    }

    pub struct Loaded {
        pub entry: u32,
        pub space: usize,
        pub image_pages: u32,
    }

    /// Builds the address space of a process from an executable, or returns
    /// `None` if that is not valid.
    ///
    /// # Safety
    /// The process must not exist, and interrupts must be disabled.
    pub unsafe fn load(file: &[u8], process: usize) -> Option<Loaded> {
        let program = parse_elf32(file).filter(|program| program.entry % 4 == 0)?;
        let entry = u32::try_from(program.entry).ok()?;
        let physical = POOL + process * 2 * SECTION;
        let memory = core::slice::from_raw_parts_mut(physical as *mut u8, 2 * SECTION);
        memory.fill(0);
        load_segments(&program, file, &mut memory[..SECTION], u64::from(IMAGE_START))?;

        let space = &mut *addr_of_mut!(SPACES[process]);
        space.map_kernel();
        let image_pages = space.map_program(&program, physical);
        let (image, stack) = (space.image.as_ptr() as u32, space.stack.as_ptr() as u32);
        space.connect_tables(image, stack);
        write_back(space as *const _ as usize, size_of::<AddressSpace>());
        write_back(physical, SECTION);
        forget_instructions();
        Some(Loaded {
            entry,
            space: space.sections.as_ptr() as usize,
            image_pages,
        })
    }

    /// Whether a process may access this memory.
    pub fn allows(process: usize, address: u64, length: usize, write: bool) -> bool {
        unsafe { (*addr_of!(SPACES[process])).allows(address, length, write) }
    }

    /// Asks the processor whether a program could access an address in the
    /// active address space.
    pub fn user_access(address: u32, write: bool) -> bool {
        let result: u32;
        unsafe {
            if write {
                asm!("mcr p15, 0, {}, c7, c8, 3", in(reg) address, options(nostack));
            } else {
                asm!("mcr p15, 0, {}, c7, c8, 2", in(reg) address, options(nostack));
            }
            asm!(
                "mcr p15, 0, {zero}, c7, c5, 4",
                "mrc p15, 0, {result}, c7, c4, 0",
                zero = in(reg) 0u32,
                result = out(reg) result,
                options(nostack),
            );
        }
        result & 1 == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elf32::{ProgramSegment, MAX_LOAD_SEGMENTS};

    const READ: u32 = 4;
    const PHYSICAL: usize = 0x120_0000;

    fn space(segments: &[(u32, u32, u32)]) -> (AddressSpace, u32) {
        let unused = ProgramSegment { vaddr: 0, mem_size: 0, file_offset: 0, file_size: 0, flags: 0 };
        let mut program = ElfImage {
            entry: u64::from(IMAGE_START),
            segments: [unused; MAX_LOAD_SEGMENTS],
            segment_count: segments.len(),
        };
        for (target, &(vaddr, mem_size, flags)) in program.segments.iter_mut().zip(segments) {
            *target = ProgramSegment {
                vaddr: u64::from(vaddr),
                mem_size: u64::from(mem_size),
                flags,
                ..unused
            };
        }
        let mut space = AddressSpace::EMPTY;
        let pages = space.map_program(&program, PHYSICAL);
        (space, pages)
    }

    #[test]
    fn pages_get_only_the_rights_of_their_segments() {
        let (space, pages) = space(&[
            (0x40_0000, 0x1001, READ | PF_X),
            (0x40_2000, 0x10, READ),
            (0x40_3000, 0x800, READ | PF_W),
            // Shares a page with the one before.
            (0x40_3800, 0x10, READ | PF_X),
        ]);
        assert_eq!(pages, 4);
        // Small page, user access, cached, not global; bit 0 forbids execution.
        assert_eq!(space.image[0], 0x120_0000 | 0x82e);
        assert_eq!(space.image[1], 0x120_1000 | 0x82e);
        assert_eq!(space.image[2], 0x120_2000 | 0x82f);
        assert_eq!(space.image[3], 0x120_3000 | 0x83e);
        assert_eq!(space.image[4], 0);
        assert_eq!(space.stack[255], 0x13f_f000 | 0x83f);
    }

    #[test]
    fn programs_reach_only_their_own_memory() {
        let (space, _) = space(&[(0x40_0000, 0x1000, READ | PF_X), (0x40_1000, 0x1000, READ | PF_W)]);
        assert!(space.allows(0x40_0000, 0x2000, false));
        assert!(!space.allows(0x40_0fff, 2, true));
        assert!(space.allows(0x40_1000, 0x1000, true));
        assert!(!space.allows(0x40_1fff, 2, false));
        assert!(space.allows(0x7f_ffff, 1, true));
        assert!(!space.allows(0x7f_ffff, 2, false));
        for outside in [0, 0x1000, 0x3f_ffff, 0x60_0000, 0x100_0000, 0x2020_0000, 1 << 32, u64::MAX] {
            assert!(!space.allows(outside, 1, false), "{outside:#x}");
            assert!(space.allows(outside.min(1 << 32), 0, true));
        }
    }

    #[test]
    fn sections_are_closed_to_programs() {
        assert_eq!(kernel_section(0), 0x40e);
        assert_eq!(kernel_section(16), 0x100_041e);
        assert_eq!(kernel_section(DEVICE_MEMORY / SECTION), 0x20_1412);
        assert_eq!(device_section(0x202), 0x2020_0416);
        let mut space = AddressSpace::EMPTY;
        space.map_kernel();
        space.connect_tables(0x1_0000, 0x1_0400);
        assert_eq!((space.sections[4], space.sections[7]), (0x1_0001, 0x1_0401));
        assert_eq!((space.sections[5], space.sections[32]), (0x50_041e, 0));
    }
}
