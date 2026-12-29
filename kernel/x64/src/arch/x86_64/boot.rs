use mantos_core::boot::{self, Checkpoint, Initialization, InitStage};
use mantos_core::{MemoryError, MemoryRange};

use crate::drivers::{framebuffer, keyboard, mouse, timer};
use crate::process::allocator::{self, MemoryRegion};

pub struct Platform {
    network_ready: bool,
}

impl Platform {
    pub fn new() -> Self {
        Self { network_ready: false }
    }

    fn interrupts(&mut self) {
        // The IDT's double-fault gate uses a stack from the TSS.
        crate::arch::x86_64::user::init();
        crate::arch::x86_64::idt::init();
        timer::init();
        keyboard::init();
        let mouse_ready = mouse::init();
        crate::arch::x86_64::idt::set_mouse_irq_enabled(mouse_ready);
        framebuffer::prepare();
        crate::drivers::vga::write_str(if mouse_ready {
            "mouse: PS/2 found\n"
        } else {
            "mouse: none (USB mice are not supported)\n"
        });
    }

    fn device_transfer(&mut self) {
        self.network_ready = crate::net::init();
        if self.network_ready {
            // E1000 discovers its IRQ line during initialization, after the IDT
            // has been installed by the interrupt stage.
            crate::arch::x86_64::idt::configure_network_irq();
        }
    }
}

/// Validate E820 arithmetic and coverage, then build the shared initialization
/// sequence for the already checked E1000 DMA window.
pub fn validate(checkpoint: Checkpoint) -> Result<Initialization, boot::BootError> {
    let entries = allocator::memory_map().ok_or(boot::BootError::InvalidMap)?;
    validate_entries(entries, checkpoint)
}

fn validate_entries(
    entries: &[MemoryRegion],
    checkpoint: Checkpoint,
) -> Result<Initialization, boot::BootError> {
    if entries.is_empty() || entries.len() > allocator::MAX_MEMORY_MAP_ENTRIES {
        return Err(boot::BootError::InvalidMap);
    }

    let window = checkpoint.window;
    let mut usable_bytes = 0u64;
    let mut reserved_bytes = 0u64;
    for entry in entries {
        if entry.length == 0 {
            continue;
        }
        let range = MemoryRange::from_start_len(entry.base, entry.length)?;
        let total = if entry.kind == 1 {
            &mut usable_bytes
        } else {
            &mut reserved_bytes
        };
        *total = total
            .checked_add(range.len())
            .ok_or(boot::BootError::Memory(MemoryError::Overflow))?;
        if entry.kind != 1 && range.overlaps(window) {
            return Err(boot::BootError::ReservedWindow);
        }
    }

    if !covers_window(entries, window)? {
        return Err(boot::BootError::NoUsableWindow);
    }
    // The window has already been proven disjoint from every reservation.
    // BootInfo therefore needs only this interval, not overlapping E820 classes.
    Initialization::from_ranges(&[window], &[], window)
}

fn covers_window(entries: &[MemoryRegion], window: MemoryRange) -> Result<bool, boot::BootError> {
    let mut cursor = window.start();
    loop {
        let mut next_end = None;
        for entry in entries {
            if entry.kind != 1 || entry.length == 0 {
                continue;
            }
            let range = MemoryRange::from_start_len(entry.base, entry.length)?;
            if entry.base <= cursor && range.end() >= cursor {
                let end = range.end();
                next_end = Some(next_end.map_or(end, |current: u64| current.max(end)));
            }
        }
        let Some(end) = next_end else {
            return Ok(false);
        };
        if end >= window.end() {
            return Ok(true);
        }
        cursor = end
            .checked_add(1)
            .ok_or(boot::BootError::Memory(MemoryError::Overflow))?;
    }
}

/// Run platform callbacks in the shared order. The final callback is the only
/// network device-transfer stage.
pub fn initialize(
    initialization: Initialization,
) -> Result<bool, boot::InitializationError<()>> {
    let mut platform = Platform::new();
    initialization
        .run(|stage, _| {
            match stage {
                InitStage::Memory => {
                    if crate::process::physical::init() {
                        Ok(())
                    } else {
                        Err(())
                    }
                }
                InitStage::Dma => Ok(()),
                InitStage::Interrupts => {
                    platform.interrupts();
                    Ok(())
                }
                // The PC has no independent watchdog to arm.
                InitStage::Watchdog => Ok(()),
                InitStage::DeviceTransfer => {
                    platform.device_transfer();
                    Ok(())
                }
            }
        })
        .map(|_| platform.network_ready)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkpoint(start: u64, end: u64) -> Checkpoint {
        Checkpoint {
            window: MemoryRange::new(start, end).unwrap(),
            usable_bytes: end - start + 1,
        }
    }

    #[test]
    fn accepts_covered_window_and_ignores_unrelated_reservations() {
        let entries = [
            MemoryRegion::new(0, 0x1000, 1),
            MemoryRegion::new(0x2000, 0x100, 2),
        ];
        assert!(validate_entries(&entries, checkpoint(0x100, 0x1ff)).is_ok());
    }

    #[test]
    fn ignores_empty_firmware_entries() {
        let entries = [
            MemoryRegion::new(0, 0, 2),
            MemoryRegion::new(0, 0x1000, 1),
            MemoryRegion::new(0x2000, 0, 1),
        ];
        assert!(validate_entries(&entries, checkpoint(0x100, 0x1ff)).is_ok());
    }

    #[test]
    fn rejects_missing_ram_and_uncovered_windows() {
        assert!(validate_entries(&[], checkpoint(0x100, 0x1ff)).is_err());
        let entries = [MemoryRegion::new(0, 0x100, 1)];
        assert_eq!(
            validate_entries(&entries, checkpoint(0x200, 0x2ff)),
            Err(boot::BootError::NoUsableWindow)
        );
    }

    #[test]
    fn accepts_adjacent_ram_and_the_upper_address_boundary() {
        let adjacent = [
            MemoryRegion::new(0, 0x100, 1),
            MemoryRegion::new(0x100, 0x100, 1),
        ];
        assert!(validate_entries(&adjacent, checkpoint(0x80, 0x1ff)).is_ok());

        let last = [MemoryRegion::new(u64::MAX - 0xff, 0x100, 1)];
        assert!(validate_entries(
            &last,
            checkpoint(u64::MAX - 0xff, u64::MAX)
        )
        .is_ok());
    }

    #[test]
    fn memory_initialization_failure_stops_the_boot_sequence() {
        let window = MemoryRange::new(0x100, 0x1ff).unwrap();
        let initialization = Initialization::from_ranges(&[window], &[], window).unwrap();
        assert!(matches!(
            initialize(initialization),
            Err(boot::InitializationError::Stage {
                stage: InitStage::Memory,
                ..
            })
        ));
    }

    #[test]
    fn rejects_overflow_and_dma_reservation_overlap() {
        let overflow = [MemoryRegion::new(u64::MAX - 1, 4, 1)];
        assert!(validate_entries(&overflow, checkpoint(0x100, 0x1ff)).is_err());

        let reserved = [
            MemoryRegion::new(0, 0x1000, 1),
            MemoryRegion::new(0x200, 0x100, 2),
        ];
        assert_eq!(
            validate_entries(&reserved, checkpoint(0x200, 0x2ff)),
            Err(boot::BootError::ReservedWindow)
        );
    }
}
