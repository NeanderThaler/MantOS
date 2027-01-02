//! Modules which the Pi reads from partition p3 of its SD card at boot, into
//! memory, before programs run. The card also starts Linux and is only read.

use core::fmt::Write;

use mantos_core::block::{BlockDevice, BlockError, Sector, SECTOR_SIZE};
use mantos_core::fat32::Fat32;
use mantos_core::files::{RamEntry, RamEntryKind};
use mantos_core::kernel_sets::{
    self, FileSystemKernelSetFiles, Folder, KernelSetFiles, ModuleManifest, SetError, MAX_MODULES,
};
use mantos_core::modules::MAX_IMAGE;

/// Partition p3, counted from zero.
const PARTITION: usize = 2;
const FOLDERS: [Folder; 2] = [Folder::Current, Folder::Fallback];
/// Entries of the root and of `MantOS`, with the one which is added.
const PLACES: usize = 8;
const EMPTY: RamEntry<'static> = RamEntry::file("", &[]);
/// Sectors which are read between two looks at the time.
const PART: usize = 64;

/// Memory for the modules. It is kept as long as the kernel runs.
pub trait Memory {
    fn allocate(&mut self, length: usize) -> Option<&'static mut [u8]>;
    /// Takes back a block of a folder which was refused.
    fn free(&mut self, block: &'static mut [u8]);
}

/// A card which fails every read once its time is over, however little each
/// read takes.
struct Limited<'a, B, C> {
    device: B,
    clock: &'a mut C,
    started: u32,
    limit: u32,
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

/// The tables of the files which the modules become. Static, as the file system
/// of the kernel borrows them.
pub struct CardFiles {
    manifests: [Option<ModuleManifest>; 2],
    modules: [[RamEntry<'static>; MAX_MODULES]; 2],
    folders: [RamEntry<'static>; 2],
    system: [RamEntry<'static>; PLACES],
    root: [RamEntry<'static>; PLACES],
}

impl CardFiles {
    pub const fn new() -> Self {
        Self {
            manifests: [None; 2],
            modules: [[EMPTY; MAX_MODULES]; 2],
            folders: [EMPTY; 2],
            system: [EMPTY; PLACES],
            root: [EMPTY; PLACES],
        }
    }

    /// Reads the current and the fallback modules and returns the files of
    /// `image` with them in `/MantOS/kernel`. A folder is used whole or not at
    /// all. `None` if neither can be used. Reading ends `limit` ticks of
    /// `clock` after `started`.
    pub fn load<B: BlockDevice, C: FnMut() -> u32>(
        &'static mut self,
        device: B,
        mut clock: C,
        started: u32,
        limit: u32,
        memory: &mut impl Memory,
        image: &[RamEntry<'static>],
        log: &mut impl Write,
    ) -> Option<&'static [RamEntry<'static>]> {
        let Self {
            manifests,
            modules,
            folders,
            system,
            root,
        } = self;
        let device = Limited {
            device,
            clock: &mut clock,
            started,
            limit,
        };
        let Ok(mut fat) = Fat32::mount_partition_at(device, PARTITION) else {
            let _ = writeln!(log, "sd: no FAT32 partition p3 can be read");
            return None;
        };
        let mut files = FileSystemKernelSetFiles(&mut fat);
        let mut count = 0;
        for ((folder, manifest), entries) in
            FOLDERS.into_iter().zip(manifests).zip(modules.iter_mut())
        {
            let name = folder.as_str();
            match read_folder(&mut files, folder, manifest, entries, memory) {
                Ok(loaded) => {
                    let _ = writeln!(log, "sd: {loaded} modules in {name}");
                    folders[count] = RamEntry::directory(name, &entries[..loaded]);
                    count += 1;
                }
                Err(error) => {
                    let _ = writeln!(log, "sd: {name} not used: {error:?}");
                }
            }
        }
        if clock().wrapping_sub(started) >= limit {
            let _ = writeln!(log, "sd: the card is too slow");
        }
        if count == 0 {
            return None;
        }
        let folders: &'static [RamEntry<'static>] = folders;
        add(image, &folders[..count], system, root)
    }
}

/// `root` with the entries of `image`, and `MantOS/kernel` holding `kernel`.
fn add(
    image: &[RamEntry<'static>],
    kernel: &'static [RamEntry<'static>],
    system: &'static mut [RamEntry<'static>; PLACES],
    root: &'static mut [RamEntry<'static>; PLACES],
) -> Option<&'static [RamEntry<'static>]> {
    let at = image.iter().position(|entry| entry.name == "MantOS")?;
    let RamEntryKind::Directory(settings) = image[at].kind else {
        return None;
    };
    let mut count = 0;
    for &entry in settings.iter().filter(|entry| entry.name != "kernel") {
        *system.get_mut(count)? = entry;
        count += 1;
    }
    *system.get_mut(count)? = RamEntry::directory("kernel", kernel);
    root.get_mut(..image.len())?.copy_from_slice(image);
    root[at] = RamEntry::directory("MantOS", &system[..=count]);
    Some(&root[..image.len()])
}

fn read_folder(
    files: &mut impl KernelSetFiles,
    folder: Folder,
    manifest: &'static mut Option<ModuleManifest>,
    entries: &mut [RamEntry<'static>; MAX_MODULES],
    memory: &mut impl Memory,
) -> Result<usize, SetError> {
    let manifest = manifest.insert(kernel_sets::modules_of(files, folder)?);
    let mut blocks: [Option<&'static mut [u8]>; MAX_MODULES] = Default::default();
    let mut result = Ok(());
    for (module, block) in manifest.entries().iter().zip(&mut blocks) {
        let length = module.size as usize;
        result = if length > MAX_IMAGE {
            Err(SetError::SizeMismatch)
        } else if let Some(memory) = memory.allocate(length) {
            kernel_sets::read_module(files, folder, module, block.insert(memory))
        } else {
            Err(SetError::BufferTooSmall)
        };
        if result.is_err() {
            break;
        }
    }
    if let Err(error) = result {
        // The last one first, which is what the memory can take back.
        for block in blocks.into_iter().rev().flatten() {
            memory.free(block);
        }
        return Err(error);
    }
    let mut count = 0;
    for (module, block) in manifest.entries().iter().zip(blocks) {
        if let Some(block) = block {
            entries[count] = RamEntry::file(module.name(), block);
            count += 1;
        }
    }
    Ok(count)
}

/// The card of the Pi, and its memory.
#[cfg(target_arch = "arm")]
pub mod pi {
    use core::fmt::Write;
    use core::ptr::{addr_of_mut, write_volatile};

    use mantos_core::block::{BlockDevice, BlockError, Sector};
    use mantos_core::files::{RamEntry, RamFileSystem};

    use super::{CardFiles, Memory};
    use crate::{
        board, console, memory,
        mmio::Mmio,
        native_card::{self, native_log_feed_watchdog},
        process,
        sdhost::{SdHost, SAFE_HZ},
    };

    /// For finding the card and reading from it. With the 2 s at most of finding
    /// it and the boot before, this stays below the 12 s of the watchdog.
    const LIMIT_US: u32 = 4_000_000;

    static mut FILES: CardFiles = CardFiles::new();

    pub struct Card {
        host: SdHost<Mmio>,
        started: u32,
    }

    /// Finds the card. `None` leaves the system without its modules.
    ///
    /// # Safety
    /// As for [`native_card::initialize`].
    pub unsafe fn find(dtb: usize) -> Option<Card> {
        let started = board::now();
        let core_hz = native_card::core_clock();
        let found = native_card::initialize(dtb, memory::MEMORY_START as u64);
        let card = match found {
            Ok((mut host, card)) => host.set_clock(core_hz, SAFE_HZ).ok().map(|()| {
                // A card which refuses is read slowly; `mount` tells why.
                let _ = host.use_fast_reads(card.rca, core_hz);
                Card { host, started }
            }),
            Err(_) => None,
        };
        if card.is_none() {
            console::write(b"sd: no card\n");
        }
        board::drain();
        card
    }

    /// The host stays with us, so that it can be asked afterwards.
    struct Borrowed<'a>(&'a mut SdHost<Mmio>);

    impl BlockDevice for Borrowed<'_> {
        fn sector_count(&self) -> u64 {
            self.0.sector_count()
        }

        fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
            self.0.read_sector_data(lba, buffer)
        }

        fn read_sectors(&mut self, lba: u64, buffer: &mut [u8]) -> Result<(), BlockError> {
            self.0.read_sectors(lba, buffer)
        }
    }

    struct Pages;

    impl Memory for Pages {
        fn allocate(&mut self, length: usize) -> Option<&'static mut [u8]> {
            let block = memory::allocate_file(length)?;
            // SAFETY: The block is this long and belongs to nobody else.
            unsafe {
                block.write_bytes(0, length);
                Some(core::slice::from_raw_parts_mut(block, length))
            }
        }

        fn free(&mut self, block: &'static mut [u8]) {
            memory::free_file(block.as_mut_ptr(), block.len());
        }
    }

    /// Adds the modules of the card to the files of `image`.
    ///
    /// # Safety
    /// Call once at boot, after [`memory::initialize`] and before the first
    /// program starts.
    pub unsafe fn mount(card: Option<Card>, image: &'static [RamEntry<'static>]) {
        if let Some(Card { mut host, started }) = card {
            board::drain();
            let files = (*addr_of_mut!(FILES)).load(
                Borrowed(&mut host),
                board::now,
                started,
                LIMIT_US,
                &mut Pages,
                image,
                &mut console::Console,
            );
            if let Some(error) = host.fallback() {
                let _ = writeln!(console::Console, "sd: read slowly after {error:?}");
            }
            // One data line again, as before MantOS used the card.
            host.use_safe_reads();
            board::drain();
            if let Some(root) = files {
                process::mount(RamFileSystem::new(root));
            }
        }
        // The card stage is over, once: the rest of the boot gets its full time.
        native_log_feed_watchdog();
        write_volatile(addr_of_mut!(native_card::NATIVE_LOG_LAST_FEED), board::now());
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use crate::boot_selection::tests::fat32_p3_image_with_named_folders;
    use mantos_core::files::RamFileSystem;
    use std::boxed::Box;
    use std::string::String;

    static IMAGE: [RamEntry; 2] = [
        RamEntry::file("hello.txt", b"Hello\n"),
        RamEntry::directory("MantOS", &[RamEntry::directory("conf", &[])]),
    ];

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

    fn load<B: BlockDevice>(
        device: B,
        memory: &mut Heap,
        clock: impl FnMut() -> u32,
    ) -> (Option<RamFileSystem<'static>>, String) {
        let mut log = String::new();
        let root = Box::leak(Box::new(CardFiles::new()))
            .load(device, clock, 0, 1000, memory, &IMAGE, &mut log);
        (root.map(RamFileSystem::new), log)
    }

    fn heap(left: usize) -> Heap {
        Heap { left, freed: 0 }
    }

    /// The memory of the kernel for files, over a buffer of the host.
    struct Reserved {
        base: *mut u8,
        arena: crate::memory::Arena,
    }

    impl Memory for Reserved {
        fn allocate(&mut self, length: usize) -> Option<&'static mut [u8]> {
            let at = self.arena.take(length)?;
            // SAFETY: Inside the leaked buffer, and given out once.
            Some(unsafe { core::slice::from_raw_parts_mut(self.base.add(at), length) })
        }

        fn free(&mut self, block: &'static mut [u8]) {
            let at = block.as_ptr() as usize - self.base as usize;
            self.arena.give_back(at, block.len());
        }
    }

    /// A folder with one module.
    struct OneModule {
        manifest: std::vec::Vec<u8>,
        module: std::vec::Vec<u8>,
    }

    impl KernelSetFiles for OneModule {
        fn list(&mut self, _: &str, _: &mut dyn FnMut(&[u8], bool)) -> Result<bool, SetError> {
            Ok(true)
        }

        fn is_directory(&mut self, _: &str) -> Result<bool, SetError> {
            Ok(true)
        }

        fn read_range(
            &mut self,
            path: &str,
            offset: u64,
            output: &mut [u8],
        ) -> Result<usize, SetError> {
            let file = if path.ends_with("modules.yml") {
                &self.manifest
            } else {
                &self.module
            };
            let start = file.len().min(offset as usize);
            let length = output.len().min(file.len() - start);
            output[..length].copy_from_slice(&file[start..start + length]);
            Ok(length)
        }
    }

    #[test]
    fn a_module_larger_than_any_block_of_the_allocator_is_read() {
        const LENGTH: usize = 100_000;
        // The largest block of the allocator.
        assert!(LENGTH > 4096 << (mantos_core::blocks::ORDERS - 1));
        let module = std::vec![7; LENGTH];
        let mut hash = mantos_core::sha256::Sha256::new();
        hash.update(&module);
        let digest: String = hash
            .finish()
            .iter()
            .map(|byte| std::format!("{byte:02x}"))
            .collect();
        let manifest = std::format!(
            "version: v1\nmodules:\n  big:\n    size: {LENGTH}\n    sha256: {digest}\n"
        );
        let mut files = OneModule {
            manifest: manifest.into_bytes(),
            module,
        };
        let buffer = Box::leak(std::vec![0u8; 1024 * 1024].into_boxed_slice());
        let mut memory = Reserved {
            base: buffer.as_mut_ptr(),
            arena: crate::memory::Arena::new(0, buffer.len()),
        };
        let manifest = Box::leak(Box::new(None));
        let mut entries = [EMPTY; MAX_MODULES];
        let count = read_folder(
            &mut files,
            Folder::Current,
            manifest,
            &mut entries,
            &mut memory,
        );
        assert_eq!(count, Ok(1));
    }

    #[test]
    fn both_folders_appear_beside_the_files_of_the_image() {
        let (files, log) = load(fat32_p3_image_with_named_folders(), &mut heap(8), || 0);
        let files = files.unwrap();
        for path in ["/MantOS/kernel/current/a-module", "/MantOS/kernel/fallback/a-module"] {
            assert_eq!(files.open(path), Ok(&b"abc"[..]), "{log}");
        }
        assert_eq!(files.open("hello.txt"), Ok(&b"Hello\n"[..]));
        assert!(files.list_entries("/MantOS/conf").is_ok());
    }

    #[test]
    fn a_folder_without_memory_is_left_out_and_the_other_is_used() {
        let mut memory = heap(1);
        let (files, log) = load(fat32_p3_image_with_named_folders(), &mut memory, || 0);
        let files = files.unwrap();
        assert!(files.open("/MantOS/kernel/current/a-module").is_ok());
        assert!(files.open("/MantOS/kernel/fallback/a-module").is_err());
        assert!(log.contains("fallback not used: BufferTooSmall"), "{log}");
    }

    #[test]
    fn a_blank_card_or_a_card_too_slow_gives_nothing() {
        let (files, log) = load(Blank, &mut heap(8), || 0);
        assert!(files.is_none() && log.contains("no FAT32"), "{log}");

        // Every read takes 300 of the 1000 ticks.
        let mut now = 0;
        let (files, _) = load(fat32_p3_image_with_named_folders(), &mut heap(8), move || {
            now += 300;
            now
        });
        assert!(files.is_none());
    }

    struct Blank;

    impl BlockDevice for Blank {
        fn sector_count(&self) -> u64 {
            4096
        }

        fn read_sector_data(&mut self, _: u64, buffer: &mut Sector) -> Result<(), BlockError> {
            buffer.fill(0);
            Ok(())
        }
    }
}
