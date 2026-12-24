//! The PC kernel-slot record and its power-loss state transitions.

use crate::block::{BlockDevice, Sector, SECTOR_SIZE};
use crate::fat32::{Fat32, Fat32Error};

pub const PATH: &str = "/MantOS/kernel/boot.st8";
pub const NEXT: &str = "/MantOS/kernel/next";
pub const FOLDERS: [&str; 7] = ["current", "fallback", "next", "a", "b", "c", "d"];
pub const STATE_STABLE: u8 = 1;
pub const STATE_STAGED: u8 = 2;
pub const STATE_RUNNING: u8 = 3;
pub const STATE_ROLLED_BACK: u8 = 4;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct State {
    pub sequence: u64,
    pub active: u8,
    pub fallback: u8,
    pub candidate: u8,
    pub trial: u8,
}

impl State {
    pub const fn stable(sequence: u64, active: u8, fallback: u8, candidate: u8) -> Self {
        Self { sequence, active, fallback, candidate, trial: STATE_STABLE }
    }

    pub fn encode(self) -> Sector {
        let mut sector = [0u8; SECTOR_SIZE];
        sector[0..8].copy_from_slice(b"MNTKST1\0");
        sector[8] = self.trial;
        sector[9..12].copy_from_slice(&[self.active, self.fallback, self.candidate]);
        sector[16..24].copy_from_slice(&self.sequence.to_le_bytes());
        let checksum = checksum(&sector[..32]);
        sector[32..36].copy_from_slice(&checksum.to_le_bytes());
        sector[510..512].copy_from_slice(&[0x55, 0xaa]);
        sector
    }

    pub fn decode(sector: &Sector) -> Option<Self> {
        if &sector[0..8] != b"MNTKST1\0" || sector[510..512] != [0x55, 0xaa] {
            return None;
        }
        let stored_checksum = u32::from_le_bytes(sector[32..36].try_into().ok()?);
        if checksum(&sector[..32]) != stored_checksum {
            return None;
        }
        let state = Self {
            trial: sector[8],
            active: sector[9],
            fallback: sector[10],
            candidate: sector[11],
            sequence: u64::from_le_bytes(sector[16..24].try_into().ok()?),
        };
        let slots = [state.active, state.fallback, state.candidate];
        let distinct = slots[0] != slots[1] && slots[0] != slots[2] && slots[1] != slots[2];
        if !distinct || slots.iter().any(|slot| *slot > 6) || state.active == 2 ||
            state.fallback == 2 || state.candidate < 3
            || !matches!(state.trial, STATE_STABLE | STATE_STAGED | STATE_RUNNING | STATE_ROLLED_BACK)
        {
            return None;
        }
        Some(state)
    }
}

fn checksum(bytes: &[u8]) -> u32 {
    let mut sum = 0x2166_6996u32;
    for &byte in bytes {
        sum = (sum ^ u32::from(byte)).wrapping_mul(0x0100_0193);
    }
    sum
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Selection {
    Active,
    Fallback,
    Candidate,
    Rollback,
    Legacy,
}

impl Selection {
    pub fn folder(self, state: State) -> Option<&'static str> {
        match self {
            Self::Active => Some(FOLDERS[state.active as usize]),
            Self::Fallback => Some(FOLDERS[state.fallback as usize]),
            Self::Candidate => Some(FOLDERS[state.candidate as usize]),
            Self::Rollback | Self::Legacy => None,
        }
    }
}

pub fn choose(state: Option<State>, next_exists: bool) -> (Selection, State, bool) {
    let Some(state) = state else {
        return (Selection::Active, State::stable(0, 0, 1, 3), false);
    };
    match state.trial {
        STATE_STABLE => (Selection::Active, state, false),
        STATE_STAGED if next_exists => (Selection::Candidate, state, true),
        STATE_RUNNING | STATE_ROLLED_BACK => (Selection::Rollback, state, true),
        _ => (Selection::Active, state, false),
    }
}

fn free_candidate(active: u8, fallback: u8) -> Option<u8> {
    (3..=6).find(|slot| *slot != active && *slot != fallback)
}

pub fn commit(state: State) -> Option<State> {
    if state.trial != STATE_RUNNING {
        return None;
    }
    let active = state.candidate;
    let fallback = state.active;
    let candidate = if state.fallback >= 3 && state.fallback != active && state.fallback != fallback {
        state.fallback
    } else {
        free_candidate(active, fallback)?
    };
    Some(State::stable(
        state.sequence.wrapping_add(1),
        active,
        fallback,
        candidate,
    ))
}

pub fn rollback(state: State) -> Option<State> {
    if !matches!(state.trial, STATE_STAGED | STATE_RUNNING | STATE_ROLLED_BACK) {
        return None;
    }
    Some(State::stable(
        state.sequence.wrapping_add(1),
        state.active,
        state.fallback,
        state.candidate,
    ))
}

pub fn stage(state: State, candidate: u8) -> Option<State> {
    if state.trial != STATE_STABLE || candidate < 3 || candidate > 6 ||
        candidate == state.active || candidate == state.fallback {
        return None;
    }
    Some(State {
        sequence: state.sequence.wrapping_add(1),
        candidate,
        trial: STATE_STAGED,
        ..state
    })
}

pub fn begin(state: State) -> Option<State> {
    (state.trial == STATE_STAGED).then_some(State {
        sequence: state.sequence.wrapping_add(1),
        trial: STATE_RUNNING,
        ..state
    })
}

pub fn write_state<B: BlockDevice>(fat: &mut Fat32<B>, state: State) -> Result<(), Fat32Error> {
    fat.write_file_sector(PATH, &state.encode())
}

pub fn read_state<B: BlockDevice>(fat: &mut Fat32<B>) -> Option<State> {
    let mut sector = [0u8; SECTOR_SIZE];
    let length = fat.read_file(PATH, &mut sector).ok()?;
    (length == SECTOR_SIZE).then(|| State::decode(&sector)).flatten()
}

pub fn copy_slot<B: BlockDevice>(fat: &mut Fat32<B>, from: u8, to: u8) -> Result<(), Fat32Error> {
    let destination = FOLDERS[to as usize];
    let mut directory = [0u8; 40];
    let directory = slot_path(&mut directory, destination, "");
    let directory = directory.strip_suffix('/').unwrap_or(directory);
    if !fat.directory_exists(directory) {
        fat.create_directory(directory)?;
    }
    for name in ["set.yml", "kernel.sys"] {
        let mut source = [0u8; 40];
        let mut target = [0u8; 40];
        let source = slot_path(&mut source, FOLDERS[from as usize], name);
        let target = slot_path(&mut target, destination, name);
        fat.copy_file(source, target)?;
    }
    fat.device_mut().flush().map_err(Fat32Error::Device)
}

fn slot_path<'a>(output: &'a mut [u8; 40], folder: &str, name: &str) -> &'a str {
    let prefix = b"/MantOS/kernel/";
    let length = prefix.len() + folder.len() + 1 + name.len();
    if length >= output.len() {
        return "";
    }
    output[..prefix.len()].copy_from_slice(prefix);
    let mut at = prefix.len();
    output[at..at + folder.len()].copy_from_slice(folder.as_bytes());
    at += folder.len();
    output[at] = b'/';
    at += 1;
    output[at..at + name.len()].copy_from_slice(name.as_bytes());
    at += name.len();
    output[at] = 0;
    core::str::from_utf8(&output[..at]).unwrap_or("")
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    #[test]
    fn transitions_preserve_active_and_fallback() {
        let old = State::stable(10, 0, 1, 3);
        let staged = stage(old, 3).unwrap();
        let running = begin(staged).unwrap();
        assert_eq!(choose(Some(staged), true).0, Selection::Candidate);
        assert_eq!(choose(Some(running), true).0, Selection::Rollback);
        let committed = commit(running).unwrap();
        assert_eq!((committed.active, committed.fallback), (3, 0));
        assert_eq!(choose(Some(committed), false).0, Selection::Active);
        let failed = rollback(running).unwrap();
        assert_eq!(failed.active, 0);
        assert_eq!(failed.fallback, 1);
    }

    #[test]
    fn torn_or_invalid_records_are_rejected() {
        let state = State::stable(9, 0, 1, 3);
        let encoded = state.encode();
        assert_eq!(State::decode(&encoded), Some(state));
        for index in [0, 8, 16, 31, 32] {
            let mut damaged = encoded;
            damaged[index] ^= 1;
            assert_eq!(State::decode(&damaged), None);
        }
    }
}
