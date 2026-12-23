use mantos_sdk as sdk;

pub const CAPACITY: usize = 129;

pub struct Input {
    bytes: [u8; CAPACITY],
    length: usize,
    too_long: bool,
}

impl Input {
    pub const fn new() -> Self { Self { bytes: [0; CAPACITY], length: 0, too_long: false } }

    pub fn clear(&mut self) {
        self.length = 0;
        self.too_long = false;
        self.bytes.fill(0);
    }

    /// Returns the authentication result on Enter, or `None` while typing.
    pub fn enter(&mut self, lock: &mut sdk::password::Login, now: u64) -> Option<sdk::password::AuthResult> {
        if lock.locked(now) {
            self.clear();
            return Some(sdk::password::AuthResult::Locked);
        }
        if self.too_long || !(8..CAPACITY).contains(&self.length) {
            self.clear();
            return Some(lock.wrong(now));
        }
        let correct = sdk::password::check(&self.bytes[..self.length]);
        self.clear();
        if correct {
            lock.correct();
            Some(sdk::password::AuthResult::Ok)
        } else {
            Some(lock.wrong(now))
        }
    }

    pub fn backspace(&mut self) { self.length = self.length.saturating_sub(1); }

    pub fn push(&mut self, character: char) {
        let mut encoded = [0u8; 4];
        let bytes = character.encode_utf8(&mut encoded).as_bytes();
        if self.length + bytes.len() < CAPACITY {
            self.bytes[self.length..self.length + bytes.len()].copy_from_slice(bytes);
            self.length += bytes.len();
        } else {
            self.too_long = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_bounded_and_backspace_does_not_underflow() {
        let mut input = Input::new();
        input.backspace();
        for c in "12345678".chars() { input.push(c); }
        assert!(input.length != 0);
        for c in "abcdefghijklmnopqrstuvwxyz".chars() { input.push(c); }
        assert!(input.length < CAPACITY);
    }
}
