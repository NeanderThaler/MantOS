#![allow(dead_code)]

mod drivers {
    pub mod block {
        pub trait BlockDevice {
            fn read_sector(&mut self, lba: u64, buffer: &mut [u8; 512]) -> bool;
            fn write_sector(&mut self, lba: u64, buffer: &[u8; 512]) -> bool;
        }
    }
}

mod fs {
    pub mod lfn {
        include!("../src/fs/lfn.rs");
    }

    pub mod fat32 {
        include!("../src/fs/fat32.rs");
    }
}
