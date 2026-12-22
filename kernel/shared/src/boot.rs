use crate::{BootInfo, MemoryError, MemoryRange};

/// A validated, fixed physical window and the firmware's accounted usable bytes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Checkpoint {
    pub window: MemoryRange,
    pub usable_bytes: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BootError {
    Memory(MemoryError),
    InvalidMap,
    NoUsableWindow,
    ReservedWindow,
}

impl From<MemoryError> for BootError {
    fn from(error: MemoryError) -> Self {
        Self::Memory(error)
    }
}

/// The architecture-independent order of startup stages.
///
/// Firmware map discovery and the implementations of the platform stages stay
/// in the platform adapters. In particular, this contract does not parse E820
/// or a device tree, configure interrupts, arm a watchdog, or access a device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InitStage {
    Memory,
    Dma,
    Interrupts,
    Watchdog,
    DeviceTransfer,
}

impl InitStage {
    /// A stable name for diagnostics and cross-platform boot reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Memory => "memory",
            Self::Dma => "dma",
            Self::Interrupts => "interrupts",
            Self::Watchdog => "watchdog",
            Self::DeviceTransfer => "device-transfer",
        }
    }
}

/// The complete startup order. `DeviceTransfer` must remain last.
pub const INIT_STAGES: [InitStage; 5] = [
    InitStage::Memory,
    InitStage::Dma,
    InitStage::Interrupts,
    InitStage::Watchdog,
    InitStage::DeviceTransfer,
];

/// A validation failure or a platform stage failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InitializationError<E> {
    Boot(BootError),
    Stage { stage: InitStage, error: E },
}

/// Validate one fixed window without turning the firmware map into an allocator.
/// A window must be wholly contained in one usable range and disjoint from all
/// reservations. Totals are checked as well as the individual ranges.
pub fn checkpoint(info: &BootInfo, window: MemoryRange) -> Result<Checkpoint, BootError> {
    let window = MemoryRange::new(window.start(), window.end())?;
    let usable_bytes = info.usable_bytes()?;
    let _reserved_bytes = info.reserved_bytes()?;
    if info.reserved().iter().any(|range| range.overlaps(window)) {
        return Err(BootError::ReservedWindow);
    }
    if !info
        .usable()
        .iter()
        .any(|range| range.start() <= window.start() && range.end() >= window.end())
    {
        return Err(BootError::NoUsableWindow);
    }
    Ok(Checkpoint {
        window,
        usable_bytes,
    })
}

/// A startup sequence whose memory and DMA window has already been validated.
///
/// Constructing this value performs all memory checks before any stage callback
/// can run. The callback represents platform work; this type performs no I/O.
#[derive(Debug, Eq, PartialEq)]
pub struct Initialization {
    checkpoint: Checkpoint,
}

impl Initialization {
    pub fn new(info: &BootInfo, window: MemoryRange) -> Result<Self, BootError> {
        Ok(Self {
            checkpoint: checkpoint(info, window)?,
        })
    }

    /// Builds a sequence from firmware-provided ranges without parsing a map.
    /// A reservation in the selected/DMA window is rejected explicitly.
    pub fn from_ranges(
        usable: &[MemoryRange],
        reserved: &[MemoryRange],
        window: MemoryRange,
    ) -> Result<Self, BootError> {
        let window = MemoryRange::new(window.start(), window.end())?;
        if reserved.iter().any(|range| range.overlaps(window)) {
            return Err(BootError::ReservedWindow);
        }
        let info = BootInfo::new(usable, reserved)?;
        Self::new(&info, window)
    }

    pub const fn checkpoint(&self) -> Checkpoint {
        self.checkpoint
    }

    /// Runs platform callbacks in the fixed order in `INIT_STAGES`.
    /// The final callback is the only device-transfer stage. A callback error
    /// stops the sequence, so no later stage (including transfer) is invoked.
    pub fn run<E>(
        self,
        mut on_stage: impl FnMut(InitStage, Checkpoint) -> Result<(), E>,
    ) -> Result<Checkpoint, InitializationError<E>> {
        for stage in INIT_STAGES {
            on_stage(stage, self.checkpoint)
                .map_err(|error| InitializationError::Stage { stage, error })?;
        }
        Ok(self.checkpoint)
    }
}

/// Validate and run a startup sequence with a checked firmware map.
pub fn initialize<E>(
    info: &BootInfo,
    window: MemoryRange,
    on_stage: impl FnMut(InitStage, Checkpoint) -> Result<(), E>,
) -> Result<Checkpoint, InitializationError<E>> {
    Initialization::new(info, window)
        .map_err(InitializationError::Boot)?
        .run(on_stage)
}

/// Validate and run a startup sequence from firmware-provided ranges.
pub fn initialize_ranges<E>(
    usable: &[MemoryRange],
    reserved: &[MemoryRange],
    window: MemoryRange,
    on_stage: impl FnMut(InitStage, Checkpoint) -> Result<(), E>,
) -> Result<Checkpoint, InitializationError<E>> {
    Initialization::from_ranges(usable, reserved, window)
        .map_err(InitializationError::Boot)?
        .run(on_stage)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn range(start: u64, end: u64) -> MemoryRange {
        match MemoryRange::new(start, end) {
            Ok(range) => range,
            Err(_) => panic!("invalid test range"),
        }
    }

    #[test]
    fn accepts_a_fully_populated_window() {
        let usable = [range(0x1000, 0x4fff)];
        let reserved = [range(0x8000, 0x8fff)];
        let info = BootInfo::new(&usable, &reserved).unwrap();
        let window = range(0x2000, 0x2fff);
        let result = checkpoint(&info, window).unwrap();
        assert_eq!(result.window, window);
        assert_eq!(result.usable_bytes, 0x4000);
    }

    #[test]
    fn rejects_missing_coverage_and_reservations() {
        let usable = [range(0x1000, 0x1fff), range(0x3000, 0x3fff)];
        let none = [];
        let info = BootInfo::new(&usable, &none).unwrap();
        assert_eq!(
            checkpoint(&info, range(0x1fff, 0x3000)),
            Err(BootError::NoUsableWindow)
        );

        let usable = [range(0x1000, 0x4fff)];
        let reserved = [range(0x2000, 0x2fff)];
        assert_eq!(BootInfo::new(&usable, &reserved), Err(MemoryError::Overlap));
    }

    #[test]
    fn rejects_malformed_and_overflowing_maps() {
        static NONE: &[MemoryRange] = &[];
        assert_eq!(MemoryRange::new(100, 99), Err(MemoryError::InvalidRange));
        assert_eq!(BootInfo::new(&[], NONE), Err(MemoryError::EmptyUsable));

        let huge = [range(0, u64::MAX - 1), range(u64::MAX, u64::MAX)];
        let info = BootInfo::new(&huge, NONE).unwrap();
        assert_eq!(
            checkpoint(&info, range(0, 0)),
            Err(BootError::Memory(MemoryError::Overflow))
        );
    }

    #[test]
    fn accepts_the_single_byte_address_space_edge() {
        let usable = [range(u64::MAX, u64::MAX)];
        let info = BootInfo::new(&usable, &[]).unwrap();
        assert!(checkpoint(&info, range(u64::MAX, u64::MAX)).is_ok());
    }

    #[test]
    fn initialization_reports_the_same_ordered_stage_names() {
        assert_eq!(
            INIT_STAGES.map(|stage| stage.name()),
            ["memory", "dma", "interrupts", "watchdog", "device-transfer"]
        );

        let usable = [range(0x1000, 0x4fff)];
        let reserved = [range(0x8000, 0x8fff)];
        let info = BootInfo::new(&usable, &reserved).unwrap();
        let mut observed = [InitStage::Memory; 5];
        let mut count = 0;
        let result = initialize(&info, range(0x2000, 0x2fff), |stage, _| {
            observed[count] = stage;
            count += 1;
            Ok::<(), ()>(())
        });
        assert!(result.is_ok());
        assert_eq!(count, 5);
        assert_eq!(observed, INIT_STAGES);
    }

    #[test]
    fn initialization_stops_before_device_transfer_on_stage_failure() {
        let usable = [range(0x1000, 0x4fff)];
        let info = BootInfo::new(&usable, &[]).unwrap();
        let mut observed = [InitStage::Memory; 5];
        let mut count = 0;
        let result = initialize(&info, range(0x2000, 0x2fff), |stage, _| {
            observed[count] = stage;
            count += 1;
            if stage == InitStage::Watchdog {
                Err(())
            } else {
                Ok(())
            }
        });
        assert_eq!(
            result,
            Err(InitializationError::Stage {
                stage: InitStage::Watchdog,
                error: (),
            })
        );
        assert_eq!(count, 4);
        assert_eq!(
            observed[..4],
            [
                InitStage::Memory,
                InitStage::Dma,
                InitStage::Interrupts,
                InitStage::Watchdog,
            ]
        );
        assert_ne!(observed[4], InitStage::DeviceTransfer);
    }

    #[test]
    fn initialization_rejects_missing_ram_and_missing_coverage_before_callbacks() {
        let window = range(0x2000, 0x2fff);
        let mut calls = 0;
        let missing = initialize_ranges(&[], &[], window, |_, _| {
            calls += 1;
            Ok::<(), ()>(())
        });
        assert_eq!(
            missing,
            Err(InitializationError::Boot(BootError::Memory(
                MemoryError::EmptyUsable,
            )))
        );

        let usable = [range(0x1000, 0x1fff)];
        let uncovered = initialize(&BootInfo::new(&usable, &[]).unwrap(), window, |_, _| {
            calls += 1;
            Ok::<(), ()>(())
        });
        assert_eq!(
            uncovered,
            Err(InitializationError::Boot(BootError::NoUsableWindow))
        );
        assert_eq!(calls, 0);
    }

    #[test]
    fn initialization_rejects_overflow_and_reserved_dma_before_callbacks() {
        let huge = [range(0, u64::MAX - 1), range(u64::MAX, u64::MAX)];
        let info = BootInfo::new(&huge, &[]).unwrap();
        let mut calls = 0;
        let overflow = initialize(&info, range(0, 0), |_, _| {
            calls += 1;
            Ok::<(), ()>(())
        });
        assert_eq!(
            overflow,
            Err(InitializationError::Boot(BootError::Memory(
                MemoryError::Overflow,
            )))
        );

        let usable = [range(0x1000, 0x4fff)];
        let reserved = [range(0x2000, 0x2fff)];
        let reserved_window =
            initialize_ranges(&usable, &reserved, range(0x2000, 0x2fff), |_, _| {
                calls += 1;
                Ok::<(), ()>(())
            });
        assert_eq!(
            reserved_window,
            Err(InitializationError::Boot(BootError::ReservedWindow))
        );
        assert_eq!(calls, 0);
    }
}
