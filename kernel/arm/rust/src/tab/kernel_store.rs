//! Keeps two kernel images on the microSD card, so that power loss or a bad
//! kernel never leaves the tablet without a working one.
//!
//! Each slot has an image file and a `.sum` file with its size and SHA-256.
//! One state file, written last in every operation, names the current slot,
//! the previous one, the trial slot, and whether the trial was tried.

use mantos_core::sha256::Sha256;

/// The one state file, written last in every operation.
const STATE: &str = "state";
/// The prepared state file is one sector.
const STATE_SIZE: usize = 512;
/// No slot.
const NONE: u8 = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// The file is not present.
    NotFound,
    /// The file could not be read.
    Io,
    /// The file did not have the expected format.
    Invalid,
}

/// Files which keep their size, such as prepared files on the card. A file of
/// one sector is written as a whole or not at all; a longer one may be left half
/// written, which its digest shows.
pub trait Store {
    /// Reads a file from its start until `buffer` or the file ends.
    fn read(&mut self, name: &str, buffer: &mut [u8]) -> Result<usize, ReadError>;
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
        [
            b'M',
            b'K',
            b'S',
            1,
            self.current,
            self.previous,
            self.trial,
            self.tried as u8,
        ]
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 8 || bytes[..4] != [b'M', b'K', b'S', 1] {
            return None;
        }
        let valid = |slot| slot <= 1 || slot == NONE;
        if !valid(bytes[4]) || !valid(bytes[5]) || !valid(bytes[6]) || bytes[7] > 1 {
            return None;
        }
        let state = Self {
            current: bytes[4],
            previous: bytes[5],
            trial: bytes[6],
            tried: bytes[7] != 0,
        };
        if state.tried && state.trial == NONE {
            return None;
        }
        if state.trial != NONE {
            if state.previous != NONE || state.current == state.trial && state.current != NONE {
                return None;
            }
        } else if state.current == NONE && state.previous != NONE
            || state.current != NONE && state.previous == state.current
        {
            return None;
        }
        Some(state)
    }
}

fn image_name(slot: u8) -> &'static str {
    if slot == 0 {
        "a.img"
    } else {
        "b.img"
    }
}

fn sum_name(slot: u8) -> &'static str {
    if slot == 0 {
        "a.sum"
    } else {
        "b.sum"
    }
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

fn read_state<S: Store>(store: &mut S) -> Result<State, ReadError> {
    // Besides the eight bytes in use, a newly provisioned file is zero filled.
    let mut bytes = [0; STATE_SIZE + 1];
    let length = store.read(STATE, &mut bytes)?;
    if length > STATE_SIZE {
        return Err(ReadError::Invalid);
    }
    if length == 0 {
        return Err(ReadError::Invalid);
    }
    if bytes[..length].iter().all(|&byte| byte == 0) {
        return if length >= 8 {
            Ok(State::EMPTY)
        } else {
            Err(ReadError::Invalid)
        };
    }
    if length < 8 || bytes[8..length].iter().any(|&byte| byte != 0) {
        return Err(ReadError::Invalid);
    }
    State::decode(&bytes[..8]).ok_or(ReadError::Invalid)
}

fn write_state<S: Store>(store: &mut S, state: State) -> bool {
    store.write(STATE, &state.encode())
}

fn read_slot<S: Store>(store: &mut S, slot: u8, buffer: &mut [u8]) -> Option<(usize, [u8; 32])> {
    if slot > 1 {
        return None;
    }
    let mut sum = [0; 40];
    if store.read(sum_name(slot), &mut sum).ok()? != sum.len() {
        return None;
    }
    let size = usize::try_from(u64::from_le_bytes(sum[..8].try_into().ok()?)).ok()?;
    let length = store.read(image_name(slot), buffer.get_mut(..size)?).ok()?;
    if length != size {
        return None;
    }
    let hash = digest(&buffer[..length]);
    if hash[..] != sum[8..] {
        return None;
    }
    Some((length, hash))
}

fn write_slot<S: Store>(store: &mut S, slot: u8, image: &[u8]) -> bool {
    // A power loss between these writes leaves a size or digest mismatch.
    // The state still names the old current slot until the last write.
    store.write(image_name(slot), image) && store.write(sum_name(slot), &sum_bytes(image))
}

/// Writes the image in `stage[..length]` as the trial, into the slot which the
/// current kernel does not use. The current kernel stays the fallback, and the
/// trial state is published only after readback matches its length and digest.
pub fn install<S: Store>(store: &mut S, stage: &mut [u8], length: usize) -> bool {
    if length == 0 || length > stage.len() {
        return false;
    }
    let Ok(mut state) = read_state(store) else {
        return false;
    };
    let slot = if state.current == 0 { 1 } else { 0 };
    let expected = digest(&stage[..length]);
    // Do not leave the old previous slot named while it is overwritten. The
    // current slot remains the fallback until the verified trial is published.
    state.previous = NONE;
    state.trial = NONE;
    state.tried = false;
    if !write_state(store, state) || !write_slot(store, slot, &stage[..length]) {
        return false;
    }
    let Some((read_length, read_digest)) = read_slot(store, slot, &mut stage[..length]) else {
        return false;
    };
    if read_length != length || read_digest != expected {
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
    let Ok(state) = read_state(store) else {
        return false;
    };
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
    let Ok(mut state) = read_state(store) else {
        return None;
    };
    if state.trial <= 1 && !state.tried {
        state.tried = true;
        if write_state(store, state) {
            if let Some((length, _)) = read_slot(store, state.trial, buffer) {
                return Some(Chosen {
                    length,
                    trial: true,
                });
            }
        }
    }
    for slot in [state.current, state.previous] {
        if let Some((length, _)) = read_slot(store, slot, buffer) {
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
    let Ok(state) = read_state(store) else {
        return false;
    };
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

/// Why a rollback did not change the state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RollbackError {
    /// The state does not name a previous kernel.
    NoPrevious,
    /// The previous kernel or the state could not be validated or written.
    Card,
}

/// Makes the previous kernel the current one again. `validate` checks both the
/// image digest and its tablet container before the state is changed.
pub fn rollback<S: Store>(
    store: &mut S,
    stage: &mut [u8],
    validate: impl Fn(&[u8], &[u8; 32]) -> bool,
) -> Result<(), RollbackError> {
    let state = read_state(store).map_err(|_| RollbackError::Card)?;
    if state.previous == NONE {
        return Err(RollbackError::NoPrevious);
    }
    let Some((length, expected)) = read_slot(store, state.previous, stage) else {
        return Err(RollbackError::Card);
    };
    if !validate(&stage[..length], &expected) {
        return Err(RollbackError::Card);
    }
    let next = State {
        current: state.previous,
        previous: state.current,
        trial: NONE,
        tried: false,
    };
    if write_state(store, next) {
        Ok(())
    } else {
        Err(RollbackError::Card)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::collections::BTreeMap;
    use std::string::String;
    use std::vec::Vec;

    /// Files in memory, with independent read, write and readback faults.
    struct Memory {
        files: BTreeMap<String, Vec<u8>>,
        writes: usize,
        fail_at: Option<usize>,
        partial_write: Option<(String, usize)>,
        read_error: Option<String>,
        wrong_readback: Option<(u8, Vec<u8>)>,
    }
    impl Memory {
        fn new() -> Self {
            let mut files = BTreeMap::new();
            files.insert(String::from("state"), std::vec![0; STATE_SIZE]);
            Self {
                files,
                writes: 0,
                fail_at: None,
                partial_write: None,
                read_error: None,
                wrong_readback: None,
            }
        }
        fn fail_at(&mut self, at: usize) {
            self.writes = 0;
            self.fail_at = Some(at);
        }
    }
    impl Store for Memory {
        fn read(&mut self, name: &str, buffer: &mut [u8]) -> Result<usize, ReadError> {
            if self.read_error.as_deref() == Some(name) {
                return Err(ReadError::Io);
            }
            if let Some((slot, image)) = &self.wrong_readback {
                if name == sum_name(*slot) {
                    let sum = sum_bytes(image);
                    let length = sum.len().min(buffer.len());
                    buffer[..length].copy_from_slice(&sum[..length]);
                    return Ok(length);
                }
            }
            let file = self.files.get(name).ok_or(ReadError::NotFound)?;
            let source = match &self.wrong_readback {
                Some((slot, image)) if name == image_name(*slot) => image,
                _ => file,
            };
            let length = source.len().min(buffer.len());
            buffer[..length].copy_from_slice(&source[..length]);
            Ok(length)
        }
        fn write(&mut self, name: &str, data: &[u8]) -> bool {
            self.writes += 1;
            if self.fail_at == Some(self.writes) {
                self.fail_at = None;
                return false;
            }
            if let Some((partial, prefix)) = &self.partial_write {
                if name == partial {
                    let old_length = self.files.get(name).map_or(0, Vec::len);
                    let mut written = std::vec![0; old_length.max(data.len())];
                    let prefix = (*prefix).min(data.len());
                    written[..prefix].copy_from_slice(&data[..prefix]);
                    self.files.insert(String::from(name), written);
                    return false;
                }
            }
            self.files.insert(String::from(name), data.to_vec());
            true
        }
    }
    fn install_image(store: &mut Memory, image: &[u8]) -> bool {
        let mut stage = [0; 256];
        stage[..image.len()].copy_from_slice(image);
        install(store, &mut stage, image.len())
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
    fn valid(image: &[u8], expected: &[u8; 32]) -> bool {
        !image.is_empty() && digest(image) == *expected
    }
    fn rollback_valid(store: &mut Memory) -> Result<(), RollbackError> {
        rollback(store, &mut [0; 256], valid)
    }
    fn stored_state(store: &mut Memory) -> State {
        read_state(store).unwrap()
    }
    fn pair() -> Memory {
        let mut store = Memory::new();
        assert!(install_image(&mut store, &[1; 32]));
        assert!(is(&mut store, &[1; 32]));
        assert!(confirm(&mut store));
        assert!(install_image(&mut store, &[2; 64]));
        store
    }
    fn confirmed_pair() -> Memory {
        let mut store = pair();
        assert!(is(&mut store, &[2; 64]));
        assert!(confirm(&mut store));
        store
    }

    #[test]
    fn trial_confirmation_and_rollback() {
        let mut store = pair();
        assert!(is(&mut store, &[2; 64]));
        assert!(is(&mut store, &[1; 32]));
        assert!(confirm(&mut store));
        assert!(is(&mut store, &[2; 64]));
        assert_eq!(rollback_valid(&mut store), Ok(()));
        assert!(is(&mut store, &[1; 32]));
    }

    #[test]
    fn failures_leave_a_good_image() {
        // The image, its digest and the final state write can each fail.
        for n in 1..=4 {
            let mut store = confirmed_pair();
            store.fail_at(n);
            assert!(!install_image(&mut store, &[3; 16]));
            let state = stored_state(&mut store);
            assert_eq!(state.current, 1);
            assert_eq!(state.previous, if n == 1 { 0 } else { NONE });
            assert_eq!(state.trial, NONE);
            assert!(!state.tried);
            assert!(is(&mut store, &[2; 64]), "install {n}");
        }
        let mut store = pair();
        store.fail_at(1);
        let _ = choose(&mut store, &mut [0; 256]);
        assert!(good(&mut store, &[1; 32], &[2; 64]));
        let mut store = pair();
        assert!(is(&mut store, &[2; 64]));
        store.fail_at(1);
        assert!(!confirm(&mut store));
        assert!(good(&mut store, &[1; 32], &[2; 64]));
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

    #[test]
    fn partial_image_write_keeps_the_valid_current() {
        let mut store = confirmed_pair();
        store.partial_write = Some((String::from("a.img"), 8));
        assert!(!install_image(&mut store, &[3; 16]));
        let state = stored_state(&mut store);
        assert_eq!(state.current, 1);
        assert_eq!(state.previous, NONE);
        assert_eq!(state.trial, NONE);
        assert!(is(&mut store, &[2; 64]));
        store.read_error = Some(String::from("b.img"));
        assert_eq!(choose(&mut store, &mut [0; 256]), None);
    }

    #[test]
    fn wrong_readback_is_not_published() {
        for readback in [std::vec![9; 16], std::vec![9; 15]] {
            let mut store = confirmed_pair();
            // A different digest and a different length must both be caught,
            // even when the card's own metadata matches its readback.
            store.wrong_readback = Some((0, readback));
            assert!(!install_image(&mut store, &[3; 16]));
            let state = stored_state(&mut store);
            assert_eq!(state.current, 1);
            assert_eq!(state.previous, NONE);
            assert_eq!(state.trial, NONE);
            assert!(is(&mut store, &[2; 64]));
        }
    }

    #[test]
    fn rollback_distinguishes_no_previous_from_damage() {
        let mut first = Memory::new();
        assert!(install_image(&mut first, &[1; 32]));
        assert!(is(&mut first, &[1; 32]));
        assert!(confirm(&mut first));
        let before = first.files.get("state").unwrap().clone();
        assert_eq!(rollback_valid(&mut first), Err(RollbackError::NoPrevious));
        assert_eq!(first.files.get("state").unwrap(), &before);

        for damaged in [false, true] {
            let mut store = confirmed_pair();
            if damaged {
                store.files.get_mut("a.img").unwrap()[0] ^= 1;
            } else {
                store.files.remove("a.img");
            }
            let before = store.files.get("state").unwrap().clone();
            assert_eq!(rollback_valid(&mut store), Err(RollbackError::Card));
            assert_eq!(store.files.get("state").unwrap(), &before);
        }
        let mut unreadable = confirmed_pair();
        unreadable.read_error = Some(String::from("a.img"));
        let before = unreadable.files.get("state").unwrap().clone();
        assert_eq!(rollback_valid(&mut unreadable), Err(RollbackError::Card));
        assert_eq!(unreadable.files.get("state").unwrap(), &before);
    }

    #[test]
    fn rollback_refusal_and_failed_state_write_change_nothing() {
        let mut refused = confirmed_pair();
        let before = refused.files.get("state").unwrap().clone();
        assert_eq!(
            rollback(&mut refused, &mut [0; 256], |_, _| false),
            Err(RollbackError::Card)
        );
        assert_eq!(refused.files.get("state").unwrap(), &before);
        assert!(is(&mut refused, &[2; 64]));

        let mut failed = confirmed_pair();
        let before = failed.files.get("state").unwrap().clone();
        failed.fail_at(1);
        assert_eq!(rollback_valid(&mut failed), Err(RollbackError::Card));
        assert_eq!(failed.files.get("state").unwrap(), &before);
        assert!(is(&mut failed, &[2; 64]));
    }

    #[test]
    fn zero_state_works_but_invalid_or_unreadable_state_fails_closed() {
        let mut provisioned = Memory::new();
        provisioned
            .files
            .insert(String::from("state"), std::vec![0; 512]);
        assert!(install_image(&mut provisioned, &[1; 32]));

        let mut invalid = confirmed_pair();
        invalid.files.insert(String::from("state"), std::vec![1; 8]);
        assert_eq!(choose(&mut invalid, &mut [0; 256]), None);
        assert!(!install_image(&mut invalid, &[3; 16]));
        assert_eq!(rollback_valid(&mut invalid), Err(RollbackError::Card));
        invalid.files.insert(
            String::from("state"),
            State {
                current: 0,
                previous: 0,
                trial: NONE,
                tried: false,
            }
            .encode()
            .to_vec(),
        );
        assert_eq!(choose(&mut invalid, &mut [0; 256]), None);
        invalid.files.insert(String::from("state"), Vec::new());
        assert_eq!(choose(&mut invalid, &mut [0; 256]), None);
        invalid
            .files
            .insert(String::from("state"), std::vec![0; 513]);
        assert_eq!(choose(&mut invalid, &mut [0; 256]), None);

        let mut missing = Memory::new();
        missing.files.remove("state");
        assert_eq!(choose(&mut missing, &mut [0; 256]), None);
        assert!(!install_image(&mut missing, &[1; 32]));
        assert_eq!(rollback_valid(&mut missing), Err(RollbackError::Card));

        let mut unreadable = confirmed_pair();
        unreadable.read_error = Some(String::from("state"));
        assert_eq!(choose(&mut unreadable, &mut [0; 256]), None);
        assert!(!install_image(&mut unreadable, &[3; 16]));
        assert_eq!(rollback_valid(&mut unreadable), Err(RollbackError::Card));
    }
}
