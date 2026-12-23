//! The system password in `/MantOS/conf/password.yml`, which protects every way into the
//! machine over the network.

use core::fmt::Write;

use crate::yaml::{self, Value};

#[path = "../../../kernel/shared/src/sha256.rs"]
mod sha256;

pub const PATH: &str = "/MantOS/conf/password.yml";
const FOLDERS: [&str; 2] = ["/MantOS", "/MantOS/conf"];
const ALGORITHM: &str = "pbkdf2-sha256";
/// One check takes about a quarter of a second on the Raspberry Pi.
const ITERATIONS: u32 = 20_000;
pub const MIN_LENGTH: usize = 8;
pub const MAX_LENGTH: usize = 128;
const FILE_CAPACITY: usize = 256;

/// Wrong passwords in a row until nobody can log in for a while.
const MAX_FAILURES: u32 = 5;
const LOCK_TICKS: u64 = 1000;

/// The content of the file. The password itself is not in it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Record {
    iterations: u32,
    salt: [u8; 16],
    hash: [u8; 32],
}

impl Record {
    fn new(password: &[u8], salt: [u8; 16], iterations: u32) -> Self {
        let hash = sha256::pbkdf2(password, &salt, iterations);
        Self {
            iterations,
            salt,
            hash,
        }
    }

    fn parse(text: &str) -> Option<Self> {
        let (mut algorithm, mut iterations, mut salt, mut hash) = (None, None, None, None);
        yaml::read(text, &mut |path, value| {
            let ([name], Value::Text(value)) = (path, value) else {
                return false;
            };
            match *name {
                "algorithm" => algorithm = Some(value),
                "iterations" => iterations = value.parse().ok(),
                "salt" => salt = from_hex(value),
                "hash" => hash = from_hex(value),
                _ => return false,
            }
            true
        })
        .ok()?;
        let iterations = iterations.filter(|count| (1000..=1_000_000).contains(count))?;
        (algorithm? == ALGORITHM).then_some(Self {
            iterations,
            salt: salt?,
            hash: hash?,
        })
    }

    /// Takes long on purpose.
    pub fn accepts(&self, password: &[u8]) -> bool {
        (MIN_LENGTH..=MAX_LENGTH).contains(&password.len())
            && equal(
                &Self::new(password, self.salt, self.iterations).hash,
                &self.hash,
            )
    }
}

fn from_hex<const LENGTH: usize>(text: &str) -> Option<[u8; LENGTH]> {
    let digits = text.as_bytes();
    if digits.len() != LENGTH * 2 {
        return None;
    }
    let mut bytes = [0; LENGTH];
    for (byte, pair) in bytes.iter_mut().zip(digits.chunks_exact(2)) {
        let digit = |digit: u8| char::from(digit).to_digit(16);
        *byte = (digit(pair[0])? << 4 | digit(pair[1])?) as u8;
    }
    Some(bytes)
}

/// Takes the same time wherever the difference is.
pub fn equal(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    for (left, right) in left.iter().zip(right) {
        difference |= usize::from(left ^ right);
    }
    core::hint::black_box(difference) == 0
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoadError {
    Missing,
    /// The file is damaged. Nobody may log in then.
    Invalid,
}

impl LoadError {
    /// What a service says when it cannot start.
    pub const fn message(self) -> &'static str {
        match self {
            Self::Missing => "no system password; set one with passwd",
            Self::Invalid => "password.yml is damaged; delete it, then set a password with passwd",
        }
    }
}

pub fn load() -> Result<Record, LoadError> {
    if !crate::file_exists(PATH) {
        return Err(LoadError::Missing);
    }
    let mut bytes = [0; FILE_CAPACITY];
    crate::read_file_range(PATH, 0, &mut bytes)
        .and_then(|length| core::str::from_utf8(&bytes[..length]).ok())
        .and_then(Record::parse)
        .ok_or(LoadError::Invalid)
}

struct Text {
    bytes: [u8; FILE_CAPACITY],
    length: usize,
}

impl Write for Text {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.length + text.len();
        let space = self
            .bytes
            .get_mut(self.length..end)
            .ok_or(core::fmt::Error)?;
        space.copy_from_slice(text.as_bytes());
        self.length = end;
        Ok(())
    }
}

fn write_record(text: &mut Text, record: &Record) -> core::fmt::Result {
    write!(
        text,
        "algorithm: {ALGORITHM}\niterations: {}\nsalt: ",
        record.iterations
    )?;
    for byte in record.salt {
        write!(text, "{byte:02x}")?;
    }
    write!(text, "\nhash: ")?;
    for byte in record.hash {
        write!(text, "{byte:02x}")?;
    }
    text.write_str("\n")
}

/// Sets the password. Fails if it has a wrong length, or if the file cannot be written.
pub fn store(password: &[u8]) -> bool {
    let mut salt = [0; 16];
    if !(MIN_LENGTH..=MAX_LENGTH).contains(&password.len()) || !crate::random(&mut salt) {
        return false;
    }
    for folder in FOLDERS {
        if !crate::path_is_directory(folder) && !crate::make_directory(folder) {
            return false;
        }
    }
    let mut text = Text {
        bytes: [0; FILE_CAPACITY],
        length: 0,
    };
    write_record(&mut text, &Record::new(password, salt, ITERATIONS)).is_ok()
        && crate::write_file(PATH, &text.bytes[..text.length])
}

/// A password while somebody types it.
pub struct Entry {
    bytes: [u8; MAX_LENGTH],
    /// Larger than the space if the password is too long.
    length: usize,
}

impl Entry {
    pub const fn new() -> Self {
        Self {
            bytes: [0; MAX_LENGTH],
            length: 0,
        }
    }

    pub fn push(&mut self, character: char) {
        for &byte in character.encode_utf8(&mut [0; 4]).as_bytes() {
            if let Some(place) = self.bytes.get_mut(self.length) {
                *place = byte;
            }
            self.length = self.length.saturating_add(1);
        }
    }

    /// Removes the last character.
    pub fn backspace(&mut self) {
        while self.length > 0 {
            self.length -= 1;
            let continues = self
                .bytes
                .get(self.length)
                .is_some_and(|byte| byte & 0xc0 == 0x80);
            if !continues {
                break;
            }
        }
    }

    /// Returns what was typed, or nothing if it is too short or too long.
    pub fn get(&self) -> Option<&[u8]> {
        self.bytes
            .get(..self.length)
            .filter(|password| password.len() >= MIN_LENGTH)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthResult {
    Ok,
    Unauthorized,
    Locked,
}

/// Counts wrong passwords, and refuses all of them for a while after too many.
pub struct Login {
    failures: u32,
    locked_until: u64,
}

impl Login {
    pub const fn new() -> Self {
        Self {
            failures: 0,
            locked_until: 0,
        }
    }

    pub fn locked(&self, now: u64) -> bool {
        now < self.locked_until
    }

    /// Seconds until the next try.
    pub fn retry_after(&self, now: u64) -> u64 {
        self.locked_until.saturating_sub(now).div_ceil(100)
    }

    pub fn wrong(&mut self, now: u64) -> AuthResult {
        if self.locked(now) {
            return AuthResult::Locked;
        }
        self.failures += 1;
        if self.failures < MAX_FAILURES {
            return AuthResult::Unauthorized;
        }
        self.failures = 0;
        self.locked_until = now + LOCK_TICKS;
        AuthResult::Locked
    }

    pub fn correct(&mut self) {
        self.failures = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_is_written_and_read() {
        let record = Record::new(b"a good password", [7; 16], 1000);
        let mut text = Text {
            bytes: [0; FILE_CAPACITY],
            length: 0,
        };
        write_record(&mut text, &record).unwrap();
        let text = core::str::from_utf8(&text.bytes[..text.length]).unwrap();
        assert_eq!(Record::parse(text), Some(record));
        assert!(record.accepts(b"a good password"));
        assert!(!record.accepts(b"a good passwore"));
        assert!(!record.accepts(b"a good password "));

        for (old, new) in [
            ("sha256", "sha1"),
            ("1000", "999"),
            ("1000", "1000001"),
            ("salt: 07", "salt: 7"),
            ("salt: 07", "salt: 0x"),
            ("hash: ", "hash: 00"),
            ("hash: ", "hashes: "),
            ("salt: ", "# salt: "),
        ] {
            assert_eq!(Record::parse(&text.replace(old, new)), None, "{old} {new}");
        }
        assert_eq!(Record::parse(""), None);
    }

    #[test]
    fn long_passwords_are_different_too() {
        let record = Record::new(&[b'a'; 100], [1; 16], 1000);
        assert!(record.accepts(&[b'a'; 100]));
        assert!(!record.accepts(&[b'b'; 100]));
        assert!(!record.accepts(&[b'a'; 99]));
    }

    #[test]
    fn typing_and_backspace() {
        let mut entry = Entry::new();
        entry.backspace();
        "pässwor"
            .chars()
            .for_each(|character| entry.push(character));
        assert_eq!(entry.get(), Some("pässwor".as_bytes()));
        for _ in 0..6 {
            entry.backspace();
        }
        assert_eq!(entry.get(), None);
        "assword"
            .chars()
            .for_each(|character| entry.push(character));
        assert_eq!(entry.get(), Some(b"password".as_slice()));
        (0..MAX_LENGTH - 8).for_each(|_| entry.push('x'));
        assert_eq!(entry.get().map(<[u8]>::len), Some(MAX_LENGTH));
        entry.push('x');
        assert_eq!(entry.get(), None);
        entry.backspace();
        assert_eq!(entry.get().map(<[u8]>::len), Some(MAX_LENGTH));
    }

    #[test]
    fn five_wrong_passwords_lock_for_ten_seconds() {
        let mut login = Login::new();
        for _ in 0..4 {
            assert_eq!(login.wrong(5), AuthResult::Unauthorized);
        }
        assert_eq!(login.wrong(5), AuthResult::Locked);
        assert_eq!((login.locked(1004), login.retry_after(5)), (true, 10));
        assert!(!login.locked(1005));
        assert_eq!(login.wrong(1005), AuthResult::Unauthorized);
        for _ in 0..3 {
            login.wrong(1005);
        }
        login.correct();
        assert_eq!(login.wrong(1005), AuthResult::Unauthorized);
    }
}
