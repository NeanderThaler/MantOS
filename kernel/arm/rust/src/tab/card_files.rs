//! The kernel files on the microSD card, for [`kernel_store`](super::kernel_store).
//!
//! They were made there beforehand with their full size. MantOS writes only
//! their sectors, as for the log (see `mantos_core::log_file`): nothing of the
//! file system changes, so that no mistake here can harm other files.

use mantos_core::block::{BlockDevice, SECTOR_SIZE};
use mantos_core::log_file::Runs;

use super::kernel_store::{ReadError, Store};

/// The names in the folder of the card, in the order of [`CardFiles::new`].
pub const NAMES: [&str; 5] = ["state", "a.img", "a.sum", "b.img", "b.sum"];

pub struct CardFiles<'a, D> {
    /// Allows writes to the sectors of `files`.
    device: &'a mut D,
    files: &'a [Runs; 5],
    /// Called for each sector, as an image takes long.
    progress: fn(),
}

impl<'a, D: BlockDevice> CardFiles<'a, D> {
    pub fn new(device: &'a mut D, files: &'a [Runs; 5], progress: fn()) -> Self {
        Self {
            device,
            files,
            progress,
        }
    }

    fn file(&self, name: &str) -> Option<&'a Runs> {
        let index = NAMES.iter().position(|&known| known == name)?;
        Some(&self.files[index])
    }
}

impl<D: BlockDevice> Store for CardFiles<'_, D> {
    fn read(&mut self, name: &str, buffer: &mut [u8]) -> Result<usize, ReadError> {
        let runs = self.file(name).ok_or(ReadError::NotFound)?;
        let size = usize::try_from(runs.sectors())
            .ok()
            .and_then(|sectors| sectors.checked_mul(SECTOR_SIZE))
            .ok_or(ReadError::Invalid)?;
        let length = buffer.len().min(size);
        for (index, part) in buffer[..length].chunks_mut(SECTOR_SIZE).enumerate() {
            let mut sector = [0; SECTOR_SIZE];
            let lba = runs.sector(index as u64).ok_or(ReadError::Io)?;
            self.device
                .read_sector(lba, &mut sector)
                .map_err(|_| ReadError::Io)?;
            part.copy_from_slice(&sector[..part.len()]);
            (self.progress)();
        }
        Ok(length)
    }

    fn write(&mut self, name: &str, data: &[u8]) -> bool {
        let Some(runs) = self.file(name) else {
            return false;
        };
        if data.len() as u64 > runs.sectors() * SECTOR_SIZE as u64 {
            return false;
        }
        for (index, part) in data.chunks(SECTOR_SIZE).enumerate() {
            let mut sector = [0; SECTOR_SIZE];
            sector[..part.len()].copy_from_slice(part);
            let Some(lba) = runs.sector(index as u64) else {
                return false;
            };
            if self.device.write_sector(lba, &sector).is_err() {
                return false;
            }
            (self.progress)();
        }
        self.device.flush().is_ok()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use mantos_core::block::{BlockError, Sector};
    use std::vec::Vec;

    use super::super::kernel_store::{choose, install};
    use super::*;

    struct Ram(Vec<Sector>);

    impl BlockDevice for Ram {
        fn sector_count(&self) -> u64 {
            self.0.len() as u64
        }
        fn read_sector_data(&mut self, lba: u64, buffer: &mut Sector) -> Result<(), BlockError> {
            *buffer = self.0[lba as usize];
            Ok(())
        }
        fn write_sector_data(&mut self, lba: u64, buffer: &Sector) -> Result<(), BlockError> {
            self.0[lba as usize] = *buffer;
            Ok(())
        }
    }

    /// Five files of one or four sectors, with gaps which must stay as they are.
    fn files() -> [Runs; 5] {
        let mut files = [Runs::EMPTY; 5];
        for (index, (first, sectors)) in [(1, 1), (3, 4), (8, 1), (10, 4), (15, 1)]
            .into_iter()
            .enumerate()
        {
            assert!(files[index].add(first, sectors));
        }
        files
    }

    #[test]
    fn writes_only_inside_the_files_and_reads_back() {
        let files = files();
        let mut card = Ram(std::vec![[0xee; SECTOR_SIZE]; 17]);
        for sector in [1, 8, 15] {
            card.0[sector] = [0; SECTOR_SIZE];
        }
        let mut store = CardFiles::new(&mut card, &files, || {});
        let image: Vec<u8> = (0..1500u32).map(|byte| byte as u8).collect();
        let mut stage = std::vec![0; 2048];
        stage[..image.len()].copy_from_slice(&image);
        assert!(install(&mut store, &mut stage, image.len()));
        let mut buffer = std::vec![0; 2048];
        let chosen = choose(&mut store, &mut buffer).map(|chosen| chosen.length);
        assert_eq!(chosen, Some(image.len()));
        assert_eq!(&buffer[..image.len()], &image[..]);
        // Longer than the file.
        assert!(!store.write("a.img", &[0; 4 * SECTOR_SIZE + 1]));
        assert!(!store.write("other", &[0]));
        for gap in [0, 2, 7, 9, 14, 16] {
            assert_eq!(card.0[gap], [0xee; SECTOR_SIZE], "sector {gap}");
        }
    }
}
