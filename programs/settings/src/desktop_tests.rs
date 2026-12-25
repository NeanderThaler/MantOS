use std::collections::BTreeMap;
use std::string::{String, ToString};

use super::desktop::{load, save, DesktopError, ScreenSize, PATH};
use super::{Error, Files, CAPACITY};

const OLD: &str = "/DESKTOP.CFG";
const OLD_LOWER: &str = "/desktop.cfg";

#[derive(Default)]
struct Memory {
    files: BTreeMap<String, String>,
    reads: usize,
    writes: usize,
    deletes: usize,
    fail_read: bool,
    fail_write: bool,
}

impl Memory {
    fn with(path: &str, text: &str) -> Self {
        let mut memory = Self::default();
        memory.files.insert(path.into(), text.into());
        memory
    }
}

impl Files for Memory {
    fn read(&mut self, path: &str, output: &mut [u8]) -> Result<Option<usize>, ()> {
        self.reads += 1;
        if self.fail_read {
            return Err(());
        }
        let Some(text) = self.files.get(path) else {
            return Ok(None);
        };
        let length = text.len().min(output.len());
        output[..length].copy_from_slice(&text.as_bytes()[..length]);
        Ok(Some(text.len()))
    }

    fn write(&mut self, path: &str, content: &[u8]) -> bool {
        self.writes += 1;
        if self.fail_write {
            return false;
        }
        self.files
            .insert(path.into(), String::from_utf8(content.to_vec()).unwrap());
        true
    }

    fn delete(&mut self, path: &str) -> bool {
        self.deletes += 1;
        self.files.remove(path).is_some()
    }
}

fn size(width: u32, height: u32) -> ScreenSize {
    ScreenSize { width, height }
}

#[test]
fn load_reads_the_pair_from_one_modern_document() {
    let old = "# keep\r\nscreen:\r\n  width: 1920 # columns\r\n  height: 1080\r\ncolor: red\r\n";
    let mut memory = Memory::with(PATH, old);
    assert_eq!(load(&mut memory), Ok(Some(size(1920, 1080))));
    assert_eq!(memory.reads, 1);
    assert_eq!(memory.files[PATH], old);
}

#[test]
fn load_uses_legacy_files_only_when_modern_file_is_absent() {
    let mut memory = Memory::default();
    memory.files.insert(
        OLD_LOWER.into(),
        "# size\r\nresolution = 1280 x 720 \r\n".into(),
    );
    assert_eq!(load(&mut memory), Ok(Some(size(1280, 720))));
    assert_eq!(memory.reads, 3);

    let mut memory = Memory::default();
    assert_eq!(load(&mut memory), Ok(None));
    assert_eq!(memory.reads, 3);

    let mut memory = Memory::with(PATH, "screen:\n  width: 1920\n  height: 1080\n");
    memory
        .files
        .insert(OLD.into(), "resolution=800x600\n".into());
    assert_eq!(load(&mut memory), Ok(Some(size(1920, 1080))));
    assert_eq!(memory.reads, 1);
}

#[test]
fn load_rejects_incomplete_invalid_and_oversized_modern_documents() {
    for old in [
        "screen:\n  width: 1920\n",
        "screen:\n  width: big\n  height: 600\n",
        "screen:\n  width: 1920\n  height: big\n",
        "screen: [1920, 1080]\n",
    ] {
        let mut memory = Memory::with(PATH, old);
        assert!(load(&mut memory).is_err(), "{old}");
        assert_eq!(memory.reads, 1);
    }

    let oversized = "#".repeat(CAPACITY + 1);
    let mut memory = Memory::with(PATH, &oversized);
    assert!(matches!(
        load(&mut memory),
        Err(DesktopError::Settings(Error::TooLong(PATH)))
    ));
    assert_eq!(memory.reads, 1);
}

#[test]
fn modern_reader_preserves_existing_u32_values() {
    for (text, expected) in [
        ("screen:\n  width: 799\n  height: 600\n", size(799, 600)),
        ("screen:\n  width: 2561\n  height: 1601\n", size(2561, 1601)),
        ("screen:\n  width: 0\n  height: 0\n", size(0, 0)),
        (
            "screen:\n  width: 4294967295\n  height: 1\n",
            size(u32::MAX, 1),
        ),
    ] {
        let mut memory = Memory::with(PATH, text);
        assert_eq!(load(&mut memory), Ok(Some(expected)));
    }
}

#[test]
fn save_changes_both_values_in_one_file_operation_and_preserves_source() {
    let old =
        "# keep\r\nscreen:\r\n  height: '1200' # rows\r\n  width: 1000 # columns\r\ncolor: red\r\n";
    let new =
        "# keep\r\nscreen:\r\n  height: 1080 # rows\r\n  width: 1920 # columns\r\ncolor: red\r\n";
    let mut memory = Memory::with(PATH, old);
    save(&mut memory, size(1920, 1080)).unwrap();
    assert_eq!(memory.files[PATH], new);
    assert_eq!(memory.writes, 1);
    assert_eq!(memory.deletes, 0);
    assert_eq!(load(&mut memory), Ok(Some(size(1920, 1080))));
}

#[test]
fn save_replaces_an_existing_out_of_catalog_u32_pair() {
    let old = "screen:\n  width: 1\n  height: 2\n";
    let mut memory = Memory::with(PATH, old);
    save(&mut memory, size(1920, 1080)).unwrap();
    assert_eq!(load(&mut memory), Ok(Some(size(1920, 1080))));
    assert!(!memory.files[PATH].contains("width: 1\n"));
}

#[test]
fn save_creates_a_complete_pair_without_partial_writes() {
    let mut memory = Memory::default();
    save(&mut memory, size(1280, 720)).unwrap();
    assert_eq!(memory.writes, 1);
    assert_eq!(load(&mut memory), Ok(Some(size(1280, 720))));
    let text = &memory.files[PATH];
    assert!(text.contains("screen:"));
    assert!(text.contains("width: 1280"));
    assert!(text.contains("height: 720"));
}

#[test]
fn invalid_pairs_and_backend_failures_do_not_write_values() {
    for invalid in [
        size(799, 600),
        size(1920, 599),
        size(2561, 1080),
        size(1920, 1601),
    ] {
        let mut memory = Memory::with(PATH, "screen:\n  width: 1000\n  height: 1000\n");
        let error = save(&mut memory, invalid).unwrap_err();
        let rendered = error.to_string();
        assert!(!rendered.contains(&invalid.width.to_string()));
        assert!(!rendered.contains(&invalid.height.to_string()));
        assert_eq!(memory.writes, 0);
        assert_eq!(
            memory.files[PATH],
            "screen:\n  width: 1000\n  height: 1000\n"
        );
    }

    let old = "screen:\n  width: 1000\n  height: 1000\n";
    let mut memory = Memory::with(PATH, old);
    memory.fail_write = true;
    assert!(matches!(
        save(&mut memory, size(1920, 1080)),
        Err(DesktopError::Settings(Error::Write(PATH)))
    ));
    assert_eq!(memory.writes, 1);
    assert_eq!(memory.files[PATH], old);
}

#[test]
fn read_errors_are_not_silently_replaced_by_legacy_values() {
    let mut memory = Memory::with(PATH, "screen:\n  width: 1920\n  height: 1080\n");
    memory.fail_read = true;
    assert!(matches!(
        load(&mut memory),
        Err(DesktopError::Settings(Error::Read(PATH)))
    ));
    assert_eq!(memory.reads, 1);
}

#[test]
fn legacy_parser_preserves_existing_unbounded_u32_reads() {
    let mut memory = Memory::default();
    memory
        .files
        .insert(OLD.into(), "resolution=799x600\n".into());
    assert_eq!(load(&mut memory), Ok(Some(size(799, 600))));
    memory.files.remove(OLD);
    memory
        .files
        .insert(OLD_LOWER.into(), "resolution=4294967295x1\n".into());
    assert_eq!(load(&mut memory), Ok(Some(size(u32::MAX, 1))));
    memory
        .files
        .insert(OLD_LOWER.into(), "resolution=4294967296x1\n".into());
    assert_eq!(load(&mut memory), Ok(None));
}

#[test]
fn save_refuses_an_existing_half_pair_without_writing() {
    let old = "screen:\n  width: 1000\n";
    let mut memory = Memory::with(PATH, old);
    assert!(matches!(
        save(&mut memory, size(1920, 1080)),
        Err(DesktopError::InvalidPair)
    ));
    assert_eq!(memory.files[PATH], old);
    assert_eq!(memory.writes, 0);
}

#[test]
fn error_text_does_not_include_document_values() {
    let mut memory = Memory::with(PATH, "screen:\n  width: SUPER-SECRET\n  height: 1080\n");
    let error = load(&mut memory).unwrap_err();
    let rendered = error.to_string();
    assert!(!rendered.contains("SUPER-SECRET"));
    assert!(!rendered.contains("1080"));
}
