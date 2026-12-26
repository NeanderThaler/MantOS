//! Address spaces: the kernel in 1 MiB sections, programs in 4 KiB pages.
//!
//! Every process sees its program at 4 MiB and its stack below 8 MiB, like on the
//! PC, and extra memory from 1 GiB on. The kernel sees all memory at its physical
//! address, except the windows of the [`MemoryLayout`], closed to programs. Only
//! the addresses from 4 to 8 MiB are hidden while a process runs. RAM that starts
//! at 0 has the kernel image there, which therefore keeps the first 8 MiB.

use mantos_core::extra_memory::PageTables;

use crate::platform::{MemoryLayout, LAYOUT};

pub const IMAGE_START: u32 = 0x40_0000;
pub const STACK_START: u32 = 0x70_0000;
pub const STACK_END: u32 = STACK_START + SECTION as u32;
#[cfg(feature = "tab")]
pub const LARGE_IMAGE_START: u32 = 0x1c00_0000;
#[cfg(not(feature = "tab"))]
pub const LARGE_IMAGE_START: u32 = 0x3000_0000;
pub const LARGE_IMAGE_END: u32 = LARGE_IMAGE_START + 64 * SECTION as u32;
#[cfg(feature = "tab")]
pub const LARGE_STACK_START: u32 = 0x1500_0000;
#[cfg(not(feature = "tab"))]
pub const LARGE_STACK_START: u32 = 0x3800_0000;
pub const LARGE_STACK_END: u32 = LARGE_STACK_START + 8 * SECTION as u32;
#[cfg(feature = "tab")]
pub const CONTEXT_START: u32 = 0x1580_0000;
#[cfg(not(feature = "tab"))]
pub const CONTEXT_START: u32 = 0x3890_0000;
pub const IMAGE_LIMIT: u64 = 64 * 1024 * 1024;
/// Pages of stack that a program starts with. It gets others once it uses them,
/// except the lowest one: a program that needs even more must not go on.
pub const STACK_PAGES: u32 = 4;
/// Extra memory ends at 2 GiB, so that its addresses are positive numbers.
#[cfg(target_arch = "arm")]
const EXTRA_START: u64 = 0x4000_0000;
const EXTRA_END: u64 = 0x8000_0000;
/// Memory from here on is handed out.
pub const MEMORY_START: usize = LAYOUT.ram_start + LAYOUT.reserved * SECTION;

const SECTION: usize = 1 << 20;
/// Memory that devices read and write by themselves, so it is never cached. It
/// follows the kernel's code and data, whose code must be in the first section.
pub const DEVICE_MEMORY: usize = LAYOUT.ram_start + LAYOUT.kernel_sections * SECTION;
pub const PAGE: usize = 4096;
/// Pages in a section, and the pages of a stack.
pub const SECTION_PAGES: usize = SECTION / PAGE;
/// Sections in the 2 GiB that belong to an address space.
const SECTIONS: usize = 2048;
/// One page holds the tables of four neighboring sections.
const TABLES: usize = 4;
const ENTRIES: usize = TABLES * SECTION_PAGES;

#[cfg(target_arch = "arm")]
const PF_X: u32 = 1;
#[cfg(target_arch = "arm")]
const PF_W: u32 = 2;

// Descriptors in the ARMv6 format without subpages, which is also the short
// format of ARMv7.
const TABLE: u32 = 0b01;
const SECTION_ENTRY: u32 = 0b10;
const SECTION_NOT_EXECUTABLE: u32 = 1 << 4;
const SECTION_KERNEL_ONLY: u32 = 0b01 << 10;
const PAGE_ENTRY: u32 = 0b10;
const PAGE_NOT_EXECUTABLE: u32 = 1;
const PAGE_USER_READ: u32 = 0b10 << 4;
const PAGE_USER_WRITE: u32 = 0b11 << 4;
const PAGE_KERNEL_ONLY: u32 = 0b01 << 4;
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

/// A section of RAM.
fn kernel_section(layout: &MemoryLayout, number: usize) -> u32 {
    let address = number * SECTION;
    let uncached = address == layout.ram_start + layout.kernel_sections * SECTION
        || layout.kept.iter().any(|&(start, end)| (start..end).contains(&address));
    let kind = if uncached { SECTION_UNCACHED } else { CACHED };
    let entry = address as u32 | SECTION_ENTRY | SECTION_KERNEL_ONLY | kind;
    // The kernel's own code is in the first section.
    if address == layout.ram_start {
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

/// Memory that the kernel sees uncached, perhaps at another address.
fn window_section(physical: usize) -> u32 {
    physical as u32
        | SECTION_ENTRY
        | SECTION_KERNEL_ONLY
        | SECTION_NOT_EXECUTABLE
        | SECTION_UNCACHED
}

/// The kernel's view of a board: RAM up to `ram_end`, the devices and the
/// windows, all closed to programs.
fn map_kernel(table: &mut [u32; SECTIONS], layout: &MemoryLayout, ram_end: usize) {
    for number in layout.ram_start / SECTION..ram_end / SECTION {
        table[number] = kernel_section(layout, number);
    }
    for number in layout.devices.0 / SECTION..layout.devices.1 / SECTION {
        table[number] = device_section(number);
    }
    for &(start, physical, length) in layout.windows {
        for offset in (0..length).step_by(SECTION) {
            table[(start + offset) / SECTION] = window_section(physical + offset);
        }
    }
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
    tables: *mut u32,
}

/// Whether a program may get stack at this address.
fn is_stack(address: u32) -> bool {
    (STACK_START + PAGE as u32..STACK_END).contains(&address)
        || (LARGE_STACK_START + PAGE as u32..LARGE_STACK_END).contains(&address)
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
                unsafe { *self.tables += 1 };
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
        let empty = (0..ENTRIES).all(|index| self.pages.read(table, index) == 0);
        if empty {
            self.connect(address, None);
        }
        self.pages.forget();
        // Only now can no table walk reach the table any more.
        if empty {
            unsafe { *self.tables -= 1 };
            self.pages.free(table);
        }
        if !shared {
            self.pages.free(entry & ADDRESS);
        }
        true
    }

    fn unmap_page(&mut self, address: u32) -> bool { self.unmap_entry(address, false) }

    /// Closes a page of extra memory to the program without freeing its page.
    fn guard_page(&mut self, address: u32) -> bool {
        let Some(table) = self.table(address) else { return false };
        let index = entry_index(address);
        let entry = self.pages.read(table, index);
        if entry == 0 || entry & SHARED != 0 {
            return false;
        }
        self.pages
            .write(table, index, (entry & !PAGE_ACCESS) | PAGE_KERNEL_ONLY);
        self.pages.forget();
        true
    }

    fn is_guard(&self, address: u32) -> bool {
        let entry = self.entry(address);
        entry != 0 && entry & PAGE_ACCESS == PAGE_KERNEL_ONLY
    }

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
        let (start, stack_end) = if address >= u64::from(LARGE_STACK_START) {
            (address, u64::from(LARGE_STACK_END))
        } else {
            (address.max(STACK_START.into()), u64::from(STACK_END))
        };
        let start = start & !(PAGE as u64 - 1);
        let end = address.saturating_add(length as u64).min(stack_end);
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
            unsafe { *self.tables -= 1 };
        }
        unsafe { *self.tables = 0 };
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
    use core::ptr::{addr_of, addr_of_mut};

    use mantos_core::blocks::{order_for, BlockAccess, BlockAllocator};
    use mantos_core::extra_memory::{self, Area};
    use mantos_core::pages::MemoryRegion;
    use mantos_core::runtime::{self, ERROR_BUSY};
    use mantos_core::process::Process;

    use super::*;
    use crate::cpu::{self, write_back};
    use crate::interrupts::{handle_pending, interrupt_restore, interrupt_save};
    use crate::memory_map::MemoryMap;
    use crate::platform;

    /// The kernel image and the memory for devices; what RAM at 0 has below a
    /// running process.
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
            cpu::forget_translations();
        }

        fn pause(&self) {
            handle_pending();
        }
    }

    const SPACE_ORDER: usize = order_for(size_of::<Sections>());

    fn space(directory: usize, tables: *mut u32) -> AddressSpace<'static, Ram> {
        AddressSpace { sections: unsafe { &mut *(directory as *mut Sections) }, pages: Ram, tables }
    }

    fn space_of(process: *mut Process) -> AddressSpace<'static, Ram> {
        space(
            unsafe { (*process).page_directory } as usize,
            unsafe { core::ptr::addr_of_mut!((*process).page_table_pages) },
        )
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
    /// memory protection and the caches. Returns `false` if the memory map of the
    /// board does not fit its layout.
    ///
    /// # Safety
    /// Call once at boot, in supervisor mode with interrupts disabled and the
    /// MMU and caches off. [`platform::check_boot`] must have accepted `tree`,
    /// the kernel image must end below [`DEVICE_MEMORY`], and memory up to
    /// [`MEMORY_START`] must belong to the kernel.
    pub unsafe fn initialize(tree: usize) -> bool {
        let map = &mut *addr_of_mut!(MAP);
        *map = platform::memory_map(tree);
        let (start, end) = regions()
            .first()
            .map_or((0, 0), |ram| (ram.base as usize, (ram.base + ram.length) as usize));
        if start != LAYOUT.ram_start || end <= MEMORY_START || end > LAYOUT.ram_limit {
            return false;
        }
        let kernel = &mut (*addr_of_mut!(KERNEL)).0;
        map_kernel(kernel, &LAYOUT, end);
        #[cfg(feature = "hdmi")]
        if let Some((start, end)) = crate::hdmi::mapping() {
            for number in start / SECTION..=(end - 1) / SECTION {
                kernel[number] = window_section(number * SECTION);
            }
        }
        ACTIVE = kernel_space();
        cpu::enable_mmu(ACTIVE, addr_of!(NOTHING.0) as usize);
        forget_instructions();
        allocator().take_over(regions(), &RESERVED, &mut Ram, |place| place as usize as *mut u64)
    }

    /// Empties the instruction cache and the branch predictor.
    fn forget_instructions() {
        let status = interrupt_save();
        unsafe { cpu::forget_instructions() };
        interrupt_restore(status);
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
        cpu::set_table(space);
    }

    #[derive(Clone, Copy)]
    pub enum LoadError {
        Invalid,
        NotFound,
        NoMemory,
    }

    /// Builds the address space of a process from an executable retained in the
    /// kernel image. It uses the same bounded reader as file-backed programs.
    pub fn load(file: &[u8]) -> Result<(Process, u64), LoadError> {
        load_reader(
            |offset, output| {
                let start = usize::try_from(offset).ok()?;
                if start >= file.len() {
                    return Some(0);
                }
                let count = output.len().min(file.len() - start);
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        file.as_ptr().add(start),
                        output.as_mut_ptr(),
                        count,
                    );
                }
                Some(count)
            },
            file.len() as u64,
        )
    }

    #[inline(never)]
    pub fn load_reader(
        mut read: impl FnMut(u64, &mut [u8]) -> Option<usize>,
        file_length: u64,
    ) -> Result<(Process, u64), LoadError> {
        let scratch_page = match allocate_block(0) {
            Some(page) => page,
            None => return Err(LoadError::NoMemory),
        };
        if !zero_page(scratch_page as u64) {
            free_block(scratch_page, 0);
            return Err(LoadError::NoMemory);
        }
        let directory = match allocate_block(SPACE_ORDER) {
            Some(directory) => directory,
            None => {
                free_block(scratch_page, 0);
                return Err(LoadError::NoMemory);
            }
        };
        let mut process = Process {
            page_directory: directory as u64,
            page_table_pages: 1 << SPACE_ORDER,
            stack_top: 0,
            context_address: u64::from(CONTEXT_START),
            extra_next: EXTRA_START,
            ..Process::EMPTY
        };
        let process_pointer = &mut process as *mut Process;
        let scratch = unsafe { &mut *(scratch_page as *mut mantos_core::elf::StreamBuffers) };
        let result = (|| {
            let space = space_of(process_pointer);
            space.sections.0.copy_from_slice(unsafe { &(*addr_of!(KERNEL)).0 });
            space.pages.publish(&space.sections.0);
            let image = mantos_core::elf::load_stream_with_length_scratch(
                |offset, output| read(offset, output),
                file_length,
                u64::from(IMAGE_START),
                u64::from(IMAGE_START) + SECTION as u64,
                u64::from(LARGE_IMAGE_START),
                IMAGE_LIMIT,
                |address, flags| {
                    handle_pending();
                    let mut space = space_of(process_pointer);
                    if space.table(address as u32).is_some()
                        && space.entry(address as u32) != 0
                    {
                        return true;
                    }
                    if space.entry(address as u32) != 0 {
                        return false;
                    }
                    let Some(page) = space.map_page(
                        address as u32,
                        flags & PF_W != 0,
                        flags & PF_X != 0,
                    ) else { return false };
                    process.image_pages += 1;
                    let _ = page;
                    true
                },
                |address, load| {
                    let page = (space_of(process_pointer).entry(address as u32) & ADDRESS) as usize;
                    let loaded = page != 0
                        && load(unsafe { core::slice::from_raw_parts_mut(page as *mut u8, PAGE) });
                    write_back(page, PAGE);
                    loaded
                },
                scratch,
            ).ok_or(LoadError::Invalid)?;
            let entry = image.entry;
            // Programs are ARM code, not Thumb.
            if entry % 4 != 0 {
                return Err(LoadError::Invalid);
            }
            let large = !image.lies_within(
                u64::from(IMAGE_START),
                u64::from(IMAGE_START) + SECTION as u64,
            );
            process.stack_top = u64::from(if large { LARGE_STACK_END } else { STACK_END });
            for index in 0..4u32 {
                let address = process.stack_top as u32 - (index + 1) * PAGE as u32;
                if space_of(process_pointer).map_page(address, true, false).is_none() {
                    return Err(LoadError::NoMemory);
                }
                process.stack_pages += 1;
            }
            forget_instructions();
            Ok((process, entry))
        })();
        free_block(scratch_page, 0);
        if result.is_err() {
            space_of(process_pointer).release();
            free_block(directory, SPACE_ORDER);
        }
        result
    }

    /// The size of a program file, if it is not too large.
    pub fn program_length<F: mantos_core::files::FileSystem>(
        files: &mut F,
        path: &str,
    ) -> Result<u64, LoadError> {
        if !files.is_file(path) {
            return Err(LoadError::NotFound);
        }
        files.file_size(path).filter(|&length| length <= IMAGE_LIMIT).ok_or(LoadError::Invalid)
    }

    /// Frees the memory of an ended process. No other thread may run meanwhile.
    pub fn release(process: &Process) {
        let directory = process.page_directory as usize;
        // Its last switch has already activated another space.
        let active = unsafe { ACTIVE };
        assert_ne!(active, directory);
        space_of(process as *const Process as *mut Process).release();
        free_block(directory as *mut u8, SPACE_ORDER);
    }

    fn area(process: *mut Process) -> Area {
        let next = unsafe { (*process).extra_next };
        Area { start: EXTRA_START, end: EXTRA_END, next, memory: total() }
    }

    pub fn shared_range(process: *mut Process, pages: usize) -> Option<u64> {
        let size = (pages as u64).checked_mul(PAGE as u64)?;
        crate::sched::hold();
        let status = interrupt_save();
        let range = extra_memory::find_range(&mut space_of(process), &area(process), size);
        interrupt_restore(status);
        crate::sched::release();
        range
    }

    pub fn map_shared(process: *mut Process, address: u64, page: *mut u8, writable: bool) -> bool {
        if address > u32::MAX as u64 {
            return false;
        }
        crate::sched::hold();
        let status = interrupt_save();
        let mapped = space_of(process).map_shared(address as u32, page as u32, writable);
        interrupt_restore(status);
        crate::sched::release();
        mapped
    }

    pub fn unmap_shared(process: *mut Process, owner: u32, address: u64) -> bool {
        if address > u32::MAX as u64 {
            return false;
        }
        crate::sched::hold();
        let status = interrupt_save();
        let unmapped = !runtime::user_range_busy::<crate::process::Pi>(owner, address, PAGE as u64)
            && space_of(process).unmap_shared(address as u32);
        interrupt_restore(status);
        crate::sched::release();
        unmapped
    }

    /// Lets the running process have more memory. See [`extra_memory::map`].
    pub fn map(process: *mut Process, length: u64) -> i64 {
        crate::sched::hold();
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
        crate::sched::release();
        address
    }

    /// Takes extra memory back. See [`extra_memory::unmap`].
    pub fn unmap(process: *mut Process, address: u64, length: u64) -> i64 {
        crate::sched::hold();
        let status = interrupt_save();
        let result = if runtime::user_range_busy::<crate::process::Pi>(
            crate::process::current_id(),
            address,
            length,
        ) {
            i64::from(ERROR_BUSY)
        } else {
            let area = area(process);
            extra_memory::unmap(&mut space_of(process), &area, address, length)
        };
        if result == 0 {
            unsafe { (*process).extra_pages -= length.div_ceil(PAGE as u64) };
        }
        interrupt_restore(status);
        crate::sched::release();
        result
    }

    /// Closes one page of extra memory to its program.
    pub fn guard(process: *mut Process, address: u64) -> i64 {
        crate::sched::hold();
        let status = interrupt_save();
        let result = if runtime::user_range_busy::<crate::process::Pi>(
            crate::process::current_id(),
            address,
            PAGE as u64,
        ) {
            i64::from(ERROR_BUSY)
        } else {
            let area = area(process);
            if address & (PAGE as u64 - 1) != 0 || address < area.start || address >= area.end {
                extra_memory::INVALID
            } else {
                let mut space = space_of(process);
                if !space.is_mapped(address) || !space.guard_page(address as u32) {
                    extra_memory::NOT_MAPPED
                } else {
                    0
                }
            }
        };
        interrupt_restore(status);
        crate::sched::release();
        result
    }

    pub fn is_guard(process: *mut Process, address: u32) -> bool {
        let status = interrupt_save();
        let guarded = space_of(process).is_guard(address);
        interrupt_restore(status);
        guarded
    }

    /// Gives a program more stack. Returns `false` if it cannot continue.
    pub fn grow_stack(process: *mut Process, address: u32) -> bool {
        crate::sched::hold();
        let status = interrupt_save();
        let grown = space_of(process).grow_stack(address);
        unsafe { (*process).extra_pages += u64::from(grown) };
        interrupt_restore(status);
        crate::sched::release();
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
        crate::sched::hold();
        let status = interrupt_save();
        let mut space = space_of(process);
        let grown = space.prepare_stack(address, length);
        unsafe { (*process).extra_pages += grown };
        let allowed = space.allows(address, length, write);
        interrupt_restore(status);
        crate::sched::release();
        allowed
    }

    /// Empty pages for what a program gets from its parent. See `Target::map_context`.
    pub fn map_context(process: &mut Process, pages: u32) -> bool {
        for index in 0..pages {
            let address = process.context_address as u32 + index * PAGE as u32;
            if space_of(process).map_page(address, true, false).is_none() {
                return false;
            }
            process.context_pages += 1;
        }
        true
    }

    pub fn context_pointer(process: *mut Process, address: u64) -> Option<*mut u8> {
        if address > u32::MAX as u64 { return None; }
        let status = interrupt_save();
        let physical = space_of(process).entry(address as u32) & ADDRESS;
        interrupt_restore(status);
        (physical != 0).then(|| unsafe {
            (physical as usize as *mut u8).add((address as usize) & (PAGE - 1))
        })
    }

    /// Asks the processor whether a program could access an address in the
    /// active address space.
    pub fn user_access(address: u32, write: bool) -> bool {
        cpu::user_access(address, write)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::platform::{PI, TAB, TAB_LOG, TAB_SCREEN};
    use mantos_core::blocks::usable_ranges;
    use std::boxed::Box;
    use std::collections::BTreeMap;
    use std::vec::Vec;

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
            tables: Box::leak(Box::new(0)),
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
        space.sections.0[16] = kernel_section(&PI, 16);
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
    fn guarded_pages_stay_mapped_until_they_are_released() {
        let mut guarded = space(3);
        assert!(guarded.map(0x4000_0000));
        assert!(guarded.map(0x4000_1000));
        assert!(guarded.guard_page(0x4000_0000));
        assert!(guarded.guard_page(0x4000_0000));
        assert!(!guarded.guard_page(0x4000_3000));
        assert!(guarded.map_shared(0x4000_3000, 0x200_0000, true));
        assert!(!guarded.guard_page(0x4000_3000));
        assert!(guarded.is_guard(0x4000_0000));
        assert!(!guarded.is_guard(0x4000_1000));
        assert!(!guarded.is_guard(0x4000_3000));
        assert!(!guarded.allows(0x4000_0000, PAGE, false));
        assert!(guarded.allows(0x4000_1000, PAGE, true));
        assert!(!guarded.is_free(0x4000_0000));
        assert!(guarded.is_mapped(0x4000_0000));
        assert!(guarded.unmap(0x4000_0000));
        assert!(guarded.unmap(0x4000_1000));
        assert!(guarded.unmap_shared(0x4000_3000));
        assert!(guarded.pages.pages.is_empty());

        let mut released = space(2);
        assert!(released.map(0x4000_0000));
        assert!(released.guard_page(0x4000_0000));
        released.release();
        assert!(released.pages.pages.is_empty());
    }

    #[test]
    fn a_released_space_owns_nothing_and_keeps_the_kernel() {
        let mut space = space(99);
        space.sections.0[16] = kernel_section(&PI, 16);
        for address in [0x40_0000, 0x70_0000, 0x4000_0000, 0x4123_4000, 0x7fff_f000] {
            space.map_page(address, true, false).unwrap();
        }
        space.release();
        assert!(space.pages.pages.is_empty());
        assert_eq!(space.sections.0[16], kernel_section(&PI, 16));
        assert_eq!(space.sections.0.iter().filter(|section| **section != 0).count(), 1);
    }

    #[test]
    fn sections_are_closed_to_programs() {
        assert_eq!(kernel_section(&PI, 0), 0x40e);
        assert_eq!(kernel_section(&PI, 16), 0x100_041e);
        assert_eq!(kernel_section(&PI, 2), 0x20_041e);
        assert_eq!(kernel_section(&PI, 3), 0x30_1412);
        assert_eq!(device_section(0x202), 0x2020_0416);
    }

    #[test]
    fn the_tablet_keeps_its_logs_and_reaches_memory_above_1_gib() {
        let mut table = Box::new([0; SECTIONS]);
        map_kernel(&mut table, &TAB, TAB.ram_limit);
        let entry = |address: usize| table[address / SECTION];
        assert_eq!(entry(0x2000_8000), 0x2000_040e);
        assert_eq!(entry(0x2040_0000), 0x2040_1412);
        assert_eq!(entry(0x2600_0000), 0x2600_1412);
        assert_eq!(entry(0x2650_0000), 0x2650_041e);
        assert_eq!(entry(0x1000_0000), 0x1000_0416);
        assert_eq!(entry(TAB_SCREEN), 0x6700_1412);
        assert_eq!(entry(TAB_LOG + SECTION), 0x4010_1412);
        // Nothing of the kernel is where programs have their memory.
        assert!(table[0x400..].iter().all(|&section| section == 0));
        assert!(table[IMAGE_START as usize / SECTION..][..4].iter().all(|&section| section == 0));

        let map = crate::memory_map::MemoryMap::fixed(&TAB).unwrap();
        let mut ranges = Vec::new();
        let kernel = [(0, (TAB.ram_start + TAB.reserved * SECTION) as u64)];
        usable_ranges(map.regions(), &kernel, &mut |start, end| ranges.push((start, end)));
        assert_eq!(ranges, [(0x2180_0000, 0x25f0_0000), (0x2650_0000, 0x4000_0000)]);
    }
}
