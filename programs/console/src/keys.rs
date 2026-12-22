//! Raw keyboard bytes with a bounded retry queue.

pub const CAPACITY: usize = 256;
pub const FULL: i64 = -3;
const PAGE_UP: u8 = 0x49;
const PAGE_DOWN: u8 = 0x51;
const EXTENDED: u8 = 0xe0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Empty,
    NeedMore,
    Key(u8),
    PageUp,
    PageDown,
    PageUpRelease,
    PageDownRelease,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SendResult {
    Sent,
    Full,
    Failed,
}

/// A ring of raw scancodes. Page-key pairs are removed only when complete.
pub struct Keys {
    bytes: [u8; CAPACITY],
    head: usize,
    len: usize,
}

impl Keys {
    pub const fn new() -> Self {
        Self {
            bytes: [0; CAPACITY],
            head: 0,
            len: 0,
        }
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    /// Returns false without consuming the byte if the ring is full.
    pub fn push(&mut self, byte: u8) -> bool {
        if self.len == CAPACITY {
            return false;
        }
        self.bytes[(self.head + self.len) % CAPACITY] = byte;
        self.len += 1;
        true
    }

    pub fn action(&self) -> Action {
        if self.len == 0 {
            return Action::Empty;
        }
        let first = self.bytes[self.head];
        if first != EXTENDED {
            return Action::Key(first);
        }
        if self.len == 1 {
            return Action::NeedMore;
        }
        match self.bytes[(self.head + 1) % CAPACITY] {
            PAGE_UP => Action::PageUp,
            PAGE_DOWN => Action::PageDown,
            0xc9 => Action::PageUpRelease,
            0xd1 => Action::PageDownRelease,
            _ => Action::Key(EXTENDED),
        }
    }

    pub fn consume(&mut self, count: usize) {
        let count = count.min(self.len);
        self.head = (self.head + count) % CAPACITY;
        self.len -= count;
    }

    /// Sends one ordinary byte. A full terminal leaves it at the front.
    pub fn send_one(&mut self, mut send: impl FnMut(u8) -> i64) -> SendResult {
        let Action::Key(byte) = self.action() else {
            return SendResult::Sent;
        };
        match send(byte) {
            0 => {
                self.consume(1);
                SendResult::Sent
            }
            FULL => SendResult::Full,
            _ => SendResult::Failed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;

    #[test]
    fn page_keys_are_not_sent_and_other_extended_keys_keep_order() {
        let mut keys = Keys::new();
        for byte in [0x1d, 0xe0, 0x49, 0xe0, 0x48] {
            assert!(keys.push(byte));
        }
        let mut sent = std::vec![];
        loop {
            match keys.action() {
                Action::Empty | Action::NeedMore => break,
                Action::PageUp | Action::PageDown | Action::PageUpRelease | Action::PageDownRelease => {
                    keys.consume(2)
                }
                Action::Key(_) => assert_eq!(keys.send_one(|byte| {
                    sent.push(byte);
                    0
                }), SendResult::Sent),
            }
        }
        assert_eq!(sent, &[0x1d, 0xe0, 0x48]);
    }

    #[test]
    fn a_full_terminal_retries_the_same_byte_before_the_next_one() {
        let mut keys = Keys::new();
        assert!(keys.push(0x1e));
        assert!(keys.push(0x30));
        let mut sent = std::vec![];
        assert_eq!(keys.send_one(|_| FULL), SendResult::Full);
        assert!(sent.is_empty());
        assert_eq!(keys.send_one(|byte| {
            sent.push(byte);
            0
        }), SendResult::Sent);
        assert_eq!(keys.send_one(|byte| {
            sent.push(byte);
            0
        }), SendResult::Sent);
        assert_eq!(sent, &[0x1e, 0x30]);
    }

    #[test]
    fn page_release_pairs_are_consumed_without_scrolling_or_sending() {
        let mut keys = Keys::new();
        for byte in [0xe0, 0xc9, 0xe0, 0xd1] {
            assert!(keys.push(byte));
        }
        assert_eq!(keys.action(), Action::PageUpRelease);
        keys.consume(2);
        assert_eq!(keys.action(), Action::PageDownRelease);
        keys.consume(2);
        assert!(keys.is_empty());
    }

    #[test]
    fn a_full_raw_queue_does_not_accept_or_lose_input() {
        let mut keys = Keys::new();
        for _ in 0..CAPACITY {
            assert!(keys.push(0x1e));
        }
        assert_eq!(keys.len(), CAPACITY);
        assert!(!keys.push(0x30));
        assert_eq!(keys.action(), Action::Key(0x1e));
        keys.consume(CAPACITY);
        assert!(keys.is_empty());
    }

    #[test]
    fn an_extended_prefix_waits_for_its_second_byte() {
        let mut keys = Keys::new();
        assert!(keys.push(0xe0));
        assert_eq!(keys.action(), Action::NeedMore);
        assert!(keys.push(0x51));
        assert_eq!(keys.action(), Action::PageDown);
    }
}
