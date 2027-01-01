extern crate std;

use std::boxed::Box;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::vec;
use std::vec::Vec;

use super::*;
use crate::extra_memory::Area;
use crate::files::{RamEntry, RamFileSystem};
use crate::program_memory::Caller;

const SMALL: u64 = 0x40_0000;
const LARGE: u64 = 0x1000_0000;
const CONTEXT: u64 = 0x3100_0000;
const EXTRA: u64 = 0x4000_0000;
const PAGE: usize = PAGE_SIZE as usize;
/// The pages that an address space takes itself.
const SPACE_PAGES: u32 = 2;

const RX: u32 = 5;
const RW: u32 = 6;

struct Mapped {
    bytes: Box<[u8; PAGE]>,
    writable: bool,
    executable: bool,
}

/// One address space and the memory around it. Every page of the kernel, of the
/// space, of its tables and of the program takes one allocation.
#[derive(Default)]
struct Machine {
    /// Allocations that still succeed.
    memory: usize,
    work: Option<Box<[u64; PAGE / 8]>>,
    space: bool,
    pages: BTreeMap<u64, Mapped>,
    /// The sections of 2 MiB that have a table.
    tables: BTreeSet<u64>,
    events: Vec<&'static str>,
}

impl Machine {
    fn take(&mut self) -> bool {
        let free = self.memory != 0;
        self.memory = self.memory.saturating_sub(1);
        free
    }

    fn nothing_is_left(&self) -> bool {
        self.work.is_none() && !self.space && self.pages.is_empty() && self.tables.is_empty()
    }
}

std::thread_local! {
    static MACHINE: RefCell<Machine> = RefCell::new(Machine::default());
}

fn machine<R>(operation: impl FnOnce(&mut Machine) -> R) -> R {
    MACHINE.with(|machine| operation(&mut machine.borrow_mut()))
}

fn start(memory: usize) {
    machine(|machine| *machine = Machine { memory, ..Machine::default() });
}

fn events() -> Vec<&'static str> {
    machine(|machine| core::mem::take(&mut machine.events))
}

fn event(name: &'static str) {
    machine(|machine| machine.events.push(name));
}

/// With `STRICT`, it pauses at every page and starts programs at multiples of 4 only.
struct Kernel<const STRICT: bool>;
type Plain = Kernel<false>;
type Strict = Kernel<true>;

struct Tables(*mut Process);

impl PageTables for Tables {
    fn record(&mut self) -> *mut Process {
        self.0
    }

    fn area(&mut self) -> Area {
        unimplemented!("a load takes no extra memory")
    }

    fn is_free(&mut self, address: u64) -> bool {
        !self.is_mapped(address)
    }

    fn is_mapped(&mut self, address: u64) -> bool {
        machine(|machine| machine.pages.contains_key(&address))
    }

    fn map(&mut self, address: u64, writable: bool, executable: bool) -> bool {
        assert_eq!(address % PAGE_SIZE, 0);
        machine(|machine| {
            assert!(machine.space && !machine.pages.contains_key(&address));
            let section = address >> 21;
            let new_table = !machine.tables.contains(&section);
            if !machine.take() || new_table && !machine.take() {
                return false;
            }
            if new_table {
                machine.tables.insert(section);
                // Safety: the record of the loader.
                unsafe { (*self.0).page_table_pages += 1 };
            }
            let bytes = Box::new([0; PAGE]);
            machine.pages.insert(address, Mapped { bytes, writable, executable });
            true
        })
    }

    fn unmap(&mut self, _: u64) -> bool {
        unimplemented!()
    }

    fn share(&mut self, _: u64, _: u64, _: bool) -> bool {
        unimplemented!()
    }

    fn unshare(&mut self, _: u64) -> bool {
        unimplemented!()
    }

    fn guard(&mut self, _: u64) -> bool {
        unimplemented!()
    }

    fn is_guarded(&mut self, _: u64) -> bool {
        unimplemented!()
    }

    fn is_shared(&mut self, _: u64) -> bool {
        unimplemented!()
    }

    fn reserve(&mut self, _: u64) -> bool {
        unimplemented!()
    }

    fn unreserve(&mut self, _: u64) -> bool {
        unimplemented!()
    }

    fn is_reserved(&mut self, _: u64) -> bool {
        unimplemented!()
    }

    fn may_access(&mut self, _: u64, _: bool) -> bool {
        unimplemented!()
    }

    fn is_stack(&mut self, _: u64) -> bool {
        unimplemented!()
    }

    fn has_stack_page(&mut self, _: u64) -> bool {
        unimplemented!()
    }

    fn pause(&mut self) {
        event("pause");
    }
}

impl<const STRICT: bool> Caller for Kernel<STRICT> {
    fn held<R>(operation: impl FnOnce() -> R) -> R {
        operation()
    }

    fn masked<R>(operation: impl FnOnce() -> R) -> R {
        operation()
    }

    fn running() -> Option<*mut Process> {
        None
    }

    fn running_id() -> u32 {
        0
    }

    fn record_of(_: u32) -> Option<*mut Process> {
        None
    }

    fn in_use(_: u32, _: u64, _: u64) -> bool {
        false
    }

    fn allocate_work_page() -> Option<(u64, *mut u8)> {
        machine(|machine| {
            assert!(machine.work.is_none());
            if !machine.take() {
                return None;
            }
            let page = machine.work.insert(Box::new([0; PAGE / 8]));
            Some((1, page.as_mut_ptr().cast()))
        })
    }

    fn free_work_page(page: u64) {
        assert_eq!(page, 1);
        machine(|machine| assert!(machine.work.take().is_some()));
    }
}

impl<const STRICT: bool> ProgramMemory for Kernel<STRICT> {
    type Tables = Tables;

    fn with_tables<R>(process: *mut Process, operation: impl FnOnce(&mut Tables) -> R) -> R {
        operation(&mut Tables(process))
    }

    fn loaded_page(_: &Process, address: u64) -> Option<*mut u8> {
        machine(|machine| {
            let page = machine.pages.get_mut(&(address & !(PAGE_SIZE - 1)))?;
            Some(page.bytes.as_mut_ptr())
        })
    }

    fn free_memory(_: &Process) {
        machine(|machine| {
            assert!(machine.space, "freed once");
            assert!(machine.work.is_none(), "the work page is freed first");
            machine.space = false;
            machine.pages.clear();
            machine.tables.clear();
        });
    }

    fn user_memory(_: u64, _: usize, _: bool) -> Option<*mut [u8]> {
        None
    }
}

impl<const STRICT: bool> ProgramLoader for Kernel<STRICT> {
    const LAYOUT: Layout = Layout {
        image_start: SMALL,
        image_end: SMALL + 0x10_0000,
        large_image_start: LARGE,
        image_limit: 8 << 20,
        stack_end: 0x80_0000,
        large_stack_end: 0x3000_0000,
        context_start: CONTEXT,
        extra_start: EXTRA,
    };
    const PAUSE_AT_EVERY_PAGE: bool = STRICT;

    fn new_space(process: *mut Process) -> bool {
        machine(|machine| {
            if !machine.take() {
                return false;
            }
            machine.space = true;
            // Safety: the record of the loader.
            unsafe {
                (*process).page_directory = 0x7000;
                (*process).page_table_pages = SPACE_PAGES;
            }
            true
        })
    }

    fn page_filled(_: *mut u8) {
        event("filled");
    }

    fn image_loaded() {
        event("loaded");
    }

    fn may_start_at(entry: u64) -> bool {
        !STRICT || entry % 4 == 0
    }
}

/// A segment: its address, flags, the bytes in the file and the size in memory.
type Segment<'a> = (u64, u32, &'a [u8], u64);

/// A program file for the PC.
fn program(entry: u64, segments: &[Segment]) -> Vec<u8> {
    let mut file = vec![0; 64 + 56 * segments.len()];
    let put = |file: &mut Vec<u8>, at: usize, value: u64, size: usize| {
        file[at..at + size].copy_from_slice(&value.to_le_bytes()[..size]);
    };
    file[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    put(&mut file, 16, 2, 2);
    put(&mut file, 18, 62, 2);
    put(&mut file, 20, 1, 4);
    put(&mut file, 24, entry, 8);
    put(&mut file, 32, 64, 8);
    put(&mut file, 54, 56, 2);
    put(&mut file, 56, segments.len() as u64, 2);
    for (index, &(address, flags, bytes, size)) in segments.iter().enumerate() {
        let header = 64 + 56 * index;
        let offset = file.len() as u64;
        put(&mut file, header, 1, 4);
        put(&mut file, header + 4, flags.into(), 4);
        put(&mut file, header + 8, offset, 8);
        put(&mut file, header + 16, address, 8);
        put(&mut file, header + 32, bytes.len() as u64, 8);
        put(&mut file, header + 40, size, 8);
        file.extend_from_slice(bytes);
    }
    file
}

/// Code of one page and a half, and data in two pages with memory behind it.
fn good() -> Vec<u8> {
    let code = [1; PAGE + PAGE / 2];
    let data = [2; 100];
    program(
        SMALL + 8,
        &[(SMALL, RX, &code, code.len() as u64), (SMALL + 3 * PAGE_SIZE - 50, RW, &data, 0x1100)],
    )
}

fn rights(address: u64) -> (bool, bool) {
    machine(|machine| (machine.pages[&address].writable, machine.pages[&address].executable))
}

fn bytes(address: u64) -> [u8; PAGE] {
    machine(|machine| *machine.pages[&address].bytes)
}

#[test]
fn a_program_gets_its_image_and_stack() {
    start(usize::MAX);
    let (process, entry) = load_bytes::<Plain>(&good()).ok().unwrap();
    assert_eq!(entry, SMALL + 8);
    // Two pages of code and, behind one page of nothing, three of data.
    assert_eq!((process.image_pages, process.stack_pages), (5, 4));
    assert_eq!((process.context_pages, process.extra_pages), (0, 0));
    assert_eq!(process.page_table_pages, SPACE_PAGES + 2);
    assert_eq!((process.stack_top, process.context_address), (0x80_0000, CONTEXT));
    assert_eq!((process.extra_next, process.page_directory), (EXTRA, 0x7000));

    assert_eq!(bytes(SMALL), [1; PAGE]);
    assert_eq!(bytes(SMALL + PAGE_SIZE)[..PAGE / 2], [1; PAGE / 2]);
    assert_eq!(bytes(SMALL + PAGE_SIZE)[PAGE / 2..], [0; PAGE / 2]);
    assert_eq!(bytes(SMALL + 2 * PAGE_SIZE)[PAGE - 50..], [2; 50]);
    assert_eq!(bytes(SMALL + 3 * PAGE_SIZE)[..50], [2; 50]);
    assert_eq!(bytes(SMALL + 3 * PAGE_SIZE)[50..], [0; PAGE - 50]);
    assert_eq!(bytes(SMALL + 4 * PAGE_SIZE), [0; PAGE]);
    for index in 1..=4 {
        let page = 0x80_0000 - index * PAGE_SIZE;
        assert_eq!(rights(page), (true, false), "{page:#x}");
        assert_eq!(bytes(page), [0; PAGE]);
    }
    machine(|machine| assert!(machine.work.is_none() && machine.pages.len() == 9));
    // Each part of a segment in a page is written once, then the stack is added.
    let seen = events();
    assert_eq!(seen.iter().filter(|event| **event == "filled").count(), 4);
    assert_eq!(seen.iter().filter(|event| **event == "pause").count(), 5);
    assert_eq!(seen.last(), Some(&"loaded"));
    Plain::free_memory(&process);
    assert!(machine(|machine| machine.nothing_is_left()));
}

#[test]
fn each_page_gets_the_rights_of_its_segments() {
    start(usize::MAX);
    let file = program(
        SMALL,
        &[
            (SMALL, 5, b"x", 1),
            (SMALL + PAGE_SIZE, 4, b"", 1),
            (SMALL + 2 * PAGE_SIZE, 6, b"", 1),
            (SMALL + 3 * PAGE_SIZE, 7, b"", 1),
            // Code and data in one page.
            (SMALL + 4 * PAGE_SIZE, 5, b"c", 16),
            (SMALL + 4 * PAGE_SIZE + 16, 6, b"d", 16),
        ],
    );
    let (process, _) = load_bytes::<Plain>(&file).ok().unwrap();
    assert_eq!(process.image_pages, 5);
    for (page, expected) in
        [(false, true), (false, false), (true, false), (true, true), (true, true)]
            .into_iter()
            .enumerate()
    {
        assert_eq!(rights(SMALL + page as u64 * PAGE_SIZE), expected, "page {page}");
    }
    let shared = bytes(SMALL + 4 * PAGE_SIZE);
    assert_eq!((shared[0], shared[16]), (b'c', b'd'));
}

#[test]
fn a_kernel_can_pause_at_every_page_of_every_segment() {
    let file = program(SMALL, &[(SMALL, RX, b"", 16), (SMALL + 16, RW, b"", 16)]);
    start(usize::MAX);
    assert!(load_bytes::<Plain>(&file).is_ok());
    assert_eq!(events(), ["pause", "loaded"]);
    start(usize::MAX);
    assert!(load_bytes::<Strict>(&file).is_ok());
    assert_eq!(events(), ["pause", "pause", "loaded"]);
}

#[test]
fn a_large_program_gets_the_large_stack() {
    start(usize::MAX);
    let file = program(LARGE, &[(LARGE, RX, b"code", 3 << 20)]);
    let (process, _) = load_bytes::<Plain>(&file).ok().unwrap();
    assert_eq!((process.image_pages, process.stack_pages), (768, 4));
    // Two tables for the image and one for the stack.
    assert_eq!(process.page_table_pages, SPACE_PAGES + 3);
    assert_eq!(process.stack_top, 0x3000_0000);
    assert_eq!(rights(0x3000_0000 - 4 * PAGE_SIZE), (true, false));

    // A segment that leaves the small range makes a program large, if it fits there.
    start(usize::MAX);
    let file = program(SMALL, &[(SMALL, RX, b"code", 2 << 20)]);
    assert_eq!(load_bytes::<Plain>(&file).err(), Some(LoadError::Invalid));
    assert!(machine(|machine| machine.nothing_is_left()));
}

#[test]
fn broken_files_leave_nothing_behind() {
    let refused = |file: &[u8], why: &str| {
        start(usize::MAX);
        assert_eq!(load_bytes::<Plain>(file).err(), Some(LoadError::Invalid), "{why}");
        assert!(machine(|machine| machine.nothing_is_left()), "{why}");
        assert!(!events().contains(&"loaded"), "{why}");
    };
    let file = good();
    refused(b"", "empty");
    refused(&file[..40], "half a header");
    refused(&file[..100], "half a table");
    refused(&file[..file.len() - 1], "half a segment");
    let changed = |at: usize, value: u8| {
        let mut file = good();
        file[at] = value;
        file
    };
    refused(&changed(0, 0), "no ELF");
    refused(&changed(4, 3), "unknown class");
    refused(&changed(18, 3), "another processor");
    refused(&changed(64, 3), "it wants an interpreter");
    let one = |address, size| program(address, &[(address, RX, b"", size)]);
    refused(&program(SMALL, &[(SMALL, RW, b"", 16)]), "nothing to run");
    refused(&one(0x1000, 16), "below the image");
    refused(&one(u64::MAX - 7, 16), "past the last address");
    refused(&one(LARGE, (8 << 20) + 1), "more memory than the limit");
    refused(&program(SMALL, &[(SMALL, RX, b"", 16), (SMALL + 8, RW, b"", 16)]), "overlap");
    refused(&vec![0; (8 << 20) + 1], "a file over the limit");

    // A read that fails after the pages are mapped.
    start(usize::MAX);
    let end = file.len() as u64;
    let result = load_reader::<Plain>(
        |offset, output| {
            let rest = file.get(offset as usize..)?;
            let count = output.len().min(rest.len());
            output[..count].copy_from_slice(&rest[..count]);
            (offset + count as u64 != end).then_some(count)
        },
        end,
    );
    assert_eq!(result.err(), Some(LoadError::Invalid));
    assert!(events().contains(&"filled"));
    assert!(machine(|machine| machine.nothing_is_left()));
}

#[test]
fn without_memory_at_any_step_everything_is_freed() {
    let file = good();
    // The work page and the space, five pages of the image and their table,
    // four of the stack and theirs.
    for memory in 0..13 {
        start(memory);
        let expected = match memory {
            // The parser reports a missing page of the image like a broken file.
            2..=7 => LoadError::Invalid,
            _ => LoadError::NoMemory,
        };
        assert_eq!(load_bytes::<Plain>(&file).err(), Some(expected), "{memory}");
        assert!(machine(|machine| machine.nothing_is_left()), "{memory}");
        assert!(!events().contains(&"loaded"));
    }
    start(13);
    let (process, _) = load_bytes::<Plain>(&file).ok().unwrap();
    assert_eq!(machine(|machine| machine.memory), 0);
    Plain::free_memory(&process);
}

#[test]
fn an_entry_that_the_kernel_refuses_gets_no_stack() {
    let file = program(SMALL + 2, &[(SMALL, RX, b"code", 16)]);
    start(usize::MAX);
    assert!(load_bytes::<Plain>(&file).is_ok());
    start(usize::MAX);
    assert_eq!(load_bytes::<Strict>(&file).err(), Some(LoadError::Invalid));
    assert!(machine(|machine| machine.nothing_is_left()));
    // Its stack was never taken.
    assert_eq!(machine(|machine| usize::MAX - machine.memory), 4);
}

#[test]
fn pages_for_arguments_are_counted_and_writable() {
    start(usize::MAX);
    let (mut process, _) = load_bytes::<Plain>(&good()).ok().unwrap();
    let tables = process.page_table_pages;
    assert!(Plain::map_context(&mut process, 3));
    assert_eq!((process.context_pages, process.page_table_pages), (3, tables + 1));
    for page in 0..3 {
        assert_eq!(rights(CONTEXT + page * PAGE_SIZE), (true, false));
    }
    let start_of_page = Plain::context_pointer(&process, CONTEXT + PAGE_SIZE).unwrap();
    let inside = Plain::context_pointer(&process, CONTEXT + PAGE_SIZE + 5).unwrap();
    assert_eq!(inside as usize - start_of_page as usize, 5);
    assert_eq!(Plain::context_pointer(&process, CONTEXT + 3 * PAGE_SIZE), None);
    assert_eq!((process.image_pages, process.stack_pages, process.extra_pages), (5, 4, 0));

    // Room for the table and one page: it is counted, and freed with the rest.
    start(usize::MAX);
    let (mut process, _) = load_bytes::<Plain>(&good()).ok().unwrap();
    machine(|machine| machine.memory = 2);
    assert!(!Plain::map_context(&mut process, 3));
    assert_eq!(process.context_pages, 1);
    Plain::free_memory(&process);
    assert!(machine(|machine| machine.nothing_is_left()));
}

#[test]
fn a_program_file_must_exist_and_fit() {
    static LARGEST: [u8; (8 << 20) + 1] = [0; (8 << 20) + 1];
    static FILES: [RamEntry; 2] = [
        RamEntry::file("good", b"1234"),
        RamEntry::file("large", &LARGEST),
    ];
    let mut files = RamFileSystem::new(&FILES);
    let mut length = |path| program_length::<Plain>(&mut files, path);
    assert_eq!(length("/good"), Ok(4));
    assert_eq!(length("/large"), Err(LoadError::Invalid));
    assert_eq!(length("/missing"), Err(LoadError::NotFound));
    assert_eq!(length("/"), Err(LoadError::NotFound));
    assert_eq!(
        [LoadError::NotFound, LoadError::NoMemory, LoadError::Invalid].map(LoadError::code),
        [ERROR_NOT_FOUND, ERROR_NO_MEMORY, ERROR_INVALID]
    );
}

struct FailingFiles(FileError);

impl FileSystem for FailingFiles {
    fn list(&mut self, _: &str, _: &mut dyn FnMut(&[u8], bool)) -> bool {
        false
    }
    fn read(&mut self, _: &str, _: &mut [u8]) -> Option<usize> {
        None
    }
    fn read_range(&mut self, _: &str, _: u64, _: &mut [u8]) -> Option<usize> {
        None
    }
    fn write(&mut self, _: &str, _: &[u8]) -> bool {
        false
    }
    fn is_file(&mut self, _: &str) -> bool {
        false
    }
    fn is_directory(&mut self, _: &str) -> bool {
        false
    }
    fn file_size_result(&mut self, _: &str) -> Result<Option<u64>, FileError> {
        Err(self.0)
    }
}

#[test]
fn detailed_runtime_codes_preserve_busy_and_unknown_errors() {
    assert_eq!(DetailedLoadError::from(ERROR_INVALID), DetailedLoadError::Invalid);
    assert_eq!(
        DetailedLoadError::from(ERROR_NOT_FOUND),
        DetailedLoadError::NotFound
    );
    assert_eq!(
        DetailedLoadError::from(ERROR_NO_MEMORY),
        DetailedLoadError::NoMemory
    );
    assert_eq!(
        DetailedLoadError::from(ERROR_FULL),
        DetailedLoadError::NoMemory
    );
    assert_eq!(
        DetailedLoadError::from(crate::runtime::ERROR_BUSY),
        DetailedLoadError::Code(crate::runtime::ERROR_BUSY)
    );
    assert_eq!(
        DetailedLoadError::from(12_345),
        DetailedLoadError::Code(12_345)
    );
}

#[test]
fn detailed_lengths_preserve_file_errors() {
    for (error, expected) in [
        (FileError::NotFound, DetailedLoadError::NotFound),
        (FileError::Io, DetailedLoadError::Io),
        (FileError::Corrupt, DetailedLoadError::Invalid),
    ] {
        let mut files = FailingFiles(error);
        assert_eq!(
            program_length_detailed::<Plain>(&mut files, "/bad"),
            Err(expected)
        );
    }
    let mut files = RamFileSystem::new(&[]);
    assert_eq!(
        program_length_detailed::<Plain>(&mut files, "/missing"),
        Err(DetailedLoadError::NotFound)
    );
}

#[test]
fn detailed_read_errors_survive_the_parser_and_free_memory() {
    let file = good();
    for (error, expected) in [
        (FileError::NotFound, DetailedLoadError::NotFound),
        (FileError::Io, DetailedLoadError::Io),
        (FileError::Corrupt, DetailedLoadError::Invalid),
    ] {
        start(usize::MAX);
        let result = load_detailed_reader::<Plain>(
            |offset, output| {
                // The first segment body starts after the two program headers.
                if offset >= 176 {
                    return Err(error);
                }
                let rest = &file[offset as usize..];
                let count = output.len().min(rest.len());
                output[..count].copy_from_slice(&rest[..count]);
                Ok(count)
            },
            file.len() as u64,
        );
        assert_eq!(result.err(), Some(expected));
        assert!(machine(|machine| machine.nothing_is_left()));
    }
}

#[test]
fn detailed_allocation_errors_are_preserved() {
    start(0);
    let result = load_detailed_reader::<Plain>(|_, _| Err(FileError::Io), 1);
    assert_eq!(result.err(), Some(DetailedLoadError::NoMemory));
    assert!(machine(|machine| machine.nothing_is_left()));
}

#[test]
fn detailed_corrupt_and_short_images_are_invalid() {
    let complete = good();
    let invalid: &[u8] = b"not an ELF";
    for file in [invalid, &complete[..100]] {
        start(usize::MAX);
        let result = load_detailed_reader::<Plain>(
            |offset, output| {
                let Some(rest) = file.get(offset as usize..) else {
                    return Ok(0);
                };
                let count = output.len().min(rest.len());
                output[..count].copy_from_slice(&rest[..count]);
                Ok(count)
            },
            file.len() as u64,
        );
        assert_eq!(result.err(), Some(DetailedLoadError::Invalid));
        assert!(machine(|machine| machine.nothing_is_left()));
    }
}
