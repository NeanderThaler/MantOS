//! The system password file and the lock shared by network services.
#[path = "../../../kernel/shared/src/password.rs"]
mod record;
pub use record::{equal, hmac, pbkdf2, sha256, Record, ITERATIONS, MAX_PASSWORD, PATH};
pub const LOCK_TICKS: u64 = 1000;
const FILE_CAPACITY: usize = 160;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthResult { Ok, Unauthorized, Locked }
pub struct Login {
    failures: u8,
    locked_since: u64,
}
impl Login {
    pub const fn new() -> Self { Self { failures: 0, locked_since: 0 } }
    pub fn retry_after(&self, now: u64) -> u64 {
        if !self.locked(now) { return 0; }
        (LOCK_TICKS - now.wrapping_sub(self.locked_since) + 99) / 100
    }
    pub fn locked(&self, now: u64) -> bool {
        self.failures >= 5 && now.wrapping_sub(self.locked_since) < LOCK_TICKS
    }
    pub fn wrong(&mut self, now: u64) -> AuthResult {
        if self.locked(now) { return AuthResult::Locked; }
        if self.failures >= 5 { self.failures = 0; }
        self.failures += 1;
        if self.failures >= 5 {
            self.locked_since = now;
            AuthResult::Locked
        } else {
            AuthResult::Unauthorized
        }
    }
    pub fn correct(&mut self) { self.failures = 0; }
}
pub fn load() -> Option<Record> {
    let mut bytes = [0u8; FILE_CAPACITY];
    let length = crate::read_file_range(PATH, 0, &mut bytes)?;
    let text = core::str::from_utf8(&bytes[..length]).ok()?;
    Record::parse(text)
}
pub fn missing() -> bool { !crate::file_exists(PATH) }
pub fn check(password: &[u8]) -> bool {
    load().is_some_and(|record| record.check(password))
}
pub fn store(password: &[u8]) -> bool {
    if !(8..=MAX_PASSWORD).contains(&password.len()) { return false; }
    if crate::file_exists(PATH) && load().is_none() { return false; }
    let mut salt = [0u8; 16];
    if !crate::random(&mut salt) { return false; }
    let mut hash = [0u8; 32];
    pbkdf2(password, &salt, ITERATIONS, &mut hash);
    let record = Record { iterations: ITERATIONS, salt, hash };
    let mut output = [0u8; FILE_CAPACITY];
    let Some(text) = record.encode(&mut output) else { return false; };
    for folder in ["/MantOS", "/MantOS/conf"] {
        if !crate::path_is_directory(folder) && !crate::make_directory(folder) { return false; }
    }
    crate::write_file(PATH, text.as_bytes())
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_is_global_after_five_wrong_passwords() {
        let mut login = Login::new();
        for _ in 0..4 { assert_eq!(login.wrong(0), AuthResult::Unauthorized); }
        assert_eq!(login.wrong(0), AuthResult::Locked);
        assert_eq!(login.retry_after(0), 10);
        assert_eq!(login.wrong(999), AuthResult::Locked);
        assert_eq!(login.wrong(1000), AuthResult::Unauthorized);
    }
}
