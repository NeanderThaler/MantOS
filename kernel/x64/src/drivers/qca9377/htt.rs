//! HTT version negotiation.
//!
//! The four-byte request and response layouts follow the ath10k HTT protocol.

pub const VERSION_REQUEST: [u8; 4] = [0, 0, 0, 0];
pub const VERSION_RESPONSE: u8 = 0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Version {
    pub major: u8,
    pub minor: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    TruncatedResponse,
    UnexpectedMessage(u8),
    UnsupportedVersion { major: u8, minor: u8 },
}

/// Parses a target-to-host version confirmation and accepts the HTT major
/// versions supported by ath10k. This does not select a firmware WMI dialect.
pub fn parse_version_response(message: &[u8]) -> Result<Version, Error> {
    if message.len() < 4 {
        return Err(Error::TruncatedResponse);
    }
    if message[0] != VERSION_RESPONSE {
        return Err(Error::UnexpectedMessage(message[0]));
    }
    let version = Version {
        minor: message[1],
        major: message[2],
    };
    if !matches!(version.major, 2 | 3) {
        return Err(Error::UnsupportedVersion {
            major: version.major,
            minor: version.minor,
        });
    }
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_request_is_one_zeroed_dword() {
        assert_eq!(VERSION_REQUEST, [0, 0, 0, 0]);
    }

    #[test]
    fn accepts_supported_htt_major_versions() {
        assert_eq!(
            parse_version_response(&[0, 4, 2, 0]).unwrap(),
            Version { major: 2, minor: 4 }
        );
        assert_eq!(
            parse_version_response(&[0, 1, 3, 0]).unwrap(),
            Version { major: 3, minor: 1 }
        );
    }

    #[test]
    fn rejects_malformed_or_unsupported_responses() {
        assert_eq!(
            parse_version_response(&[0, 2, 3]),
            Err(Error::TruncatedResponse)
        );
        assert_eq!(
            parse_version_response(&[1, 2, 3, 0]),
            Err(Error::UnexpectedMessage(1))
        );
        assert_eq!(
            parse_version_response(&[0, 1, 4, 0]),
            Err(Error::UnsupportedVersion { major: 4, minor: 1 })
        );
    }
}
