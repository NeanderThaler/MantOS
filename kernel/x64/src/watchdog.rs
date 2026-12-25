use mantos_core::watchdog::{
    ClockProgress, FallbackController, FallbackDecision, IndependentWatchdog, WatchdogError,
    WatchdogState,
};

/// Maximum time between progress checkpoints during a PC boot trial.
pub const TRIAL_TIMEOUT_US: u64 = 30_000_000;

/// PC boot-trial checkpoints backed by the shared progress monitor.
pub struct BootProgress<F> {
    inner: ClockProgress<F>,
    #[allow(dead_code)]
    rollback_pending: bool,
}

impl<F: FnMut() -> u64> BootProgress<F> {
    pub fn new(now: F) -> Result<Self, WatchdogError> {
        ClockProgress::new(now, TRIAL_TIMEOUT_US).map(|inner| Self {
            inner,
            rollback_pending: false,
        })
    }

    /// Records a heartbeat at a boot or confirmation checkpoint.
    pub fn heartbeat(&mut self) -> WatchdogState {
        self.inner.heartbeat()
    }

    /// Checks the deadline without changing a running trial into a heartbeat.
    pub fn deadline(&mut self) -> WatchdogState {
        self.inner.check()
    }

    /// Confirms only while the trial is still running before its deadline.
    pub fn confirm(&mut self) -> WatchdogState {
        self.inner.confirm()
    }

    /// Reports one timeout request for the PC timer interrupt.
    /// The caller owns the reset; this method performs no I/O.
    #[allow(dead_code)]
    pub fn take_timeout(&mut self) -> bool {
        if self.rollback_pending {
            return false;
        }
        if self.inner.check() == WatchdogState::Expired {
            self.rollback_pending = true;
            true
        } else {
            false
        }
    }
}

type PcBootProgress = BootProgress<fn() -> u64>;

static mut BOOT_PROGRESS: Option<PcBootProgress> = None;

fn with_boot_progress<T>(operation: impl FnOnce(&mut PcBootProgress) -> T) -> Option<T> {
    let flags = crate::sched::interrupt_save();
    let progress = unsafe { &mut *core::ptr::addr_of_mut!(BOOT_PROGRESS) };
    let result = progress.as_mut().map(operation);
    crate::sched::interrupt_restore(flags);
    result
}

/// Starts the software monitor after `timer::init()` for a candidate kernel.
/// This does not arm a hardware watchdog or select another kernel.
pub fn initialize(trial: bool) -> Result<(), WatchdogError> {
    if !trial {
        return Ok(());
    }
    let progress = BootProgress::new(crate::drivers::timer::clock_us as fn() -> u64)?;
    let flags = crate::sched::interrupt_save();
    unsafe {
        *core::ptr::addr_of_mut!(BOOT_PROGRESS) = Some(progress);
    }
    crate::sched::interrupt_restore(flags);
    Ok(())
}

pub fn heartbeat() -> Option<WatchdogState> {
    with_boot_progress(|progress| progress.heartbeat())
}

pub fn deadline() -> Option<WatchdogState> {
    with_boot_progress(|progress| progress.deadline())
}

pub fn confirm() -> Option<WatchdogState> {
    with_boot_progress(|progress| progress.confirm())
}

/// PC boundary between the shared fallback policy and the existing trial
/// rollback action. No device or reset is constructed here.
#[allow(dead_code)]
pub struct PcFallback<D> {
    controller: FallbackController,
    device: D,
}

#[allow(dead_code)]
impl<D: IndependentWatchdog> PcFallback<D> {
    pub const fn new(trial: bool, device: D) -> Self {
        Self {
            controller: FallbackController::new(trial),
            device,
        }
    }

    /// Records successful trial confirmation at the existing success gate.
    pub fn confirm(&mut self) {
        self.controller.confirm();
    }

    /// Polls only the independent-device boundary. The callback must invoke the
    /// existing kernel_update rollback/restart path exactly once on Rollback.
    pub fn poll(&mut self, rollback: impl FnOnce()) -> FallbackDecision {
        self.controller.poll(&mut self.device, rollback)
    }

    pub fn decision(&self) -> FallbackDecision {
        self.controller.decide()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn pc_checkpoints_heartbeat_expire_and_cannot_confirm_after_expiry() {
        let now = Cell::new(100);
        let mut progress = BootProgress::new(|| now.get()).unwrap();
        now.set(200);
        assert_eq!(progress.heartbeat(), WatchdogState::Running);
        now.set(TRIAL_TIMEOUT_US + 200);
        assert_eq!(progress.deadline(), WatchdogState::Expired);
        assert_eq!(progress.confirm(), WatchdogState::Expired);
    }

    #[test]
    fn pc_confirmation_is_terminal_and_uses_the_deadline() {
        let now = Cell::new(100);
        let mut progress = BootProgress::new(|| now.get()).unwrap();
        now.set(200);
        assert_eq!(progress.confirm(), WatchdogState::Confirmed);
        now.set(TRIAL_TIMEOUT_US + 200);
        assert_eq!(progress.deadline(), WatchdogState::Confirmed);
    }

    #[test]
    fn pc_fallback_adapter_uses_existing_rollback_callback_once() {
        struct MockDevice(bool);
        impl IndependentWatchdog for MockDevice {
            fn timed_out(&mut self) -> bool {
                self.0
            }
        }

        let mut fallback = PcFallback::new(true, MockDevice(true));
        let mut rollbacks = 0;
        assert_eq!(fallback.poll(|| rollbacks += 1), FallbackDecision::Rollback);
        assert_eq!(fallback.poll(|| rollbacks += 1), FallbackDecision::Rollback);
        assert_eq!(rollbacks, 1);

        let mut confirmed = PcFallback::new(true, MockDevice(true));
        confirmed.confirm();
        assert_eq!(confirmed.poll(|| rollbacks += 1), FallbackDecision::None);
        assert_eq!(rollbacks, 1);

        let mut stable = PcFallback::new(false, MockDevice(true));
        assert_eq!(stable.poll(|| rollbacks += 1), FallbackDecision::None);
        assert_eq!(rollbacks, 1);
    }

    #[test]
    fn timer_timeout_is_requested_once_and_confirmation_disarms_it() {
        let now = Cell::new(100);
        let mut progress = BootProgress::new(|| now.get()).unwrap();
        assert!(!progress.take_timeout());
        now.set(TRIAL_TIMEOUT_US + 100);
        assert!(progress.take_timeout());
        assert!(!progress.take_timeout());

        let now = Cell::new(100);
        let mut progress = BootProgress::new(|| now.get()).unwrap();
        now.set(200);
        assert_eq!(progress.confirm(), WatchdogState::Confirmed);
        now.set(TRIAL_TIMEOUT_US + 200);
        assert!(!progress.take_timeout());
    }

    #[test]
    fn uninitialized_and_non_trial_monitors_do_not_confirm() {
        unsafe {
            *core::ptr::addr_of_mut!(BOOT_PROGRESS) = None;
        }
        assert_eq!(deadline(), None);
        assert_eq!(confirm(), None);
        initialize(false).unwrap();
        assert_eq!(deadline(), None);
        assert_eq!(confirm(), None);
    }
}
