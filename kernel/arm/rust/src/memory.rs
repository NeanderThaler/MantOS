//! Address spaces: the kernel in 1 MiB sections, programs in 4 KiB pages.
//!
//! Every process sees its program at 4 MiB and its stack below 8 MiB, like on the
//! PC, and extra memory from 1 GiB on. The kernel sees all memory at its physical
//! address, closed to programs. Only the memory below 8 MiB is hidden while a
//! process runs, so nobody but the kernel image uses that.

use mantos_core::extra_memory::PageTables;

pub const IMAGE_START: u32 = 0x40_0000;
pub const STACK_START: u32 = 0x70_0000;
pub const STACK_END: u32 = STACK_START + SECTION as u32;
/// Pages of stack that a program starts with. It gets others once it uses them,
/// except the lowest one: a program that needs even more must not go on.
pub const STACK_PAGES: u32 = 4;
/// Extra memory ends at 2 GiB, so that its addresses are positive numbers.
const EXTRA_START: u64 = 0x4000_0000;
const EXTRA_END: u64 = 0x8000_0000;
/// Memory from here on is handed out.
pub const MEMORY_START: usize = 0x80_0000;

const SECTION: usize = 1 << 20;
/// The kernel's code and data. Its code must be in the first section.
const KERNEL_SECTIONS: usize = 2;
/// Memory that devices read and write by themselves, so it is never cached.
pub const DEVICE_MEMORY: usize = KERNEL_SECTIONS * SECTION;
pub const PAGE: usize = 4096;
/// Pages in a section, and the pages of a stack.
pub const SECTION_PAGES: usize = SECTION / PAGE;
/// Sections in the 2 GiB that belong to an address space.
const SECTIONS: usize = 2048;
/// One page holds the tables of four neighboring sections.
const TABLES: usize = 4;
const ENTRIES: usize = TABLES * SECTION_PAGES;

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
/// Marks a page that belongs to several programs. Together with [`CACHED`] this TEX bit
/// means "write-back" too, so such a page is as fast as others. The hardware has a real
/// bit for shared pages, but the ARM1176 does not cache those.
///
/// A page can be at different addresses in different programs. This is safe because one
/// way of the data cache is 4 KB (16 KB in 4 ways), so its place in the cache depends only
/// on the address within the page.
const SHARED: u32 = 1 << 6;
const SECTION_UNCACHED: u32 = 0b001 << 12;

const TABLE_SIZE: u32 = 1024;
const TYPE: u32 = 0b11;
const ADDRESS: u32 = !(PAGE as u32 - 1);

/// The first page table of an address space.
#[repr(C, align(8192))]
pub struct Sections([u32; SECTIONS]);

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

#[cfg(feature = "hdmi")]
fn framebuffer_section(number: usize) -> u32 {
    (number * SECTION) as u32
        | SECTION_ENTRY
        | SECTION_KERNEL_ONLY
        | SECTION_NOT_EXECUTABLE
        | SECTION_UNCACHED
}

fn page(physical: usize, writable: bool, executable: bool) -> u32 {
    physical as u32
        | PAGE_ENTRY
        | PAGE_NOT_GLOBAL
        | CACHED
        | if writable { PAGE_USER_WRITE } else { PAGE_USER_READ }
        | if executable { 0 } else { PAGE_NOT_EXECUTABLE }
}

/// Memory for the pages and page tables of programs.
pub trait Pages {
    /// Returns a page of zeros.
    fn allocate(&mut self) -> Option<u32>;
    fn free(&mut self, page: u32);
    fn read(&self, table: u32, index: usize) -> u32;
    /// Changes an entry so that the processor sees it.
    fn write(&mut self, table: u32, index: usize, entry: u32);
    /// Makes changes of the first table visible to the processor.
    fn publish(&self, sections: &[u32]);
    /// Makes the processor forget entries that were removed.
    fn forget(&self);
    /// Lets waiting interrupts happen.
    fn pause(&self) {}
}

pub struct AddressSpace<'a, P> {
    sections: &'a mut Sections,
    pages: P,
}

/// Whether a program may get stack at this address.
fn is_stack(address: u32) -> bool {
    (STACK_START + PAGE as u32..STACK_END).contains(&address)
}

fn entry_index(address: u32) -> usize {
    address as usize / PAGE % ENTRIES
}

impl<P: Pages> AddressSpace<'_, P> {
    fn table(&self, address: u32) -> Option<u32> {
        let section = self.sections.0[address as usize / SECTION];
        (section & TYPE == TABLE).then_some(section & ADDRESS)
    }

    fn entry(&self, address: u32) -> u32 {
        self.table(address).map_or(0, |table| self.pages.read(table, entry_index(address)))
    }

    /// The place of a table and its neighbors in the first table.
    fn connect(&mut self, address: u32, table: Option<u32>) {
        let first = address as usize / SECTION / TABLES * TABLES;
        let sections = &mut self.sections.0[first..first + TABLES];
        for (number, section) in sections.iter_mut().enumerate() {
            *section = table.map_or(0, |table| (table + number as u32 * TABLE_SIZE) | TABLE);
        }
        self.pages.publish(sections);
    }

    fn map_entry(&mut self, address: u32, entry: u32) -> bool {
        let table = match self.table(address) {
            Some(table) => table,
            None => {
                let Some(table) = self.pages.allocate() else { return false };
                self.connect(address, Some(table));
                table
            }
        };
        self.pages.write(table, entry_index(address), entry);
        true
    }

    /// Maps a new page of zeros and returns it. Changes nothing if there is no
    /// memory.
    fn map_page(&mut self, address: u32, writable: bool, executable: bool) -> Option<u32> {
        let physical = self.pages.allocate()?;
        if !self.map_entry(address, page(physical as usize, writable, executable)) {
            self.pages.free(physical);
            return None;
        }
        Some(physical)
    }

    fn unmap_entry(&mut self, address: u32, shared: bool) -> bool {
        let Some(table) = self.table(address) else { return false };
        let index = entry_index(address);
        let entry = self.pages.read(table, index);
        if entry == 0 || (entry & SHARED != 0) != shared {
            return false;
        }
        self.pages.write(table, index, 0);
        // Large ranges are removed from the end, so this mostly stops at once.
        if (0..ENTRIES).all(|index| self.pages.read(table, index) == 0) {
            self.connect(address, None);
            self.pages.free(table);
        }
        self.pages.forget();
        if !shared {
            self.pages.free(entry & ADDRESS);
        }
        true
    }

    fn unmap_page(&mut self, address: u32) -> bool { self.unmap_entry(address, false) }

    /// Maps a page that this address space does not own. See [`SHARED`].
    fn map_shared(&mut self, address: u32, physical: u32, writable: bool) -> bool {
        if self.entry(address) != 0
            || !self.map_entry(address, page(physical as usize, writable, false) | SHARED)
        {
            return false;
        }
        self.pages.forget();
        true
    }

    /// Removes a shared mapping without freeing its physical page.
    fn unmap_shared(&mut self, address: u32) -> bool { self.unmap_entry(address, true) }

    /// Adds the page of stack at this address. Returns `false` if there is one
    /// already, if none may be there, or if there is no memory.
    fn grow_stack(&mut self, address: u32) -> bool {
        is_stack(address)
            && self.entry(address) == 0
            && self.map_page(address, true, false).is_some()
    }

    /// Adds the pages of stack that a program names but has not used yet. Returns
    /// their number.
    fn prepare_stack(&mut self, address: u64, length: usize) -> u64 {
        let start = address.max(STACK_START.into()) & !(PAGE as u64 - 1);
        let end = address.saturating_add(length as u64).min(STACK_END.into());
        let pages = (start..end).step_by(PAGE);
        pages.filter(|&page| self.grow_stack(page as u32)).count() as u64
    }

    /// Frees all memory of the program. It must not run any more.
    fn release(&mut self) {
        for first in (0..SECTIONS).step_by(TABLES) {
            let address = (first * SECTION) as u32;
            let Some(table) = self.table(address) else { continue };
            for index in 0..ENTRIES {
                let entry = self.pages.read(table, index);
                if entry != 0 && entry & SHARED == 0 {
                    self.pages.free(entry & ADDRESS);
                }
            }
            self.connect(address, None);
            self.pages.free(table);
        }
    }

    /// Whether the program may read, or also write, all of this memory. The
    /// kernel itself could access more, so it must ask first.
    pub fn allows(&self, address: u64, length: usize, write: bool) -> bool {
        let Some(end) = address.checked_add(length as u64) else {
            return false;
        };
        let mut next = address;
        while next < end {
            if next >= EXTRA_END {
                return false;
            }
            let access = self.entry(next as u32) & PAGE_ACCESS;
            if access != PAGE_USER_WRITE && (write || access != PAGE_USER_READ) {
                return false;
            }
            next = (next | (PAGE as u64 - 1)) + 1;
        }
        true
    }
}

impl<P: Pages> PageTables for AddressSpace<'_, P> {
    fn is_free(&mut self, address: u64) -> bool {
        self.entry(address as u32) == 0
    }

    fn is_mapped(&mut self, address: u64) -> bool {
        self.entry(address as u32) != 0
    }

    fn map(&mut self, address: u64) -> bool {
        self.map_page(address as u32, true, false).is_some()
    }

    fn unmap(&mut self, address: u64) -> bool {
        self.unmap_page(address as u32)
    }

    fn pause(&mut self) {
        self.pages.pause();
    }
}

#[cfg(target_arch = "arm")]
pub use hardware::*;

#[cfg(target_arch = "arm")]
mod hardware {
    use core::arch::asm;
    use core::ptr::{addr_of, addr_of_mut};

    use mantos_core::blocks::{order_for, BlockAccess, BlockAllocator};
    use mantos_core::extra_memory::{self, Area};
    use mantos_core::pages::MemoryRegion;
    use mantos_core::process::Process;

    use super::*;
    use crate::board::{device_tree, drain};
    use crate::elf32::parse_elf32;
    use crate::interrupts::{handle_pending, interrupt_restore, interrupt_save};
    use crate::memory_map::MemoryMap;

    const DEVICES: usize = 0x2000_0000;
    const DEVICE_SECTIONS: usize = 16;
    const CACHE_LINE: usize = 32;
    /// The kernel image, and what a running process hides.
    const RESERVED: [(u64, u64); 1] = [(0, MEMORY_START as u64)];

    /// The processor wants a table for the upper 2 GiB, where nothing is.
    #[repr(align(16384))]
    struct Nothing([u32; 4096]);

    static mut NOTHING: Nothing = Nothing([0; 4096]);
    static mut KERNEL: Sections = Sections([0; SECTIONS]);
    static mut ACTIVE: usize = 0;

    static mut MAP: Option<MemoryMap> = None;
    static mut ALLOCATOR: BlockAllocator = BlockAllocator::new();

    /// All memory of the board, at its physical address.
    struct Ram;

    impl BlockAccess for Ram {
        fn read(&mut self, page: u64, word: usize) -> u64 {
            unsafe { (page as usize as *const u64).add(word).read() }
        }

        fn write(&mut self, page: u64, word: usize, value: u64) {
            unsafe { (page as usize as *mut u64).add(word).write(value) };
        }
    }

    /// Used with interrupts disabled.
    fn allocator() -> &'static mut BlockAllocator {
        unsafe { &mut *addr_of_mut!(ALLOCATOR) }
    }

    fn regions() -> &'static [MemoryRegion] {
        unsafe { (*addr_of!(MAP)).as_ref().map_or(&[], MemoryMap::regions) }
    }

    /// Used with interrupts disabled.
    impl Pages for Ram {
        fn allocate(&mut self) -> Option<u32> {
            let page = allocator().allocate(0, self)? as usize;
            unsafe { core::ptr::write_bytes(page as *mut u8, 0, PAGE) };
            // It may become a table, which the processor reads past the cache.
            write_back(page, PAGE);
            Some(page as u32)
        }

        fn free(&mut self, page: u32) {
            assert!(allocator().free(page.into(), 0, self));
        }

        fn read(&self, table: u32, index: usize) -> u32 {
            unsafe { (table as *const u32).add(index).read() }
        }

        fn write(&mut self, table: u32, index: usize, entry: u32) {
            let place = unsafe { (table as *mut u32).add(index) };
            unsafe { place.write(entry) };
            write_back(place as usize, size_of::<u32>());
        }

        fn publish(&self, sections: &[u32]) {
            write_back(sections.as_ptr() as usize, size_of_val(sections));
        }

        fn forget(&self) {
            unsafe { asm!("mcr p15, 0, {}, c8, c7, 0", in(reg) 0u32, options(nostack)) };
            drain();
        }

        fn pause(&self) {
            handle_pending();
        }
    }

    const SPACE_ORDER: usize = order_for(size_of::<Sections>());

    fn space(directory: usize) -> AddressSpace<'static, Ram> {
        AddressSpace { sections: unsafe { &mut *(directory as *mut Sections) }, pages: Ram }
    }

    fn space_of(process: *mut Process) -> AddressSpace<'static, Ram> {
        space(unsafe { (*process).page_directory } as usize)
    }

    /// Memory for the kernel: `4096 << order` bytes, aligned to their size.
    pub fn allocate_block(order: usize) -> Option<*mut u8> {
        let status = interrupt_save();
        let block = allocator().allocate(order, &mut Ram);
        interrupt_restore(status);
        block.map(|block| block as usize as *mut u8)
    }

    pub fn free_block(block: *mut u8, order: usize) {
        let status = interrupt_save();
        assert!(allocator().free(block as u64, order, &mut Ram));
        interrupt_restore(status);
    }

    /// Takes over all memory that the firmware leaves to the kernel, and turns on
    /// memory protection and the caches. Returns `false` if the device tree does
    /// not describe the memory.
    ///
    /// # Safety
    /// Call once at boot, in supervisor mode with interrupts disabled and the
    /// MMU and caches off. The tree must have been checked, the kernel image must
    /// end below [`DEVICE_MEMORY`], and memory up to [`MEMORY_START`] must belong
    /// to the kernel.
    pub unsafe fn initialize(tree: usize) -> bool {
        let map = &mut *addr_of_mut!(MAP);
        *map = MemoryMap::read(device_tree(tree), tree as u64);
        let ram = regions().first().map_or(0, |ram| ram.length as usize);
        if ram <= MEMORY_START || ram > DEVICES {
            return false;
        }
        let kernel = &mut (*addr_of_mut!(KERNEL)).0;
        for (number, section) in kernel[..ram / SECTION].iter_mut().enumerate() {
            *section = kernel_section(number);
        }
        for number in DEVICES / SECTION..DEVICES / SECTION + DEVICE_SECTIONS {
            kernel[number] = device_section(number);
        }
        #[cfg(feature = "hdmi")]
        if let Some((start, end)) = crate::hdmi::mapping() {
            for number in start / SECTION..=(end - 1) / SECTION {
                kernel[number] = framebuffer_section(number);
            }
        }
        ACTIVE = kernel_space();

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
            "mcr p15, 0, {split}, c2, c0, 2", // TTBR0 covers the first 2 GiB
            "mcr p15, 0, {low}, c2, c0, 0",
            "mcr p15, 0, {high}, c2, c0, 1",
            "mcr p15, 0, {check}, c3, c0, 0", // domain 0 obeys the permissions
            "mcr p15, 0, {zero}, c7, c10, 4",
            "mcr p15, 0, {control}, c1, c0, 0",
            "mrc p15, 0, {control}, c1, c0, 0",
            "mcr p15, 0, {zero}, c7, c5, 4",
            zero = in(reg) 0u32,
            split = in(reg) 1u32,
            low = in(reg) ACTIVE,
            high = in(reg) addr_of!(NOTHING.0),
            check = in(reg) 1u32,
            control = inout(reg) control => _,
            options(nostack),
        );
        forget_instructions();
        allocator().take_over(regions(), &RESERVED, &mut Ram, |place| place as usize as *mut u64)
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

    pub fn zero_page(page: u64) -> bool {
        unsafe { core::ptr::write_bytes(page as *mut u8, 0, PAGE) };
        write_back(page as usize, PAGE);
        true
    }

    /// The address space of kernel threads.
    pub fn kernel_space() -> usize {
        addr_of!(KERNEL) as usize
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

    #[derive(Clone, Copy)]
    pub enum LoadError {
        Invalid,
        NoMemory,
    }

    /// Builds the address space of a process from an executable. Returns the record
    /// of its memory and its first address. No other thread may run meanwhile.
    pub fn load(file: &[u8]) -> Result<(Process, u64), LoadError> {
        const IMAGE_END: u64 = IMAGE_START as u64 + SECTION as u64;
        let program = parse_elf32(file)
            .filter(|program| {
                program.entry % 4 == 0 && program.lies_within(IMAGE_START.into(), IMAGE_END)
            })
            .ok_or(LoadError::Invalid)?;

        let directory = allocate_block(SPACE_ORDER).ok_or(LoadError::NoMemory)?;
        let mut space = space(directory as usize);
        space.sections.0.copy_from_slice(unsafe { &(*addr_of!(KERNEL)).0 });
        space.connect(IMAGE_START, None);
        space.pages.publish(&space.sections.0);
        let mut image_pages = 0;
        let mut fill = || {
            for address in (IMAGE_START..IMAGE_END as u32).step_by(PAGE) {
                let Some(flags) = program.page_flags(address.into()) else { continue };
                let page = space.map_page(address, flags & PF_W != 0, flags & PF_X != 0)? as usize;
                let bytes = unsafe { core::slice::from_raw_parts_mut(page as *mut u8, PAGE) };
                program.fill_page(file, address.into(), bytes);
                write_back(page, PAGE);
                image_pages += 1;
            }
            for address in (STACK_END - STACK_PAGES * PAGE as u32..STACK_END).step_by(PAGE) {
                space.map_page(address, true, false)?;
            }
            Some(())
        };
        if fill().is_none() {
            space.release();
            free_block(directory, SPACE_ORDER);
            return Err(LoadError::NoMemory);
        }
        forget_instructions();
        let process = Process {
            page_directory: directory as u64,
            image_pages,
            stack_pages: STACK_PAGES,
            // The first table, and one page with the others.
            page_table_pages: (1 << SPACE_ORDER) + 1,
            extra_next: EXTRA_START,
            ..Process::EMPTY
        };
        Ok((process, program.entry))
    }

    /// Frees the memory of an ended process. No other thread may run meanwhile.
    pub fn release(process: &Process) {
        let directory = process.page_directory as usize;
        // Its last switch has already activated another space.
        let active = unsafe { ACTIVE };
        assert_ne!(active, directory);
        space(directory).release();
        free_block(directory as *mut u8, SPACE_ORDER);
    }

    fn area(process: *mut Process) -> Area {
        let next = unsafe { (*process).extra_next };
        Area { start: EXTRA_START, end: EXTRA_END, next, memory: total() }
    }

    pub fn shared_range(process: *mut Process, pages: usize) -> Option<u64> {
        let size = (pages as u64).checked_mul(PAGE as u64)?;
        extra_memory::find_range(&mut space_of(process), &area(process), size)
    }

    pub fn map_shared(process: *mut Process, address: u64, page: *mut u8, writable: bool) -> bool {
        if address > u32::MAX as u64 {
            return false;
        }
        space_of(process).map_shared(address as u32, page as u32, writable)
    }

    pub fn unmap_shared(process: *mut Process, address: u64) -> bool {
        if address > u32::MAX as u64 {
            return false;
        }
        space_of(process).unmap_shared(address as u32)
    }

    /// Lets the running process have more memory. See [`extra_memory::map`].
    pub fn map(process: *mut Process, length: u64) -> i64 {
        let status = interrupt_save();
        let mut area = area(process);
        let address = extra_memory::map(&mut space_of(process), &mut area, length);
        if address > 0 {
            unsafe {
                (*process).extra_next = area.next;
                (*process).extra_pages += length.div_ceil(PAGE as u64);
            }
        }
        interrupt_restore(status);
        address
    }

    /// Takes extra memory back. See [`extra_memory::unmap`].
    pub fn unmap(process: *mut Process, address: u64, length: u64) -> i64 {
        let status = interrupt_save();
        let area = area(process);
        let result = extra_memory::unmap(&mut space_of(process), &area, address, length);
        if result == 0 {
            unsafe { (*process).extra_pages -= length.div_ceil(PAGE as u64) };
        }
        interrupt_restore(status);
        result
    }

    /// Gives a program more stack. Returns `false` if it cannot continue.
    pub fn grow_stack(process: *mut Process, address: u32) -> bool {
        let status = interrupt_save();
        let grown = space_of(process).grow_stack(address);
        unsafe { (*process).extra_pages += u64::from(grown) };
        interrupt_restore(status);
        grown
    }

    /// All pages of programs, and of the kernel for them.
    pub fn used_pages() -> u64 {
        let status = interrupt_save();
        let pages = allocator().total_pages() - allocator().free_pages();
        interrupt_restore(status);
        pages
    }

    /// Bytes that programs can share.
    pub fn total() -> u64 {
        allocator().total_pages() * PAGE as u64
    }

    /// Whether a process may access this memory.
    pub fn allows(process: *mut Process, address: u64, length: usize, write: bool) -> bool {
        let status = interrupt_save();
        let mut space = space_of(process);
        let grown = space.prepare_stack(address, length);
        unsafe { (*process).extra_pages += grown };
        let allowed = space.allows(address, length, write);
        interrupt_restore(status);
        allowed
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
    extern crate std;

    use super::*;
    use std::boxed::Box;
    use std::collections::BTreeMap;

    /// Pages from 16 MiB on, as many as the test allows.
    struct Fake {
        limit: usize,
        next: u32,
        pages: BTreeMap<u32, Box<[u32; ENTRIES]>>,
    }

    impl Pages for Fake {
        fn allocate(&mut self) -> Option<u32> {
            if self.pages.len() == self.limit {
                return None;
            }
            self.next += PAGE as u32;
            self.pages.insert(self.next, Box::new([0; ENTRIES]));
            Some(self.next)
        }

        fn free(&mut self, page: u32) {
            assert!(self.pages.remove(&page).is_some(), "{page:#x} is not in use");
        }

        fn read(&self, table: u32, index: usize) -> u32 {
            self.pages[&table][index]
        }

        fn write(&mut self, table: u32, index: usize, entry: u32) {
            self.pages.get_mut(&table).unwrap()[index] = entry;
        }

        fn publish(&self, _: &[u32]) {}
        fn forget(&self) {}
    }

    fn space(limit: usize) -> AddressSpace<'static, Fake> {
        AddressSpace {
            sections: Box::leak(Box::new(Sections([0; SECTIONS]))),
            pages: Fake { limit, next: 0x100_0000, pages: BTreeMap::new() },
        }
    }

    #[test]
    fn pages_get_only_the_rights_they_need() {
        let mut space = space(9);
        // Small page, user access, cached, not global; bit 0 forbids execution.
        for (address, writable, executable, bits) in [
            (0x40_0000, false, true, 0x82e),
            (0x40_1000, false, false, 0x82f),
            (0x40_2000, true, false, 0x83f),
            (0x7f_f000, true, true, 0x83e),
        ] {
            let physical = space.map_page(address, writable, executable).unwrap();
            assert_eq!(space.entry(address), physical | bits);
        }
        // One page holds the tables of the program and its stack.
        assert_eq!(space.pages.pages.len(), 5);
        let table = space.table(0x40_0000).unwrap();
        assert_eq!(space.sections.0[4..8], [0, 1, 2, 3].map(|number| table + number * 0x400 + 1));
        assert_eq!((space.sections.0[3], space.sections.0[8]), (0, 0));
    }

    #[test]
    fn programs_reach_only_their_own_memory() {
        let mut space = space(9);
        space.sections.0[16] = kernel_section(16);
        space.map_page(0x40_0000, false, true).unwrap();
        space.map_page(0x40_1000, true, false).unwrap();
        space.map_page(0x7fff_f000, true, false).unwrap();
        assert!(space.allows(0x40_0000, 0x2000, false));
        assert!(!space.allows(0x40_0fff, 2, true));
        assert!(space.allows(0x40_1000, 0x1000, true));
        assert!(!space.allows(0x40_1fff, 2, false));
        assert!(space.allows(0x7fff_ffff, 1, true));
        assert!(!space.allows(0x7fff_ffff, 2, false));
        for outside in [0, 0x1000, 0x3f_ffff, 0x60_0000, 0x100_0000, 0x2020_0000, 1 << 32, u64::MAX] {
            assert!(!space.allows(outside, 1, false), "{outside:#x}");
            assert!(space.allows(outside.min(1 << 32), 0, true));
        }
    }

    #[test]
    fn a_stack_grows_down_to_its_guard_page() {
        let mut space = space(9);
        space.map_page(STACK_END - 0x1000, true, false).unwrap();
        assert!(!space.grow_stack(STACK_END - 1), "it is there already");
        assert!(space.grow_stack(STACK_END - 0x3001));
        assert!(space.entry(STACK_END - 0x4000) != 0);
        // The program names memory from inside one page to inside another.
        assert_eq!(space.prepare_stack(0x7f_cfff, 0x3000), 2);
        assert!(space.allows(0x7f_cfff, 0x3000, true));
        for outside in [STACK_START, STACK_START + 0xfff, STACK_END, STACK_START - 1, 0] {
            assert!(!space.grow_stack(outside), "{outside:#x}");
        }
        assert_eq!(space.prepare_stack(0, 0x40_0000), 0);
        assert_eq!(space.prepare_stack(STACK_END.into(), usize::MAX), 0);
        assert!(space.grow_stack(STACK_START + 0x1000));
        // No memory: four pages of stack, one for their table, and four others.
        while space.pages.allocate().is_some() {}
        assert!(!space.grow_stack(STACK_START + 0x2000));
        assert_eq!(space.entry(STACK_START + 0x2000), 0);
    }

    #[test]
    fn removed_pages_and_empty_tables_are_free_again() {
        let mut space = space(4);
        assert!(!space.unmap_page(0x4000_0000));
        for address in [0x4000_0000, 0x403f_f000] {
            assert!(space.map(address));
        }
        // Another table and its page would need two.
        assert!(!space.map(0x4040_0000));
        assert_eq!(space.pages.pages.len(), 3, "a failure leaves nothing behind");
        assert!(space.unmap(0x403f_f000));
        assert!(!space.unmap(0x403f_f000));
        assert!(space.is_free(0x403f_f000) && space.is_mapped(0x4000_0000));
        assert!(space.unmap(0x4000_0000));
        assert!(space.pages.pages.is_empty());
        assert_eq!(space.sections.0[0x400..0x404], [0; 4]);
    }

    #[test]
    fn a_released_space_owns_nothing_and_keeps_the_kernel() {
        let mut space = space(99);
        space.sections.0[16] = kernel_section(16);
        for address in [0x40_0000, 0x70_0000, 0x4000_0000, 0x4123_4000, 0x7fff_f000] {
            space.map_page(address, true, false).unwrap();
        }
        space.release();
        assert!(space.pages.pages.is_empty());
        assert_eq!(space.sections.0[16], kernel_section(16));
        assert_eq!(space.sections.0.iter().filter(|section| **section != 0).count(), 1);
    }

    #[test]
    fn sections_are_closed_to_programs() {
        assert_eq!(kernel_section(0), 0x40e);
        assert_eq!(kernel_section(16), 0x100_041e);
        assert_eq!(kernel_section(DEVICE_MEMORY / SECTION), 0x20_1412);
        assert_eq!(device_section(0x202), 0x2020_0416);
    }
}
