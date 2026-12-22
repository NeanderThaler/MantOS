pub const LOCK_TICKS: u64 = 1000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AuthResult {
    Ok,
    Unauthorized,
    Locked,
}

pub struct Login {
    failures: u8,
    locked_since: u64,
    locked: bool,
}

impl Login {
    pub const fn new() -> Self {
        Self { failures: 0, locked_since: 0, locked: false }
    }

    pub fn retry_after(&self, now: u64) -> u64 {
        if !self.locked {
            return 0;
        }
        let elapsed = now.wrapping_sub(self.locked_since);
        if elapsed >= LOCK_TICKS {
            0
        } else {
            (LOCK_TICKS - elapsed + 99) / 100
        }
    }

    pub fn check(&mut self, header: Option<&[u8]>, password: &[u8], output: &mut [u8], now: u64) -> AuthResult {
        if self.locked {
            if now.wrapping_sub(self.locked_since) < LOCK_TICKS {
                return AuthResult::Locked;
            }
            self.locked = false;
            self.failures = 0;
        }
        let Some(header) = header else {
            return AuthResult::Unauthorized;
        };
        let valid_login = valid(header, password, output);
        if valid_login {
            self.failures = 0;
            return AuthResult::Ok;
        }
        self.failures = self.failures.saturating_add(1);
        if self.failures >= 5 {
            self.locked = true;
            self.locked_since = now;
            AuthResult::Locked
        } else {
            AuthResult::Unauthorized
        }
    }
}

fn equal_ignore_case(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

fn value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Strict standard base64, including padding and unused-bit checks.
fn decode_base64(input: &[u8], output: &mut [u8]) -> Option<usize> {
    if input.is_empty() || input.len() % 4 != 0 {
        return None;
    }
    let mut written = 0;
    for (index, chunk) in input.chunks_exact(4).enumerate() {
        let last = (index + 1) * 4 == input.len();
        let a = value(chunk[0])?;
        let b = value(chunk[1])?;
        let padding = if chunk[2] == b'=' {
            if !last || chunk[3] != b'=' || b & 0x0f != 0 { return None; }
            2
        } else if chunk[3] == b'=' {
            if !last || value(chunk[2]).is_none() || value(chunk[2])? & 0x03 != 0 { return None; }
            1
        } else {
            if !last && (chunk[2] == b'=' || chunk[3] == b'=') { return None; }
            0
        };
        let c = if chunk[2] == b'=' { 0 } else { value(chunk[2])? };
        let d = if chunk[3] == b'=' { 0 } else { value(chunk[3])? };
        let needed = 3 - padding;
        if written + needed > output.len() {
            return None;
        }
        output[written] = (a << 2) | (b >> 4);
        if needed >= 2 {
            output[written + 1] = (b << 4) | (c >> 2);
        }
        if needed == 3 {
            output[written + 2] = (c << 6) | d;
        }
        written += needed;
    }
    Some(written)
}

fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    let mut difference = left.len() ^ right.len();
    let length = left.len().max(right.len());
    for index in 0..length {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        difference |= usize::from(a ^ b);
    }
    difference == 0
}

fn valid(header: &[u8], password: &[u8], output: &mut [u8]) -> bool {
    let Some(space) = header.iter().position(|byte| *byte == b' ') else {
        return false;
    };
    if !equal_ignore_case(&header[..space], b"Basic") {
        return false;
    }
    let mut start = space + 1;
    while start < header.len() && header[start] == b' ' {
        start += 1;
    }
    if start == header.len() {
        return false;
    }
    let Some(length) = decode_base64(&header[start..], output) else {
        return false;
    };
    let credentials = &output[..length];
    let Some(colon) = credentials.iter().position(|byte| *byte == b':') else {
        return false;
    };
    let user_ok = constant_time_equal(&credentials[..colon], b"mantos");
    let password_ok = constant_time_equal(&credentials[colon + 1..], password);
    user_ok & password_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &[u8] = b"Basic bWFudG9zOnRlc3RwYXNzd29yZA==";

    #[test]
    fn strict_base64_and_login_checks() {
        let password = b"testpassword";
        let mut output = [0; 4096];
        assert!(valid(GOOD, password, &mut output));
        assert!(!valid(b"Basic bWFudG9zOnRlc3RwYXNzd29yZA", password, &mut output));
        assert!(!valid(b"Basic bWFudG9zOnRlc3RwYXNzd29yZB==", password, &mut output));
        assert!(!valid(b"Basic!!!!", password, &mut output));
        assert!(!valid(b"Basic bWFudG9zOndyb25n", password, &mut output));
        assert!(!valid(b"Bearer bWFudG9zOnRlc3RwYXNzd29yZA==", password, &mut output));
    }

    #[test]
    fn five_failures_lock_for_ten_seconds_and_success_resets() {
        let password = b"testpassword";
        let mut output = [0; 4096];
        let mut login = Login::new();
        for _ in 0..4 {
            assert_eq!(login.check(Some(b"Basic invalid"), password, &mut output, 0), AuthResult::Unauthorized);
        }
        assert_eq!(login.check(Some(b"Basic invalid"), password, &mut output, 0), AuthResult::Locked);
        assert_eq!(login.retry_after(0), 10);
        assert_eq!(login.check(Some(GOOD), password, &mut output, 999), AuthResult::Locked);
        assert_eq!(login.check(Some(GOOD), password, &mut output, 1000), AuthResult::Ok);
        assert_eq!(login.check(Some(b"Basic invalid"), password, &mut output, 1001), AuthResult::Unauthorized);
        assert_eq!(login.check(Some(GOOD), password, &mut output, 1002), AuthResult::Ok);
        assert_eq!(login.check(None, password, &mut output, 1003), AuthResult::Unauthorized);
        assert_eq!(login.check(Some(GOOD), password, &mut output, 1004), AuthResult::Ok);
    }
}
