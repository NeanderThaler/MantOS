//! The programs of `/bin`, which the Pi and the tablet read from their card
//! into memory at boot. The kernel holds the name, the size and the SHA-256 of
//! each, so only the files which its build made are used. The card is only read.

use core::fmt::Write;

use mantos_core::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use mantos_core::files::{read_set, FileSystem, RamEntry, SetFile};
use mantos_core::sha256::Sha256;

/// `MAX_PROGRAMS` of `arm_build.py`.
pub const MAX_PROGRAMS: usize = 32;
/// Entries of the root of an image, with `bin`.
const ROOT_ENTRIES: usize = 8;
const EMPTY: RamEntry<'static> = RamEntry::file("", &[]);
/// Sectors which are read between two looks at the time.
const PART: usize = 64;

pub struct Program {
    pub name: &'static str,
    pub size: u32,
    pub sha256: [u8; 32],
}

/// The programs of one build. Their files are in `folder` of the card, which
/// has another name for other programs, so each kernel keeps its own.
pub struct ProgramSet {
    pub folder: &'static str,
    pub programs: &'static [Program],
}

/// Memory for the files of a card. It is kept as long as the kernel runs.
pub trait Memory {
    fn allocate(&mut self, length: usize) -> Option<&'static mut [u8]>;
    /// Takes back a block of a file which was refused.
    fn free(&mut self, block: &'static mut [u8]);
}

/// A card which fails every read once its time is over, however little each
/// read takes. It has no way to write.
pub struct Limited<'a, B, C> {
    pub device: &'a mut B,
    pub clock: C,
    pub started: u32,
    pub limit: u32,
}

impl<B: BlockDevice, C: FnMut() -> u32> BlockDevice for Limited<'_, B, C> {
    fn sector_count(&self) -> u64 {
        self.device.sector_count()
    }

    fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
        if (self.clock)().wrapping_sub(self.started) >= self.limit {
            return Err(BlockError::ReadFailed);
        }
        self.device.read_sector_data(lba, buffer)
    }

    /// Passes runs on, so that the card can send them with one command. The
    /// time is checked between the parts.
    fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
        for (number, part) in buffer.chunks_mut(PART * SECTOR_SIZE).enumerate() {
            if (self.clock)().wrapping_sub(self.started) >= self.limit {
                return Err(BlockError::ReadFailed);
            }
            self.device.read_sectors(lba + (number * PART) as u64, part)?;
        }
        Ok(())
    }
}

/// The tables of the files. Static, as the file system of the kernel borrows
/// them.
pub struct ProgramFiles {
    programs: [RamEntry<'static>; MAX_PROGRAMS],
    root: [RamEntry<'static>; ROOT_ENTRIES],
}

/// What [`ProgramFiles::load`] made.
pub struct Loaded {
    /// The files of the image, and `bin`.
    pub root: &'static [RamEntry<'static>],
    /// Whether every program of the set is in `bin`.
    pub complete: bool,
}

impl ProgramFiles {
    pub const fn new() -> Self {
        Self {
            programs: [EMPTY; MAX_PROGRAMS],
            root: [EMPTY; ROOT_ENTRIES],
        }
    }

    /// Reads the programs of `set` from `files`, whose root is the card. A file
    /// which is missing or not the one of the build is left out. `beat` is
    /// called after each part which was read, and no further file is started
    /// once `late` says so. `None` if `image` has too many entries.
    #[allow(clippy::too_many_arguments)]
    pub fn load(
        &'static mut self,
        set: &ProgramSet,
        files: &mut dyn FileSystem,
        memory: &mut impl Memory,
        image: &[RamEntry<'static>],
        beat: &mut dyn FnMut(),
        late: &mut dyn FnMut() -> bool,
        log: &mut dyn Write,
    ) -> Option<Loaded> {
        let Self { programs, root } = self;
        let mut count = 0;
        for program in set.programs.iter().take(MAX_PROGRAMS) {
            if late() {
                let _ = writeln!(log, "programs: the card is too slow, the rest is left out");
                break;
            }
            match read_program(set.folder, program, files, memory, beat) {
                Ok(data) => {
                    programs[count] = RamEntry::file(program.name, data);
                    count += 1;
                }
                Err(reason) => {
                    let _ = writeln!(log, "programs: {} not used: {reason}", program.name);
                }
            }
        }
        let _ = writeln!(
            log,
            "programs: {count} of {} read from {}",
            set.programs.len(),
            set.folder
        );
        let complete = count == set.programs.len();
        if !complete {
            let _ = writeln!(log, "programs: copy the folder of this build onto the card");
        }
        let programs: &'static [RamEntry<'static>] = programs;
        root.get_mut(..image.len())?.copy_from_slice(image);
        *root.get_mut(image.len())? = RamEntry::directory("bin", &programs[..count]);
        Some(Loaded {
            root: &root[..=image.len()],
            complete,
        })
    }
}

fn read_program(
    folder: &str,
    program: &Program,
    files: &mut dyn FileSystem,
    memory: &mut impl Memory,
    beat: &mut dyn FnMut(),
) -> Result<&'static [u8], &'static str> {
    let size = program.size as usize;
    let block = memory.allocate(size).ok_or("no memory")?;
    let mut wanted = [SetFile {
        name: program.name,
        buffer: &mut *block,
        length: 0,
    }];
    let mut reason = "it is empty";
    let found = read_set(files, &[folder], &mut wanted, beat, &mut |_, _, error| {
        if let Some(error) = error {
            reason = text_of(error);
        }
    });
    let length = wanted[0].length;
    let result = match found {
        None => Err(reason),
        Some(_) if length != size => Err("its size is wrong"),
        Some(_) => {
            let mut hash = Sha256::new();
            hash.update(block);
            if hash.finish() == program.sha256 {
                Ok(())
            } else {
                Err("its SHA-256 is wrong")
            }
        }
    };
    match result {
        Ok(()) => Ok(block),
        Err(reason) => {
            memory.free(block);
            Err(reason)
        }
    }
}

fn text_of(error: mantos_core::files::FileError) -> &'static str {
    use mantos_core::files::FileError;
    match error {
        FileError::NotFound => "the file is not there",
        FileError::BufferTooSmall => "its size is wrong",
        FileError::Io => "the card cannot be read",
        _ => "the file or its folder is damaged",
    }
}

/// The memory for the files of a card, see [`crate::memory::FILE_BYTES`].
#[cfg(target_arch = "arm")]
pub struct FileMemory;

#[cfg(target_arch = "arm")]
impl Memory for FileMemory {
    fn allocate(&mut self, length: usize) -> Option<&'static mut [u8]> {
        let block = crate::memory::allocate_file(length)?;
        // SAFETY: The block is this long and belongs to nobody else.
        unsafe {
            block.write_bytes(0, length);
            Some(core::slice::from_raw_parts_mut(block, length))
        }
    }

    fn free(&mut self, block: &'static mut [u8]) {
        crate::memory::free_file(block.as_mut_ptr(), block.len());
    }
}

/// The card of the Pi. Its programs, and with `sd-modules` its modules, are in
/// partition p3.
#[cfg(all(target_arch = "arm", feature = "sd-read", not(feature = "tab")))]
pub mod pi {
    use core::fmt::Write;
    use core::ptr::{addr_of_mut, write_volatile};

    use mantos_core::fat32::Fat32;
    use mantos_core::files::{RamEntry, RamFileSystem};
    use mantos_core::read_only::ReadOnly;

    use super::{FileMemory, Limited, ProgramFiles, ProgramSet};
    use crate::{
        board, console, memory,
        mmio::Mmio,
        native_card::{self, native_log_feed_watchdog},
        process,
        sdhost::{SdHost, SAFE_HZ},
    };

    /// Partition p3, counted from zero.
    pub const PARTITION: usize = 2;
    /// For finding the card and reading the programs. The watchdog is refreshed
    /// only while parts of files arrive, and never past this deadline.
    const LIMIT_US: u32 = 30_000_000;

    static mut PROGRAMS: ProgramFiles = ProgramFiles::new();

    pub struct Card {
        host: SdHost<Mmio>,
        started: u32,
    }

    /// Finds the card. `None` leaves the system without its programs.
    ///
    /// # Safety
    /// As for [`native_card::initialize`].
    pub unsafe fn find(dtb: usize) -> Option<Card> {
        let started = board::now();
        let core_hz = native_card::core_clock();
        let card = match native_card::initialize(dtb, memory::MEMORY_START as u64) {
            Ok((mut host, card)) => host.set_clock(core_hz, SAFE_HZ).ok().map(|()| {
                // A card which refuses is read slowly; `mount` tells why.
                let _ = host.use_fast_reads(card.rca, core_hz);
                Card { host, started }
            }),
            Err(_) => None,
        };
        if card.is_none() {
            console::write(b"sd: no card, so no programs\n");
        }
        board::drain();
        card
    }

    unsafe fn feed() {
        native_log_feed_watchdog();
        write_volatile(
            addr_of_mut!(native_card::NATIVE_LOG_LAST_FEED),
            board::now(),
        );
    }

    /// Sets the files of the system: those of `image`, and what the card has.
    ///
    /// # Safety
    /// Call once at boot, after [`memory::initialize`] and before the first
    /// program starts.
    pub unsafe fn mount(card: Option<Card>, set: &ProgramSet, image: &'static [RamEntry<'static>]) {
        let mut root = image;
        if let Some(Card { mut host, started }) = card {
            board::drain();
            let device = Limited {
                device: &mut host,
                clock: board::now,
                started,
                limit: LIMIT_US,
            };
            match Fat32::mount_partition_at(device, PARTITION) {
                Ok(volume) => {
                    let loaded = (*addr_of_mut!(PROGRAMS)).load(
                        set,
                        &mut ReadOnly(volume),
                        &mut FileMemory,
                        image,
                        // SAFETY: A part of a file has just been read.
                        &mut || unsafe { feed() },
                        &mut || board::now().wrapping_sub(started) >= LIMIT_US,
                        &mut console::Console,
                    );
                    if let Some(loaded) = loaded {
                        root = loaded.root;
                    }
                }
                Err(_) => console::write(b"sd: no FAT32 partition p3 can be read\n"),
            }
            #[cfg(feature = "sd-modules")]
            {
                root = crate::card_modules::add_from(&mut host, root);
            }
            if let Some(error) = host.fallback() {
                let _ = writeln!(console::Console, "sd: read slowly after {error:?}");
            }
            // One data line again, as before MantOS used the card.
            host.use_safe_reads();
            board::drain();
        }
        process::mount(RamFileSystem::new(root));
        // The card stage is over, once: the rest of the boot gets its full time.
        feed();
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use mantos_core::files::RamFileSystem;
    use std::boxed::Box;
    use std::string::String;

    // SHA-256 of "abc".
    const ABC: [u8; 32] = [
        0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae, 0x22,
        0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00,
        0x15, 0xad,
    ];
    const fn program(name: &'static str) -> Program {
        Program {
            name,
            size: 3,
            sha256: ABC,
        }
    }
    static SET: ProgramSet = ProgramSet {
        folder: "set",
        programs: &[program("msh"), program("top")],
    };
    static IMAGE: [RamEntry; 1] = [RamEntry::file("hello.txt", b"Hello\n")];

    #[derive(Default)]
    struct Heap {
        left: usize,
        freed: usize,
    }

    impl Memory for Heap {
        fn allocate(&mut self, length: usize) -> Option<&'static mut [u8]> {
            self.left = self.left.checked_sub(1)?;
            Some(Box::leak(std::vec![0; length].into_boxed_slice()))
        }

        fn free(&mut self, _: &'static mut [u8]) {
            self.freed += 1;
        }
    }

    struct Run {
        files: RamFileSystem<'static>,
        complete: bool,
        log: String,
        memory: Heap,
    }

    fn load(card: &[RamEntry], left: usize, mut late: impl FnMut() -> bool) -> Run {
        let folder = [RamEntry::directory("set", card)];
        let mut log = String::new();
        let mut memory = Heap { left, freed: 0 };
        let loaded = Box::leak(Box::new(ProgramFiles::new()))
            .load(
                &SET,
                &mut RamFileSystem::new(&folder),
                &mut memory,
                &IMAGE,
                &mut || {},
                &mut late,
                &mut log,
            )
            .unwrap();
        Run {
            files: RamFileSystem::new(loaded.root),
            complete: loaded.complete,
            log,
            memory,
        }
    }

    #[test]
    fn programs_appear_in_bin_beside_the_files_of_the_image() {
        let card = [RamEntry::file("msh", b"abc"), RamEntry::file("top", b"abc")];
        let run = load(&card, 8, || false);
        assert!(run.complete, "{}", run.log);
        assert_eq!(run.files.open("/bin/msh"), Ok(&b"abc"[..]));
        assert_eq!(run.files.open("/bin/top"), Ok(&b"abc"[..]));
        assert_eq!(run.files.open("hello.txt"), Ok(&b"Hello\n"[..]));
    }

    #[test]
    fn a_missing_or_damaged_file_leaves_out_only_that_program() {
        for (damaged, reason) in [
            (None, "not there"),
            (Some(&b"abd"[..]), "SHA-256"),
            (Some(&b"ab"[..]), "size"),
            (Some(&b"abcd"[..]), "size"),
            (Some(&b""[..]), "empty"),
        ] {
            let mut card = std::vec![RamEntry::file("top", b"abc")];
            card.extend(damaged.map(|data| RamEntry::file("msh", data)));
            let run = load(&card, 8, || false);
            assert!(!run.complete);
            assert!(run.files.open("/bin/msh").is_err());
            assert!(run.files.open("/bin/top").is_ok());
            assert!(run.log.contains(reason), "{reason}: {}", run.log);
            assert_eq!(run.memory.freed, 1);
        }
    }

    #[test]
    fn no_memory_and_no_time_stop_cleanly() {
        let card = [RamEntry::file("msh", b"abc"), RamEntry::file("top", b"abc")];
        let run = load(&card, 1, || false);
        assert!(
            !run.complete && run.log.contains("top not used: no memory"),
            "{}",
            run.log
        );
        assert!(run.files.open("/bin/msh").is_ok());

        let mut asked = 0;
        let run = load(&card, 8, move || {
            asked += 1;
            asked > 1
        });
        assert!(!run.complete && run.log.contains("too slow"), "{}", run.log);
        assert!(run.files.open("/bin/msh").is_ok());
        assert!(run.files.open("/bin/top").is_err());
    }

    #[test]
    fn a_program_larger_than_any_block_of_the_allocator_is_read() {
        const LENGTH: usize = 100_000;
        // The largest block of the allocator.
        assert!(LENGTH > 4096 << (mantos_core::blocks::ORDERS - 1));
        let data = std::vec![7; LENGTH];
        let mut hash = Sha256::new();
        hash.update(&data);
        let programs = std::vec![Program {
            name: "msh",
            size: LENGTH as u32,
            sha256: hash.finish(),
        }];
        let set = ProgramSet {
            folder: "set",
            programs: programs.leak(),
        };
        let card = [RamEntry::file("msh", data.leak())];
        let folder = [RamEntry::directory("set", &card)];
        let loaded = Box::leak(Box::new(ProgramFiles::new()))
            .load(
                &set,
                &mut RamFileSystem::new(&folder),
                &mut Heap { left: 1, freed: 0 },
                &[],
                &mut || {},
                &mut || false,
                &mut String::new(),
            )
            .unwrap();
        assert!(loaded.complete);
    }

    struct Zeros;

    impl BlockDevice for Zeros {
        fn sector_count(&self) -> u64 {
            8
        }

        fn read_sector_data(&mut self, _: u64, buffer: &mut Sector) -> Result<(), BlockError> {
            buffer.fill(0);
            Ok(())
        }
    }

    #[test]
    fn the_card_cannot_be_read_past_its_deadline() {
        let mut now = 0;
        let mut card = Limited {
            device: &mut Zeros,
            clock: move || {
                now += 400;
                now
            },
            started: 0,
            limit: 1000,
        };
        let mut sector = [0; 512];
        assert!(card.read_sector(0, &mut sector).is_ok());
        assert!(card.read_sector(1, &mut sector).is_ok());
        assert_eq!(
            card.read_sector(2, &mut sector),
            Err(BlockError::ReadFailed)
        );
        assert_eq!(
            card.write_sector(0, &sector),
            Err(BlockError::WriteUnsupported)
        );
    }
}
