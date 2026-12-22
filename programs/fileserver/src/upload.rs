#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UploadError {
    Busy,
    TooMuch,
    NoMemory,
}

pub struct UploadState {
    busy: bool,
    expected: usize,
    received: usize,
    ready: bool,
}

impl UploadState {
    pub const fn new() -> Self {
        Self { busy: false, expected: 0, received: 0, ready: false }
    }

    pub fn busy(&self) -> bool {
        self.busy
    }

    pub fn received(&self) -> usize {
        self.received
    }

    pub fn start(&mut self, expected: usize) -> Result<(), UploadError> {
        if self.busy {
            return Err(UploadError::Busy);
        }
        self.busy = true;
        self.expected = expected;
        self.received = 0;
        self.ready = expected == 0;
        Ok(())
    }

    /// Returns true when the complete body is ready for one write call.
    pub fn push(&mut self, length: usize) -> Result<bool, UploadError> {
        if !self.busy {
            return Err(UploadError::Busy);
        }
        let Some(end) = self.received.checked_add(length) else {
            self.ready = false;
            return Err(UploadError::TooMuch);
        };
        if end > self.expected {
            self.ready = false;
            return Err(UploadError::TooMuch);
        }
        self.received = end;
        self.ready = self.received == self.expected;
        Ok(self.ready)
    }

    pub fn write_ready(&self) -> bool {
        self.busy && self.ready
    }

    pub fn write_done(&mut self) {
        self.busy = false;
        self.ready = false;
    }

    /// A lost connection must not make the partial body writable.
    pub fn abort(&mut self) {
        self.busy = false;
        self.ready = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_complete_body_is_ready() {
        let mut state = UploadState::new();
        state.start(5).unwrap();
        assert!(!state.push(2).unwrap());
        assert!(!state.write_ready());
        assert!(state.push(3).unwrap());
        assert!(state.write_ready());
        assert_eq!(state.push(1), Err(UploadError::TooMuch));
        state.write_done();
        assert!(!state.busy());
    }

    #[test]
    fn a_lost_connection_never_commits_and_frees_the_slot() {
        let mut state = UploadState::new();
        state.start(5).unwrap();
        state.push(2).unwrap();
        state.abort();
        assert!(!state.write_ready());
        assert!(!state.busy());
        state.start(1).unwrap();
        assert!(state.push(1).unwrap());
    }

    #[test]
    fn a_second_upload_is_busy() {
        let mut state = UploadState::new();
        state.start(1).unwrap();
        assert_eq!(state.start(1), Err(UploadError::Busy));
    }
}
