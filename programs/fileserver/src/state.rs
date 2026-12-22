pub struct UploadProgress {
    pub expected: usize,
    pub received: usize,
    active: bool,
}
impl UploadProgress {
    pub fn new(expected: usize, received: usize) -> Self {
        Self {
            expected,
            received,
            active: true,
        }
    }
    pub fn push(&mut self, amount: usize) -> bool {
        if !self.active || amount > self.expected - self.received {
            return false;
        }
        self.received += amount;
        true
    }
    pub fn complete(&self) -> bool {
        self.active && self.received == self.expected
    }
    pub fn abort(&mut self) {
        self.active = false;
        self.received = 0;
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn complete_abort_and_reuse() {
        let mut upload = UploadProgress::new(5, 2);
        assert!(!upload.complete());
        assert!(upload.push(3));
        assert!(upload.complete());
        assert!(!upload.push(1));
        upload.abort();
        assert!(!upload.complete());
        let mut upload = UploadProgress::new(1, 0);
        assert!(upload.push(1));
        assert!(upload.complete());
    }
}
