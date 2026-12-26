//! Hardware-independent DWC split-transaction state.

use crate::usb::{Error, Route, Speed};

pub const HCCHAR_LSPDDEV: u32 = 1 << 17;
pub const HCSPLT_SPLTENA: u32 = 1 << 31;
pub const HCSPLT_COMPSPLT: u32 = 1 << 16;
pub const HCSPLT_XACTPOS_ALL: u32 = 3 << 14;
const HCSPLT_HUBADDR_SHIFT: u32 = 7;
pub(crate) const MAX_RETRIES: u8 = 3;
pub(crate) const MAX_CONTROL_NAKS: u8 = 50;
/// The hub answers NYET while a slow device still sends. A control transfer may
/// have to wait for the next frame; a report is there after a few microframes.
pub(crate) const MAX_CONTROL_NYETS: u8 = 40;
pub(crate) const MAX_REPORT_NYETS: u8 = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Start,
    Complete,
    Done,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Complete,
    Done,
    RetryStart,
    Error(Error),
}

#[derive(Debug)]
pub struct SplitState {
    route: Route,
    phase: Phase,
    retries: u8,
}

impl SplitState {
    pub fn new(route: Route) -> Result<Self, Error> {
        if !route.is_split()
            || route.hub_address >= 128
            || route.hub_port == 0
            || route.hub_port > 127
            || !matches!(route.ep0_max_packet, 8 | 16 | 32 | 64)
            || (route.speed == Speed::Low && route.ep0_max_packet != 8)
        {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            route,
            phase: Phase::Start,
            retries: 0,
        })
    }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// HCSPLT characteristics, without the enable bit used when submitting.
    pub fn hc_splt(&self) -> u32 {
        let mut value = HCSPLT_XACTPOS_ALL
            | ((self.route.hub_address as u32) << HCSPLT_HUBADDR_SHIFT)
            | self.route.hub_port as u32;
        if self.phase == Phase::Complete {
            value |= HCSPLT_COMPSPLT;
        }
        value
    }

    pub fn start_hc_splt(&self) -> u32 {
        self.hc_splt() | HCSPLT_SPLTENA
    }

    pub fn hc_char(&self, base: u32) -> u32 {
        if self.route.speed == Speed::Low {
            base | HCCHAR_LSPDDEV
        } else {
            base
        }
    }

    pub fn ack(&mut self) -> Action {
        match self.phase {
            Phase::Start => {
                self.phase = Phase::Complete;
                Action::Complete
            }
            Phase::Complete => {
                self.phase = Phase::Done;
                Action::Done
            }
            Phase::Done => Action::Error(Error::Transfer),
        }
    }

    /// A complete-split IN completion supplies the report data.
    pub fn complete(&mut self) -> Action {
        if self.phase == Phase::Complete {
            self.phase = Phase::Done;
            Action::Done
        } else {
            Action::Error(Error::Transfer)
        }
    }

    pub fn nak(&mut self) -> Action {
        self.retry()
    }

    pub fn control_nak(&mut self) {
        self.phase = Phase::Start;
    }

    pub fn stall(&mut self) -> Action {
        Action::Error(Error::Stall)
    }

    fn retry(&mut self) -> Action {
        self.phase = Phase::Start;
        if self.retries == MAX_RETRIES {
            Action::Error(Error::Timeout)
        } else {
            self.retries += 1;
            Action::RetryStart
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(speed: Speed) -> Route {
        Route::via_hub(1, 2, speed, if speed == Speed::Low { 8 } else { 64 })
    }

    #[test]
    fn validates_split_routes_and_ep0_sizes() {
        assert!(SplitState::new(route(Speed::Low)).is_ok());
        assert!(SplitState::new(route(Speed::Full)).is_ok());
        assert_eq!(
            SplitState::new(Route::direct(Speed::Low)).unwrap_err(),
            Error::Unsupported
        );
        assert_eq!(
            SplitState::new(Route::via_hub(1, 0, Speed::Low, 8)).unwrap_err(),
            Error::Unsupported
        );
        assert_eq!(
            SplitState::new(Route::via_hub(1, 1, Speed::Low, 64)).unwrap_err(),
            Error::Unsupported
        );
        assert_eq!(
            SplitState::new(Route::via_hub(1, 1, Speed::Full, 7)).unwrap_err(),
            Error::Unsupported
        );
    }

    #[test]
    fn encodes_hub_route_speed_and_complete_split() {
        let mut state = SplitState::new(route(Speed::Low)).unwrap();
        assert_eq!(state.hc_splt(), HCSPLT_XACTPOS_ALL | (1 << 7) | 2);
        assert_eq!(state.start_hc_splt(), state.hc_splt() | HCSPLT_SPLTENA);
        assert_ne!(state.hc_char(0) & HCCHAR_LSPDDEV, 0);
        assert_eq!(state.ack(), Action::Complete);
        assert_eq!(state.phase(), Phase::Complete);
        assert_ne!(state.hc_splt() & HCSPLT_COMPSPLT, 0);
        assert_eq!(state.complete(), Action::Done);
        assert_eq!(state.phase(), Phase::Done);
    }

    #[test]
    fn full_speed_does_not_set_low_speed_channel_bit() {
        let state = SplitState::new(route(Speed::Full)).unwrap();
        assert_eq!(state.hc_char(0) & HCCHAR_LSPDDEV, 0);
    }

    #[test]
    fn nak_restarts_with_a_bounded_retry_count() {
        let mut state = SplitState::new(route(Speed::Full)).unwrap();
        assert_eq!(state.ack(), Action::Complete);
        for _ in 0..MAX_RETRIES {
            assert_eq!(state.nak(), Action::RetryStart);
            assert_eq!(state.phase(), Phase::Start);
        }
        assert_eq!(state.nak(), Action::Error(Error::Timeout));
        assert_eq!(state.stall(), Action::Error(Error::Stall));
    }

    #[test]
    fn unexpected_completion_is_an_error() {
        let mut state = SplitState::new(route(Speed::Full)).unwrap();
        assert_eq!(state.complete(), Action::Error(Error::Transfer));
        assert_eq!(state.ack(), Action::Complete);
        assert_eq!(state.ack(), Action::Done);
        assert_eq!(state.ack(), Action::Error(Error::Transfer));
    }
}
