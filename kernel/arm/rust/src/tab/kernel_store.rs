//! Keeps two kernel images on the microSD card, so that power loss or a bad
//! kernel never leaves the tablet without a working one.
//!
//! Each slot has an image file and a `.sum` file with its size and SHA-256.
//! One state file, written last in every operation, names the current slot,
//! the previous one, the trial slot, and whether the trial was tried.

use mantos_core::sha256::Sha256;

/// The one state file, written last in every operation.
const STATE: &str = "state";
/// No slot.
const NONE: u8 = 255;

/// Files which keep their size, such as prepared files on the card. A file of
/// one sector is written as a whole or not at all; a longer one may be left half
/// written, which its digest shows.
pub trait Store {
    /// Reads a file from its start until `buffer` or the file ends, and returns
    /// the bytes read, or `None` if it cannot.
    fn read(&mut self, name: &str, buffer: &mut [u8]) -> Option<usize>;
    /// Writes `data` at the start of a file, which keeps what is behind it.
    fn write(&mut self, name: &str, data: &[u8]) -> bool;
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct State {
    current: u8,
    previous: u8,
    trial: u8,
    tried: bool,
}

impl State {
    const EMPTY: Self = Self {
        current: NONE,
        previous: NONE,
        trial: NONE,
        tried: false,
    };

    fn encode(self) -> [u8; 8] {
        [b'M', b'K', b'S', 1, self.current, self.previous, self.trial, self.tried as u8]
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 8 || bytes[..4] != [b'M', b'K', b'S', 1] {
            return None;
        }
        let valid = |slot| slot <= 1 || slot == NONE;
        if !valid(bytes[4]) || !valid(bytes[5]) || !valid(bytes[6]) || bytes[7] > 1 {
            return None;
        }
        Some(Self {
            current: bytes[4],
            previous: bytes[5],
            trial: bytes[6],
            tried: bytes[7] != 0,
        })
    }
}

fn image_name(slot: u8) -> &'static str {
    if slot == 0 { "a.img" } else { "b.img" }
}

fn sum_name(slot: u8) -> &'static str {
    if slot == 0 { "a.sum" } else { "b.sum" }
}

fn digest(image: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(image);
    hash.finish()
}

fn sum_bytes(image: &[u8]) -> [u8; 40] {
    let mut sum = [0; 40];
    sum[..8].copy_from_slice(&(image.len() as u64).to_le_bytes());
    sum[8..].copy_from_slice(&digest(image));
    sum
}

fn read_state<S: Store>(store: &mut S) -> State {
    let mut bytes = [0; 8];
    let Some(length) = store.read(STATE, &mut bytes) else {
        return State::EMPTY;
    };
    State::decode(&bytes[..length]).unwrap_or(State::EMPTY)
}

fn write_state<S: Store>(store: &mut S, state: State) -> bool {
    store.write(STATE, &state.encode())
}

fn read_slot<S: Store>(store: &mut S, slot: u8, buffer: &mut [u8]) -> Option<usize> {
    if slot > 1 {
        return None;
    }
    let mut sum = [0; 40];
    if store.read(sum_name(slot), &mut sum)? != sum.len() {
        return None;
    }
    let size = usize::try_from(u64::from_le_bytes(sum[..8].try_into().ok()?)).ok()?;
    let length = store.read(image_name(slot), buffer.get_mut(..size)?)?;
    if length != size {
        return None;
    }
    let hash = digest(&buffer[..length]);
    if hash[..] != sum[8..] {
        return None;
    }
    Some(length)
}

fn write_slot<S: Store>(store: &mut S, slot: u8, image: &[u8]) -> bool {
    // A power loss between these writes leaves a size or digest mismatch.
    // The state still names the old current slot until the last write.
    store.write(image_name(slot), image) && store.write(sum_name(slot), &sum_bytes(image))
}

/// Writes `image` as the trial, into the slot which the current kernel does not
/// use. That slot stops being the previous kernel first: it would else name an
/// image which nobody has tried, if the power went before the last write.
pub fn install<S: Store>(store: &mut S, image: &[u8]) -> bool {
    let mut state = read_state(store);
    let slot = if state.current == 0 { 1 } else { 0 };
    state.previous = NONE;
    state.trial = NONE;
    state.tried = false;
    if !write_state(store, state) || !write_slot(store, slot, image) {
        return false;
    }
    let next = State {
        current: state.current,
        previous: NONE,
        trial: slot,
        tried: false,
    };
    write_state(store, next)
}

/// Whether the trial reads back as it was written. Uses `buffer` for it.
pub fn check_trial<S: Store>(store: &mut S, buffer: &mut [u8]) -> bool {
    let state = read_state(store);
    read_slot(store, state.trial, buffer).is_some()
}

/// The kernel which [`choose`] read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chosen {
    pub length: usize,
    /// It is new and has to be confirmed to stay.
    pub trial: bool,
}

/// Reads the kernel which shall start into `buffer`. A new one is marked as
/// tried before it is returned, so it starts once.
pub fn choose<S: Store>(store: &mut S, buffer: &mut [u8]) -> Option<Chosen> {
    let mut state = read_state(store);
    if state.trial <= 1 && !state.tried {
        state.tried = true;
        if write_state(store, state) {
            if let Some(length) = read_slot(store, state.trial, buffer) {
                return Some(Chosen {
                    length,
                    trial: true,
                });
            }
        }
    }
    for slot in [state.current, state.previous] {
        if let Some(length) = read_slot(store, slot, buffer) {
            return Some(Chosen {
                length,
                trial: false,
            });
        }
    }
    None
}

/// Makes the tried trial the current kernel, once it has shown that it works.
pub fn confirm<S: Store>(store: &mut S) -> bool {
    let state = read_state(store);
    if state.trial > 1 || !state.tried {
        return false;
    }
    let next = State {
        current: state.trial,
        previous: state.current,
        trial: NONE,
        tried: false,
    };
    write_state(store, next)
}

/// Makes the previous kernel the current one again.
pub fn rollback<S: Store>(store: &mut S) -> bool {
    let state = read_state(store);
    if state.previous > 1 {
        return false;
    }
    let next = State {
        current: state.previous,
        previous: state.current,
        trial: NONE,
        tried: false,
    };
    write_state(store, next)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::collections::BTreeMap;
    use std::string::String;
    use std::vec::Vec;
    use super::*;
    /// Files in memory, with one write allowed to fail.
    struct Memory {
        files: BTreeMap<String, Vec<u8>>,
        writes: usize,
        fail_at: Option<usize>,
    }
    impl Memory {
        fn new() -> Self {
            Self { files: BTreeMap::new(), writes: 0, fail_at: None }
        }
        fn fail_at(&mut self, at: usize) {
            self.writes = 0;
            self.fail_at = Some(at);
        }
    }
    impl Store for Memory {
        fn read(&mut self, name: &str, buffer: &mut [u8]) -> Option<usize> {
            let file = self.files.get(name)?;
            let length = file.len().min(buffer.len());
            buffer[..length].copy_from_slice(&file[..length]);
            Some(length)
        }
        fn write(&mut self, name: &str, data: &[u8]) -> bool {
            self.writes += 1;
            if self.fail_at == Some(self.writes) {
                self.fail_at = None;
                return false;
            }
            self.files.insert(String::from(name), data.to_vec());
            true
        }
    }
    fn is(store: &mut Memory, image: &[u8]) -> bool {
        let mut buffer = [0; 256];
        let chosen = choose(store, &mut buffer).map(|chosen| chosen.length);
        chosen == Some(image.len()) && buffer[..image.len()] == image[..]
    }
    fn good(store: &mut Memory, a: &[u8], b: &[u8]) -> bool {
        let mut buffer = [0; 256];
        let Some(Chosen { length, .. }) = choose(store, &mut buffer) else {
            return false;
        };
        a == &buffer[..length] || b == &buffer[..length]
    }
    fn pair() -> Memory {
        let mut store = Memory::new();
        assert!(install(&mut store, &[1; 32]));
        assert!(is(&mut store, &[1; 32]));
        assert!(confirm(&mut store));
        assert!(install(&mut store, &[2; 64]));
        store
    }
    #[test]
    fn trial_confirmation_and_rollback() {
        let mut store = pair();
        assert!(is(&mut store, &[2; 64]));
        assert!(is(&mut store, &[1; 32]));
        assert!(confirm(&mut store));
        assert!(is(&mut store, &[2; 64]));
        assert!(rollback(&mut store));
        assert!(is(&mut store, &[1; 32]));
    }
    #[test]
    fn failures_leave_a_good_image() {
        // With one kernel confirmed, a good one is there after every failure.
        for n in 1..=4 {
            let mut store = pair();
            assert!(is(&mut store, &[2; 64]));
            assert!(confirm(&mut store));
            store.fail_at(n);
            assert!(!install(&mut store, &[3; 16]));
            assert!(is(&mut store, &[2; 64]), "install {n}");
            assert!(!rollback(&mut store) || n == 1, "install {n} keeps an untried one");
        }
        for n in 1..=2 {
            let mut store = pair();
            store.fail_at(n);
            let _ = choose(&mut store, &mut [0; 256]);
            assert!(good(&mut store, &[1; 32], &[2; 64]), "choose {n}");
            let mut store = pair();
            assert!(is(&mut store, &[2; 64]));
            store.fail_at(n);
            let _ = confirm(&mut store);
            assert!(good(&mut store, &[1; 32], &[2; 64]), "confirm {n}");
        }
    }

    #[test]
    fn only_the_first_start_of_a_new_kernel_is_a_trial() {
        let mut store = pair();
        let mut buffer = [0; 256];
        let trial = |length, trial| Some(Chosen { length, trial });
        assert_eq!(choose(&mut store, &mut buffer), trial(64, true));
        // It was not confirmed, so the kernel before starts from now on.
        assert_eq!(choose(&mut store, &mut buffer), trial(32, false));
    }

    #[test]
    fn a_half_written_image_is_not_started() {
        let mut store = pair();
        assert!(check_trial(&mut store, &mut [0; 256]));
        store.files.get_mut("b.img").unwrap()[40] ^= 1;
        assert!(!check_trial(&mut store, &mut [0; 256]));
        assert!(is(&mut store, &[1; 32]));
    }
}
