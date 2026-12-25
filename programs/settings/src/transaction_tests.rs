use std::collections::BTreeMap;
use std::string::String;
use std::vec;
use std::vec::Vec;

use super::transaction::{Recovery, Transaction, TransactionBackend, TransactionError};

const TARGET: &str = "/MantOS/conf/test.yml";
const DATA_TEMP: &str = "/MantOS/conf/test.yml.tmp";
const PRIMARY: &str = "/MantOS/conf/test.yml.txn";
const BACKUP: &str = "/MantOS/conf/test.yml.txn.bak";
const OLD: &[u8] = b"old complete document\n";
const NEW: &[u8] = b"new complete document\n";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CrashPoint {
    BeforeDataTempWrite,
    AfterDataTempWrite,
    AfterDataTempSync,
    AfterDataRename,
    AfterDataDirectorySync,
    BeforeRemoveTarget,
    AfterRemoveTarget,
    AfterDeleteDirectorySync,
}

#[derive(Default)]
struct Memory {
    files: BTreeMap<String, Vec<u8>>,
    operations: usize,
    crash_after: Option<usize>,
    crash_at: Option<CrashPoint>,
    crashed: bool,
    data_renamed: bool,
    removed_target: bool,
    fail_read: bool,
}

impl Memory {
    fn with_old() -> Self {
        let mut memory = Self::default();
        memory.files.insert(TARGET.into(), OLD.to_vec());
        memory
    }

    fn before(&mut self, point: CrashPoint) -> Result<(), ()> {
        if self.crash_at == Some(point) && !self.crashed {
            self.crashed = true;
            return Err(());
        }
        Ok(())
    }

    fn after(&mut self, point: Option<CrashPoint>) -> Result<(), ()> {
        self.operations += 1;
        if self.crash_after == Some(self.operations) {
            return Err(());
        }
        if point.is_some() && self.crash_at == point && !self.crashed {
            self.crashed = true;
            return Err(());
        }
        Ok(())
    }

    fn target(&self) -> Vec<u8> {
        self.files.get(TARGET).cloned().unwrap_or_default()
    }
}

impl TransactionBackend for Memory {
    fn read(&mut self, path: &str, output: &mut [u8]) -> Result<Option<usize>, ()> {
        if self.fail_read {
            return Err(());
        }
        let Some(bytes) = self.files.get(path) else {
            return Ok(None);
        };
        let length = bytes.len().min(output.len());
        output[..length].copy_from_slice(&bytes[..length]);
        Ok(Some(bytes.len()))
    }

    fn write_temp(&mut self, path: &str, content: &[u8]) -> Result<(), ()> {
        if path == DATA_TEMP {
            self.before(CrashPoint::BeforeDataTempWrite)?;
        }
        self.files.insert(path.into(), content.to_vec());
        self.after((path == DATA_TEMP).then_some(CrashPoint::AfterDataTempWrite))
    }

    fn sync(&mut self, path: &str) -> Result<(), ()> {
        self.after((path == DATA_TEMP).then_some(CrashPoint::AfterDataTempSync))
    }

    fn atomic_rename(&mut self, from: &str, to: &str) -> Result<(), ()> {
        let bytes = self.files.remove(from).ok_or(())?;
        self.files.insert(to.into(), bytes);
        if from == DATA_TEMP {
            self.data_renamed = true;
        }
        self.after((from == DATA_TEMP).then_some(CrashPoint::AfterDataRename))
    }

    fn sync_directory(&mut self, _directory: &str) -> Result<(), ()> {
        let point = if self.removed_target {
            self.removed_target = false;
            Some(CrashPoint::AfterDeleteDirectorySync)
        } else {
            let point = self
                .data_renamed
                .then_some(CrashPoint::AfterDataDirectorySync);
            self.data_renamed = false;
            point
        };
        self.after(point)
    }

    fn remove(&mut self, path: &str) -> Result<bool, ()> {
        if path == TARGET {
            self.before(CrashPoint::BeforeRemoveTarget)?;
        }
        let removed = self.files.remove(path).is_some();
        if path == TARGET {
            self.removed_target = true;
        }
        self.after((path == TARGET).then_some(CrashPoint::AfterRemoveTarget))?;
        Ok(removed)
    }
}

fn validate_new(bytes: &[u8]) -> bool {
    bytes == OLD || bytes == NEW
}

fn commit(memory: &mut Memory) -> Result<(), TransactionError> {
    Transaction::new(memory).commit(TARGET, Some(NEW), &validate_new)
}

fn recover(memory: &mut Memory) -> Result<Recovery, TransactionError> {
    Transaction::new(memory).recover(TARGET)
}

#[test]
fn successful_transaction_replaces_target_and_cleans_journals() {
    let mut memory = Memory::with_old();
    commit(&mut memory).unwrap();
    assert_eq!(memory.target(), NEW);
    assert!(!memory.files.contains_key(DATA_TEMP));
    assert!(!memory.files.contains_key(PRIMARY));
    assert!(!memory.files.contains_key(BACKUP));
    assert_eq!(recover(&mut memory), Ok(Recovery::NotRunning));

    let mut memory = Memory::default();
    commit(&mut memory).unwrap();
    assert_eq!(memory.target(), NEW);
    Transaction::new(&mut memory)
        .commit(TARGET, None, &validate_new)
        .unwrap();
    assert!(!memory.files.contains_key(TARGET));
}

#[test]
fn invalid_document_is_refused_before_any_backend_mutation() {
    let mut memory = Memory::with_old();
    let error = Transaction::new(&mut memory)
        .commit(TARGET, Some(b"invalid"), &validate_new)
        .unwrap_err();
    assert_eq!(error, TransactionError::InvalidDocument);
    assert_eq!(memory.target(), OLD);
    assert_eq!(memory.operations, 0);
}

#[test]
fn damaged_old_document_is_not_accepted_as_a_transaction_baseline() {
    let mut memory = Memory::with_old();
    memory
        .files
        .insert(TARGET.into(), b"damaged old document".to_vec());
    assert_eq!(commit(&mut memory), Err(TransactionError::InvalidDocument));
    assert_eq!(memory.target(), b"damaged old document");
    assert_eq!(memory.operations, 0);
}

#[test]
fn backup_recovery_survives_a_crash_during_journal_cleanup() {
    let mut memory = Memory::with_old();
    memory.crash_after = Some(9);
    assert!(commit(&mut memory).is_err());
    memory.crash_after = None;
    assert!(memory.files.contains_key(PRIMARY));
    assert!(memory.files.contains_key(BACKUP));
    memory.files.insert(PRIMARY.into(), b"damaged".to_vec());

    memory.operations = 0;
    memory.crash_after = Some(4);
    assert_eq!(recover(&mut memory), Err(TransactionError::Backend));
    memory.crash_after = None;
    assert!(!memory.files.contains_key(PRIMARY));
    assert!(memory.files.contains_key(BACKUP));
    assert_eq!(recover(&mut memory), Ok(Recovery::Old));
    assert_eq!(memory.target(), OLD);
    assert!(!memory.files.contains_key(BACKUP));
    assert_eq!(recover(&mut memory), Ok(Recovery::NotRunning));
}

#[test]
fn crash_before_and_after_temp_write_recovers_old_or_new() {
    for point in [
        CrashPoint::BeforeDataTempWrite,
        CrashPoint::AfterDataTempWrite,
    ] {
        let mut memory = Memory::with_old();
        memory.crash_at = Some(point);
        assert!(commit(&mut memory).is_err());
        memory.crash_at = None;
        let result = recover(&mut memory).unwrap();
        assert!(matches!(
            result,
            Recovery::Old | Recovery::New | Recovery::NotRunning
        ));
        assert!(memory.target() == OLD || memory.target() == NEW);
        assert_eq!(recover(&mut memory), Ok(Recovery::NotRunning));
    }
}

#[test]
fn crash_after_flush_rename_and_directory_sync_recovers_complete_versions() {
    for point in [
        CrashPoint::AfterDataTempSync,
        CrashPoint::AfterDataRename,
        CrashPoint::AfterDataDirectorySync,
    ] {
        let mut memory = Memory::with_old();
        memory.crash_at = Some(point);
        assert!(commit(&mut memory).is_err());
        memory.crash_at = None;
        let result = recover(&mut memory).unwrap();
        assert!(matches!(
            result,
            Recovery::Old | Recovery::New | Recovery::NotRunning
        ));
        assert!(memory.target() == OLD || memory.target() == NEW);
        assert_eq!(recover(&mut memory), Ok(Recovery::NotRunning));
    }
}

#[test]
fn crash_at_every_operation_restores_old_or_new_and_repeat_recovery_is_stable() {
    let mut saw_old = false;
    let mut saw_new = false;
    for crash_after in 1..=140 {
        let mut memory = Memory::with_old();
        memory.crash_after = Some(crash_after);
        let _ = commit(&mut memory);
        memory.crash_after = None;
        let _ = recover(&mut memory).unwrap();
        let target = memory.target();
        assert!(target == OLD || target == NEW, "crash point {crash_after}");
        saw_old |= target == OLD;
        saw_new |= target == NEW;
        let before = target.clone();
        assert_eq!(recover(&mut memory), Ok(Recovery::NotRunning));
        assert_eq!(memory.target(), before);
    }
    assert!(saw_old && saw_new);
}

#[test]
fn crash_during_target_removal_recovers_old_or_absent() {
    for point in [
        CrashPoint::BeforeRemoveTarget,
        CrashPoint::AfterRemoveTarget,
        CrashPoint::AfterDeleteDirectorySync,
    ] {
        let mut memory = Memory::with_old();
        memory.crash_at = Some(point);
        assert!(Transaction::new(&mut memory)
            .commit(TARGET, None, &validate_new)
            .is_err());
        memory.crash_at = None;
        let result = recover(&mut memory).unwrap();
        assert!(matches!(
            result,
            Recovery::Old | Recovery::New | Recovery::NotRunning
        ));
        assert!(memory.target() == OLD || memory.target().is_empty());
        assert_eq!(recover(&mut memory), Ok(Recovery::NotRunning));
    }
}

#[test]
fn crash_at_every_delete_operation_recovers_old_or_absent() {
    let mut saw_old = false;
    let mut saw_new = false;
    for crash_after in 1..=160 {
        let mut memory = Memory::with_old();
        commit(&mut memory).unwrap();
        memory.files.insert(TARGET.into(), OLD.to_vec());
        memory.crash_after = Some(crash_after);
        let _ = Transaction::new(&mut memory).commit(TARGET, None, &validate_new);
        memory.crash_after = None;
        let _ = recover(&mut memory).unwrap();
        let target = memory.target();
        assert!(
            target == OLD || target.is_empty(),
            "crash point {crash_after}"
        );
        saw_old |= target == OLD;
        saw_new |= target.is_empty();
        assert_eq!(recover(&mut memory), Ok(Recovery::NotRunning));
    }
    assert!(saw_old && saw_new);
}

#[test]
fn damaged_temp_and_target_are_restored_from_the_old_journal() {
    let mut memory = Memory::with_old();
    memory.crash_at = Some(CrashPoint::AfterDataTempWrite);
    assert!(commit(&mut memory).is_err());
    memory.crash_at = None;
    memory
        .files
        .insert(TARGET.into(), b"damaged target".to_vec());
    memory
        .files
        .insert(DATA_TEMP.into(), b"damaged temp".to_vec());
    assert_eq!(recover(&mut memory), Ok(Recovery::Old));
    assert_eq!(memory.target(), OLD);
    assert_eq!(recover(&mut memory), Ok(Recovery::NotRunning));
}

#[test]
fn one_damaged_journal_copy_is_not_fatal_but_two_are() {
    let mut memory = Memory::with_old();
    memory.crash_at = Some(CrashPoint::AfterDataTempWrite);
    assert!(commit(&mut memory).is_err());
    memory.crash_at = None;
    memory.files.insert(PRIMARY.into(), b"damaged".to_vec());
    assert_eq!(recover(&mut memory), Ok(Recovery::Old));
    assert_eq!(memory.target(), OLD);

    let mut memory = Memory::with_old();
    memory.crash_at = Some(CrashPoint::AfterDataTempWrite);
    assert!(commit(&mut memory).is_err());
    memory.crash_at = None;
    memory.files.insert(PRIMARY.into(), b"damaged".to_vec());
    memory.files.insert(BACKUP.into(), b"damaged".to_vec());
    assert_eq!(recover(&mut memory), Err(TransactionError::JournalDamaged));
    assert_eq!(memory.target(), OLD);
}

#[test]
fn read_errors_are_not_treated_as_missing_or_damaged_documents() {
    let mut memory = Memory::with_old();
    memory.crash_at = Some(CrashPoint::AfterDataTempWrite);
    assert!(commit(&mut memory).is_err());
    memory.crash_at = None;
    memory.fail_read = true;
    assert_eq!(recover(&mut memory), Err(TransactionError::Backend));
    assert_eq!(memory.target(), OLD);
    memory.fail_read = false;
    assert_eq!(recover(&mut memory), Ok(Recovery::Old));
    assert_eq!(memory.target(), OLD);
}

#[test]
fn invalid_paths_and_oversized_documents_do_not_write() {
    let mut memory = Memory::with_old();
    assert_eq!(
        Transaction::new(&mut memory).commit("", Some(NEW), &validate_new),
        Err(TransactionError::InvalidPath)
    );
    let oversized = vec![b'x'; super::CAPACITY + 1];
    assert_eq!(
        Transaction::new(&mut memory).commit(TARGET, Some(&oversized), &|_| true),
        Err(TransactionError::TooLong)
    );
    assert_eq!(memory.target(), OLD);
    assert_eq!(memory.operations, 0);
}

#[test]
fn backend_errors_are_reported_without_claiming_concrete_atomicity() {
    let mut memory = Memory::with_old();
    memory.crash_after = Some(1);
    assert_eq!(commit(&mut memory), Err(TransactionError::Backend));
    memory.crash_after = None;
    let _ = recover(&mut memory).unwrap();
    assert!(memory.target() == OLD || memory.target() == NEW);
}
