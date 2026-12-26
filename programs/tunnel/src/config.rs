//! The settings in `/MantOS/conf/tunnel.yml` and the text forms of the keys.

use mantos_sdk::yaml::{self, Value};

pub const PATH: &str = "/MantOS/conf/tunnel.yml";
pub const KEY_PATH: &str = "/MantOS/conf/tunnel.key";
const ALGORITHM: &str = "ssh-ed25519";
/// The algorithm name and the key, each with its length before it.
const BLOB_LENGTH: usize = 4 + ALGORITHM.len() + 4 + 32;
const BASE64_LENGTH: usize = BLOB_LENGTH / 3 * 4;
/// "ssh-ed25519 " and the key, as in `authorized_keys`.
pub const LINE_LENGTH: usize = ALGORITHM.len() + 1 + BASE64_LENGTH;

#[derive(Debug, Eq, PartialEq)]
pub struct Config<'a> {
    pub server: &'a str,
    pub port: u16,
    pub user: &'a str,
    /// The server's public key, without the algorithm name before it.
    pub host_key: &'a str,
    /// The port the server listens on, only on its loopback address.
    pub remote_port: u16,
    /// The port of this machine that connections go to.
    pub local_port: u16,
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Line(usize),
    Missing,
}

impl<'a> Config<'a> {
    pub fn parse(text: &'a str) -> Result<Self, Error> {
        let (mut server, mut user, mut host_key) = (None, None, None);
        let (mut port, mut remote_port, mut local_port) = (22, 2323, 23);
        let number = |text: &str| text.parse::<u16>().ok().filter(|number| *number != 0);
        yaml::read(text, &mut |path, value| {
            let ([name], Value::Text(value)) = (path, value) else {
                return false;
            };
            match *name {
                "server" => server = Some(value).filter(|value| !value.is_empty()),
                "user" => user = Some(value).filter(|value| !value.is_empty()),
                "host_key" => {
                    host_key = key_of(value);
                    return host_key.is_some();
                }
                "port" => return number(value).map(|value| port = value).is_some(),
                "remote_port" => return number(value).map(|value| remote_port = value).is_some(),
                "local_port" => return number(value).map(|value| local_port = value).is_some(),
                _ => return false,
            }
            true
        })
        .map_err(Error::Line)?;
        Ok(Self {
            server: server.ok_or(Error::Missing)?,
            port,
            user: user.ok_or(Error::Missing)?,
            host_key: host_key.ok_or(Error::Missing)?,
            remote_port,
            local_port,
        })
    }

    pub fn accepts_host(&self, key: &[u8; 32]) -> bool {
        public_line(key)[ALGORITHM.len() + 1..] == *self.host_key.as_bytes()
    }
}

/// The key of a line like `ssh-ed25519 AAAA... comment`.
fn key_of(line: &str) -> Option<&str> {
    let mut words = line.split_ascii_whitespace();
    if words.next()? != ALGORITHM {
        return None;
    }
    words.next().filter(|key| key.len() == BASE64_LENGTH)
}

pub fn public_line(key: &[u8; 32]) -> [u8; LINE_LENGTH] {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut blob = [0; BLOB_LENGTH];
    let name = ALGORITHM.len();
    blob[3] = name as u8;
    blob[4..4 + name].copy_from_slice(ALGORITHM.as_bytes());
    blob[4 + name + 3] = 32;
    blob[BLOB_LENGTH - 32..].copy_from_slice(key);

    let mut line = [b' '; LINE_LENGTH];
    line[..name].copy_from_slice(ALGORITHM.as_bytes());
    // The length is a multiple of three, so there is no padding.
    for (bytes, digits) in blob.chunks_exact(3).zip(line[name + 1..].chunks_exact_mut(4)) {
        let bits = u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]);
        for (index, digit) in digits.iter_mut().enumerate() {
            *digit = DIGITS[(bits >> (18 - 6 * index)) as usize & 63];
        }
    }
    line
}

/// The content of the key file: 64 hex digits.
pub fn seed_from_hex(text: &[u8]) -> Option<[u8; 32]> {
    let digits = text.trim_ascii();
    if digits.len() != 64 {
        return None;
    }
    let mut seed = [0; 32];
    for (byte, pair) in seed.iter_mut().zip(digits.chunks_exact(2)) {
        let high = char::from(pair[0]).to_digit(16)?;
        let low = char::from(pair[1]).to_digit(16)?;
        *byte = (high * 16 + low) as u8;
    }
    Some(seed)
}

pub fn seed_to_hex(seed: &[u8; 32]) -> [u8; 65] {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = [b'\n'; 65];
    for (byte, pair) in seed.iter().zip(text.chunks_exact_mut(2)) {
        pair[0] = DIGITS[usize::from(byte >> 4)];
        pair[1] = DIGITS[usize::from(byte & 15)];
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    // The key and its line, as `ssh-keygen` writes them.
    const KEY: [u8; 32] = [0; 32];
    const LINE: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    #[test]
    fn public_keys_are_written_like_ssh_does() {
        assert_eq!(public_line(&KEY), LINE.as_bytes());
    }

    #[test]
    fn settings_have_defaults() {
        let text = std::format!("server: example.org\nuser: mantos\nhost_key: {LINE} root@server\n");
        let config = Config::parse(&text).unwrap();
        assert_eq!(config.server, "example.org");
        assert_eq!((config.port, config.remote_port, config.local_port), (22, 2323, 23));
        assert!(config.accepts_host(&KEY));
        assert!(!config.accepts_host(&[1; 32]));
    }

    #[test]
    fn wrong_settings_are_reported() {
        assert_eq!(Config::parse("server: a\nuser: b\n"), Err(Error::Missing));
        assert_eq!(Config::parse("server: a\nport: 0\n"), Err(Error::Line(2)));
        assert_eq!(Config::parse("host_key: ssh-rsa AAAA\n"), Err(Error::Line(1)));
        assert_eq!(Config::parse("password: secret\n"), Err(Error::Line(1)));
    }

    #[test]
    fn key_files_hold_hex_digits() {
        let mut seed = [0; 32];
        (seed[0], seed[31]) = (0x0f, 0xa5);
        assert_eq!(seed_from_hex(&seed_to_hex(&seed)), Some(seed));
        assert_eq!(seed_from_hex(b"00"), None);
        assert_eq!(seed_from_hex(&[b'g'; 64]), None);
    }
}
