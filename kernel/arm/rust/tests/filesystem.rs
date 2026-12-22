use std::collections::BTreeMap;
use std::vec::Vec;

use mantos_arm_smoke::filesystem::{FileLogWriter, WritableFileSystem};
use mantos_core::log::{LogSink, Record};
use mantos_core::Diagnostic;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum FakeError {
    NoSpace,
}

#[derive(Default)]
struct FakeFileSystem {
    files: BTreeMap<String, Vec<u8>>,
    append_calls: usize,
    fail_next: Option<FakeError>,
}

impl WritableFileSystem for FakeFileSystem {
    type Error = FakeError;

    fn append_file(&mut self, path: &str, bytes: &[u8]) -> Result<(), Self::Error> {
        self.append_calls += 1;
        if let Some(error) = self.fail_next.take() {
            return Err(error);
        }
        self.files
            .entry(path.to_owned())
            .or_default()
            .extend_from_slice(bytes);
        Ok(())
    }
}

#[test]
fn appends_complete_slices_and_reuses_a_path() {
    let backend = FakeFileSystem::default();
    let mut writer = FileLogWriter::new(backend, "/diagnostics.log");

    assert_eq!(writer.path(), "/diagnostics.log");
    assert_eq!(Diagnostic::write(&mut writer, b"first"), Ok(5));
    assert_eq!(Diagnostic::write(&mut writer, b"+second"), Ok(7));

    let backend = writer.into_inner();
    assert_eq!(backend.append_calls, 2);
    assert_eq!(
        backend.files.get("/diagnostics.log").map(Vec::as_slice),
        Some(&b"first+second"[..])
    );
}

#[test]
fn empty_write_returns_zero_without_touching_the_filesystem() {
    let backend = FakeFileSystem {
        fail_next: Some(FakeError::NoSpace),
        ..FakeFileSystem::default()
    };
    let mut writer = FileLogWriter::new(backend, "/diagnostics.log");

    assert_eq!(Diagnostic::write(&mut writer, b""), Ok(0));
    let backend = writer.backend();
    assert_eq!(backend.append_calls, 0);
    assert!(backend.files.is_empty());
    assert_eq!(backend.fail_next, Some(FakeError::NoSpace));
}

#[test]
fn propagates_the_exact_backend_error() {
    let backend = FakeFileSystem {
        fail_next: Some(FakeError::NoSpace),
        ..FakeFileSystem::default()
    };
    let mut writer = FileLogWriter::new(backend, "/diagnostics.log");

    assert_eq!(
        Diagnostic::write(&mut writer, b"record"),
        Err(FakeError::NoSpace)
    );
}

#[test]
fn preserves_previous_bytes_when_an_append_fails() {
    let mut writer = FileLogWriter::new(FakeFileSystem::default(), "/diagnostics.log");
    assert_eq!(Diagnostic::write(&mut writer, b"before"), Ok(6));
    writer.backend_mut().fail_next = Some(FakeError::NoSpace);

    assert_eq!(
        Diagnostic::write(&mut writer, b"after"),
        Err(FakeError::NoSpace)
    );
    assert_eq!(
        writer
            .backend()
            .files
            .get("/diagnostics.log")
            .map(Vec::as_slice),
        Some(&b"before"[..])
    );
}

#[test]
fn log_sink_writes_a_decodable_record_through_the_adapter() {
    let record = Record::new(7, 42, 3, 1_000, 0, "boot ok").unwrap();
    let mut buffer = [0; 128];
    let mut sink = LogSink::new(FileLogWriter::new(
        FakeFileSystem::default(),
        "/diagnostics.log",
    ));

    let length = sink.write_record(record, &mut buffer).unwrap();
    assert_eq!(length, record.encoded_len());

    let backend = sink.into_inner().into_inner();
    assert_eq!(backend.append_calls, 1);
    let stored = backend.files.get("/diagnostics.log").unwrap();
    assert_eq!(&stored[..], &buffer[..length]);
    assert_eq!(Record::decode(stored).unwrap(), record);
}
