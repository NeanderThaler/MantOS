pub const HEADER_TIMEOUT: u64 = 1000;
pub const IDLE_TIMEOUT: u64 = 3000;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Header,
    Continue,
    Upload,
    Response,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Body {
    None,
    Text,
    Directory,
    File,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConnectionState {
    pub stage: Stage,
    pub last_active: u64,
    pub bytes_sent: u64,
    pub finished: bool,
}

impl ConnectionState {
    pub const fn new() -> Self {
        Self {
            stage: Stage::Header,
            last_active: 0,
            bytes_sent: 0,
            finished: false,
        }
    }

    pub fn open(&mut self, now: u64) {
        *self = Self::new();
        self.last_active = now;
    }

    pub fn active(&mut self, now: u64) {
        self.last_active = now;
    }

    pub fn timed_out(&self, now: u64) -> bool {
        let limit = if self.stage == Stage::Header {
            HEADER_TIMEOUT
        } else {
            IDLE_TIMEOUT
        };
        now.wrapping_sub(self.last_active) >= limit
    }

    pub fn finish(&mut self) {
        self.finished = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_and_transfer_deadlines_are_distinct() {
        let mut state = ConnectionState::new();
        state.open(100);
        assert!(!state.timed_out(1099));
        assert!(state.timed_out(1100));
        state.stage = Stage::Upload;
        state.active(2000);
        assert!(!state.timed_out(4999));
        assert!(state.timed_out(5000));
    }

    #[test]
    fn finished_state_stops_progress() {
        let mut state = ConnectionState::new();
        state.bytes_sent = 42;
        state.finish();
        assert!(state.finished);
        assert_eq!(state.bytes_sent, 42);
    }
}
