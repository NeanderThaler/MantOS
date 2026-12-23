//! The watchdog refresh rule for the USB thread's progress counter.

use core::sync::atomic::{AtomicU32, Ordering};

static ROUNDS: AtomicU32 = AtomicU32::new(0);

/// Ten seconds at the kernel's 100 ticks per second.
pub const LIMIT: u64 = 10 * 100;

pub fn rounds() -> u32 {
    ROUNDS.load(Ordering::Relaxed)
}

pub fn progress() {
    ROUNDS.fetch_add(1, Ordering::Relaxed);
}

/// Observes a counter value and returns its new state and whether to feed.
/// Once a change is too old, later changes stay stale: they cannot revive the
/// watchdog. Reading an unchanged counter never feeds.
pub fn refresh(
    last_value: u32,
    last_change: u64,
    now: u64,
    current: u32,
) -> (u32, u64, bool) {
    if current == last_value {
        return (last_value, last_change, false);
    }
    if now.wrapping_sub(last_change) > LIMIT {
        return (current, last_change, false);
    }
    (current, now, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_requires_a_fresh_counter_change() {
        assert_eq!(refresh(0, 0, 0, 0), (0, 0, false));
        assert_eq!(refresh(u32::MAX, 0, 0, 0), (0, 0, true));
        assert_eq!(refresh(0, 0, LIMIT, 1), (1, LIMIT, true));
        assert_eq!(refresh(0, 0, LIMIT + 1, 1), (1, 0, false));
        assert_eq!(refresh(1, 0, LIMIT + 2, 2), (2, 0, false));
        assert_eq!(refresh(2, 0, LIMIT + 3, 2), (2, 0, false));
    }

    #[test]
    fn refresh_uses_wrapping_ticks() {
        let last = u64::MAX - 500;
        assert_eq!(refresh(4, last, 499, 5), (5, 499, true));
        assert_eq!(refresh(4, last, 500, 5), (5, last, false));
    }
}
