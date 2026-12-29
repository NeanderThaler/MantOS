//! Where the page tables at fixed addresses are.
//!
//! The pre-kernel builds them before it enters long mode, and the reload of the
//! kernel builds them again. Rust code takes the addresses from here. The
//! assembly and C++ sources name them for themselves; a test of this module fails
//! if one of them differs.

/// The top table of the kernel, in CR3 while no program has its own tables.
pub const KERNEL_PML4: u64 = 0x70000;
/// The table below the PML4; its first entry leads to [`KERNEL_PD`].
// Rust only compares these two; the assembly and boot code use them.
#[allow(dead_code)]
pub const KERNEL_PDPT: u64 = 0x71000;
/// The page directory of the first GiB, where drivers add their mappings.
pub const KERNEL_PD: u64 = 0x72000;
/// The 32 page tables of the first 64 MiB, one after the other.
#[allow(dead_code)]
pub const BOOT_PAGE_TABLES: u64 = 0x73000;
/// The page table of the registers of the network card.
pub const MMIO_PAGE_TABLE: u64 = 0x328000;

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = include_str!("entry.asm");
    const LONG_MODE: &str = include_str!("../../../../../boot/kernelCpp/long_mode.asm");
    const LOADER: &str = include_str!("../../../../../boot/kernelCpp/Loader64.cpp");
    const LINKER: &str = include_str!("../../../../../boot/kernelCpp/linker.ld");
    const ROOT_LOADER: &str = include_str!("../../../../../boot/stage2/root_loader.asm");
    const STAGE2_LAYOUT: &str = include_str!("../../../../../boot/stage2/layout.asm");

    /// The number behind `name` in the line which starts with `name`.
    fn value(source: &str, name: &str) -> Option<u64> {
        let line = source.lines().find_map(|line| line.trim().strip_prefix(name))?;
        let number = line.trim_start_matches([' ', '=']).split([' ', ';', ',', ')']).next()?;
        u64::from_str_radix(number.strip_prefix("0x")?, 16).ok()
    }

    #[test]
    fn assembly_and_boot_code_use_the_same_addresses() {
        for (name, address) in [
            ("%define KERNEL_PML4 ", KERNEL_PML4),
            ("%define KERNEL_PDPT ", KERNEL_PDPT),
            ("%define KERNEL_PD ", KERNEL_PD),
            ("%define BOOT_PAGE_TABLES ", BOOT_PAGE_TABLES),
        ] {
            assert_eq!(value(ENTRY, name), Some(address), "entry.asm: {name}");
        }
        for (name, address) in [
            ("constexpr uint32_t PML4_ADDRESS ", KERNEL_PML4),
            ("constexpr uint32_t PDPT_ADDRESS ", KERNEL_PDPT),
            ("constexpr uint32_t PD_ADDRESS ", KERNEL_PD),
            ("constexpr uint32_t PT_ADDRESS ", BOOT_PAGE_TABLES),
        ] {
            assert_eq!(value(LOADER, name), Some(address), "Loader64.cpp: {name}");
        }
        assert_eq!(value(LONG_MODE, "%define PML4_ADDRESS "), Some(KERNEL_PML4));
        // The pre-kernel and the file that stage 2 loads must end below the tables.
        assert_eq!(value(LINKER, "ASSERT(__bss_end <= "), Some(KERNEL_PML4));
        assert_eq!(value(ROOT_LOADER, "%define PAGE_TABLES_START "), Some(KERNEL_PML4));
        assert_eq!(value(STAGE2_LAYOUT, "%define PAGE_TABLES_START "), Some(KERNEL_PML4));
        assert!(LINKER.contains("ASSERT(__bss_start >= 0x10200"));
        assert!(LINKER.contains("ASSERT(__bss_end <= 0x60000"));
        assert!(LINKER.contains("ASSERT(LOADADDR(.text) == 0x10200"));
        assert!(LINKER.contains("KEEP(*(.bios.real))"));
        assert_eq!(value(STAGE2_LAYOUT, "%define KERNEL_IMAGE_END "), Some(0x60000));
    }
}
