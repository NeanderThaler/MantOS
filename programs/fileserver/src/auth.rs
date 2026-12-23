use mantos_sdk as sdk;

pub use sdk::password::AuthResult;
pub use sdk::password::Login;

fn eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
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
fn decode(input: &[u8], output: &mut [u8]) -> Option<usize> {
    if input.is_empty() || input.len() % 4 != 0 {
        return None;
    }
    let mut written = 0;
    for (index, chunk) in input.chunks_exact(4).enumerate() {
        let last = (index + 1) * 4 == input.len();
        let a = value(chunk[0])?;
        let b = value(chunk[1])?;
        let padding = if chunk[2] == b'=' {
            if !last || chunk[3] != b'=' || b & 15 != 0 {
                return None;
            }
            2
        } else if chunk[3] == b'=' {
            if !last || value(chunk[2]).is_none() || value(chunk[2])? & 3 != 0 {
                return None;
            }
            1
        } else {
            if !last && (chunk[2] == b'=' || chunk[3] == b'=') {
                return None;
            }
            0
        };
        let c = if chunk[2] == b'=' {
            0
        } else {
            value(chunk[2])?
        };
        let d = if chunk[3] == b'=' {
            0
        } else {
            value(chunk[3])?
        };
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
pub fn password<'a>(header: &[u8], output: &'a mut [u8]) -> Option<&'a [u8]> {
    let space = header.iter().position(|b| *b == b' ')?;
    if !eq(&header[..space], b"Basic") { return None; }
    let mut start = space + 1;
    while start < header.len() && header[start] == b' ' { start += 1; }
    if start == header.len() { return None; }
    let length = decode(&header[start..], output)?;
    let credentials = &output[..length];
    let colon = credentials.iter().position(|b| *b == b':')?;
    sdk::password::equal(&credentials[..colon], b"mantos").then_some(&credentials[colon + 1..])
}
#[cfg(test)]
mod tests {
    use super::*;
    const GOOD: &[u8] = b"Basic bWFudG9zOnRlc3RwYXNzd29yZA==";
    #[test]
    fn strict_base64_and_login_checks() {
        let mut output = [0; 512];
        assert_eq!(password(GOOD, &mut output), Some(b"testpassword".as_slice()));
        for bad in [
            b"Basic bWFudG9zOnRlc3RwYXNzd29yZA".as_slice(),
            b"Basic bWFudG9zOnRlc3RwYXNzd29yZB==",
            b"Basic!!!!",
            b"Bearer bWFudG9zOnRlc3RwYXNzd29yZA==",
        ] {
            assert_eq!(password(bad, &mut output), None);
        }
    }
    #[test]
    fn lockout_and_missing_credentials() {
        let mut login = Login::new();
        for _ in 0..4 { assert_eq!(login.wrong(0), AuthResult::Unauthorized); }
        assert_eq!(login.wrong(0), AuthResult::Locked);
        assert_eq!(login.retry_after(0), 10);
        assert_eq!(login.wrong(999), AuthResult::Locked);
        assert_eq!(login.wrong(1000), AuthResult::Unauthorized);
        login.correct();
        assert!(!login.locked(1000));
    }
}
