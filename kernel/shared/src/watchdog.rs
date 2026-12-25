/// The state of a boot trial's progress monitor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WatchdogState {
    Running,
    Expired,
    Confirmed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WatchdogError {
    TimeoutTooLarge,
}

/// The action requested by an independent watchdog controller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FallbackDecision {
    None,
    Rollback,
}

/// The small boundary between fallback policy and a future device driver.
/// Implementations must report only independent-device timeouts.
pub trait IndependentWatchdog {
    fn timed_out(&mut self) -> bool;
}

/// Device-independent policy for an independent watchdog.
///
/// Only a device timeout can request a rollback. Confirmation is terminal and
/// disarms the controller, so a later timeout cannot undo it. A timeout request
/// is one-shot and cannot be cancelled by a later confirmation. The software
/// progress monitor is deliberately not an input to this policy: without an
/// independent device it has no reset/fallback action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FallbackController {
    trial: bool,
    confirmed: bool,
    rollback_pending: bool,
}

impl FallbackController {
    pub const fn new(trial: bool) -> Self {
        Self {
            trial,
            confirmed: false,
            rollback_pending: false,
        }
    }

    /// Records successful confirmation and disarms future fallback decisions.
    pub fn confirm(&mut self) {
        if self.trial && !self.rollback_pending {
            self.confirmed = true;
        }
    }

    /// Polls the device boundary and invokes the supplied existing rollback
    /// action once when an unconfirmed trial times out. This performs no I/O
    /// itself; the callback is the platform adapter's only action boundary.
    pub fn poll<D: IndependentWatchdog>(
        &mut self,
        device: &mut D,
        rollback: impl FnOnce(),
    ) -> FallbackDecision {
        if self.trial && !self.confirmed && !self.rollback_pending && device.timed_out() {
            self.rollback_pending = true;
            rollback();
        }
        self.decide()
    }

    /// Reports the pending decision without performing I/O or resetting.
    pub fn decide(&self) -> FallbackDecision {
        if self.rollback_pending {
            FallbackDecision::Rollback
        } else {
            FallbackDecision::None
        }
    }
}

/// Hardware-independent progress tracking for a boot trial.
///
/// This type performs no I/O, locking, reset, or kernel selection. A platform
/// adapter supplies ordered, wrapping clock samples and serializes calls.
/// As with `time::Clock`, adjacent samples must be less than half a counter
/// range apart so wrapping and stale samples are unambiguous. `progress`
/// records a heartbeat without moving it backwards, `check` reports a deadline,
/// and `confirm` disarms a running trial only if its deadline has not expired.
/// Samples older than the last progress are ignored.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProgressMonitor {
    last_progress: u64,
    timeout: u64,
    state: WatchdogState,
}

const MAX_TIMEOUT: u64 = i64::MAX as u64;

impl ProgressMonitor {
    /// Starts at `last_progress` with a timeout in the caller's clock units.
    /// The timeout must not exceed half of the counter range.
    pub const fn new(last_progress: u64, timeout: u64) -> Result<Self, WatchdogError> {
        if timeout > MAX_TIMEOUT {
            return Err(WatchdogError::TimeoutTooLarge);
        }
        Ok(Self {
            last_progress,
            timeout,
            state: WatchdogState::Running,
        })
    }

    pub const fn state(&self) -> WatchdogState {
        self.state
    }

    /// Records progress without reviving an expired or confirmed monitor.
    pub fn progress(&mut self, now: u64) -> WatchdogState {
        self.check(now);
        if self.state == WatchdogState::Running {
            let elapsed = (now as i64).wrapping_sub(self.last_progress as i64);
            if elapsed >= 0 {
                self.last_progress = now;
            }
        }
        self.state
    }

    /// Reports expiry at the deadline. The state is terminal after expiry.
    pub fn check(&mut self, now: u64) -> WatchdogState {
        let elapsed = (now as i64).wrapping_sub(self.last_progress as i64);
        if self.state == WatchdogState::Running && elapsed >= 0 && elapsed as u64 >= self.timeout {
            self.state = WatchdogState::Expired;
        }
        self.state
    }

    /// Confirms a running trial, unless its deadline has already expired.
    pub fn confirm(&mut self, now: u64) -> WatchdogState {
        self.check(now);
        let elapsed = (now as i64).wrapping_sub(self.last_progress as i64);
        if self.state == WatchdogState::Running && elapsed >= 0 {
            self.state = WatchdogState::Confirmed;
        }
        self.state
    }
}

/// Connects a clock callback to a [`ProgressMonitor`].
///
/// The callback is sampled once at construction and once per operation. It must
/// provide ordered, wrapping clock samples. This adapter performs no I/O and
/// does not start, reset, or select a kernel.
pub struct ClockProgress<F> {
    now: F,
    monitor: ProgressMonitor,
}

impl<F: FnMut() -> u64> ClockProgress<F> {
    pub fn new(mut now: F, timeout: u64) -> Result<Self, WatchdogError> {
        let monitor = ProgressMonitor::new(now(), timeout)?;
        Ok(Self { now, monitor })
    }

    pub fn state(&self) -> WatchdogState {
        self.monitor.state()
    }

    /// Records a heartbeat using the current clock sample.
    pub fn heartbeat(&mut self) -> WatchdogState {
        let now = (self.now)();
        self.monitor.progress(now)
    }

    /// Checks the current deadline using the current clock sample.
    pub fn check(&mut self) -> WatchdogState {
        let now = (self.now)();
        self.monitor.check(now)
    }

    /// Confirms the trial if its current deadline has not expired.
    pub fn confirm(&mut self) -> WatchdogState {
        let now = (self.now)();
        self.monitor.confirm(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_extends_the_deadline_and_confirmation_is_terminal() {
        let mut monitor = ProgressMonitor::new(100, 10).unwrap();
        assert_eq!(monitor.check(109), WatchdogState::Running);
        assert_eq!(monitor.progress(109), WatchdogState::Running);
        assert_eq!(monitor.check(118), WatchdogState::Running);
        assert_eq!(monitor.confirm(118), WatchdogState::Confirmed);
        assert_eq!(monitor.check(1_000), WatchdogState::Confirmed);
        assert_eq!(monitor.progress(1_000), WatchdogState::Confirmed);
    }

    #[test]
    fn expiry_cannot_be_revived_or_confirmed() {
        let mut monitor = ProgressMonitor::new(0, 10).unwrap();
        assert_eq!(monitor.check(9), WatchdogState::Running);
        assert_eq!(monitor.check(10), WatchdogState::Expired);
        assert_eq!(monitor.progress(11), WatchdogState::Expired);
        assert_eq!(monitor.confirm(11), WatchdogState::Expired);
    }

    #[test]
    fn confirmation_checks_the_deadline() {
        let mut monitor = ProgressMonitor::new(0, 10).unwrap();
        assert_eq!(monitor.confirm(9), WatchdogState::Confirmed);

        let mut monitor = ProgressMonitor::new(0, 10).unwrap();
        assert_eq!(monitor.confirm(10), WatchdogState::Expired);
    }

    #[test]
    fn clock_callback_drives_heartbeat_check_and_confirmation() {
        let now = core::cell::Cell::new(100);
        let mut monitor = ClockProgress::new(|| now.get(), 10).unwrap();
        assert_eq!(monitor.state(), WatchdogState::Running);
        now.set(109);
        assert_eq!(monitor.heartbeat(), WatchdogState::Running);
        now.set(118);
        assert_eq!(monitor.check(), WatchdogState::Running);
        now.set(119);
        assert_eq!(monitor.confirm(), WatchdogState::Expired);

        let now = core::cell::Cell::new(100);
        let mut monitor = ClockProgress::new(|| now.get(), 10).unwrap();
        now.set(105);
        assert_eq!(monitor.confirm(), WatchdogState::Confirmed);
    }

    #[test]
    fn clock_callback_rejects_an_excessive_timeout() {
        assert!(matches!(
            ClockProgress::new(|| 0, i64::MAX as u64 + 1),
            Err(WatchdogError::TimeoutTooLarge)
        ));
    }

    #[test]
    fn out_of_order_samples_do_not_expire_or_move_progress_backwards() {
        let mut monitor = ProgressMonitor::new(100, 10).unwrap();
        assert_eq!(monitor.progress(105), WatchdogState::Running);
        assert_eq!(monitor.progress(104), WatchdogState::Running);
        assert_eq!(monitor.check(114), WatchdogState::Running);
        assert_eq!(monitor.confirm(114), WatchdogState::Confirmed);
        assert_eq!(monitor.check(1_000), WatchdogState::Confirmed);

        let mut monitor = ProgressMonitor::new(100, 10).unwrap();
        assert_eq!(monitor.progress(105), WatchdogState::Running);
        assert_eq!(monitor.confirm(104), WatchdogState::Running);
        assert_eq!(monitor.confirm(105), WatchdogState::Confirmed);
    }

    #[test]
    fn independent_timeout_invokes_rollback_once_only_for_trials() {
        struct MockDevice {
            timeout: bool,
            polls: usize,
        }
        impl IndependentWatchdog for MockDevice {
            fn timed_out(&mut self) -> bool {
                self.polls += 1;
                self.timeout
            }
        }

        let mut controller = FallbackController::new(true);
        let mut device = MockDevice {
            timeout: false,
            polls: 0,
        };
        let mut rollbacks = 0;
        assert_eq!(
            controller.poll(&mut device, || rollbacks += 1),
            FallbackDecision::None
        );
        device.timeout = true;
        assert_eq!(
            controller.poll(&mut device, || rollbacks += 1),
            FallbackDecision::Rollback
        );
        assert_eq!(
            controller.poll(&mut device, || rollbacks += 1),
            FallbackDecision::Rollback
        );
        assert_eq!(rollbacks, 1);
        assert_eq!(device.polls, 2);

        let mut stable = FallbackController::new(false);
        let mut stable_device = MockDevice {
            timeout: true,
            polls: 0,
        };
        assert_eq!(
            stable.poll(&mut stable_device, || rollbacks += 1),
            FallbackDecision::None
        );
        assert_eq!(rollbacks, 1);
        assert_eq!(stable_device.polls, 0);
    }

    #[test]
    fn confirmation_disarms_fallback_and_cannot_cancel_a_pending_rollback() {
        struct MockDevice(bool);
        impl IndependentWatchdog for MockDevice {
            fn timed_out(&mut self) -> bool {
                self.0
            }
        }

        let mut controller = FallbackController::new(true);
        let mut device = MockDevice(true);
        let mut rollbacks = 0;
        controller.confirm();
        assert_eq!(
            controller.poll(&mut device, || rollbacks += 1),
            FallbackDecision::None
        );
        assert_eq!(rollbacks, 0);
        assert!(device.0);

        let mut pending = FallbackController::new(true);
        assert_eq!(
            pending.poll(&mut device, || rollbacks += 1),
            FallbackDecision::Rollback
        );
        pending.confirm();
        assert_eq!(pending.decide(), FallbackDecision::Rollback);
        assert_eq!(rollbacks, 1);
    }

    #[test]
    fn wrapping_clock_and_timeout_validation_are_explicit() {
        let mut monitor = ProgressMonitor::new(u64::MAX - 4, 10).unwrap();
        assert_eq!(monitor.check(4), WatchdogState::Running);
        assert_eq!(monitor.check(5), WatchdogState::Expired);

        assert!(ProgressMonitor::new(0, i64::MAX as u64).is_ok());
        assert_eq!(
            ProgressMonitor::new(0, i64::MAX as u64 + 1),
            Err(WatchdogError::TimeoutTooLarge)
        );
        let mut immediate = ProgressMonitor::new(0, 0).unwrap();
        assert_eq!(immediate.check(0), WatchdogState::Expired);
    }
}
