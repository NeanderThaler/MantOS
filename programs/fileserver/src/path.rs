pub const PATH_CAPACITY: usize = 512;
pub const MAX_PATH_BYTES: usize = 511;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathError {
    Invalid,
    TooLong,
    Utf8,
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Decodes and validates a URL path into `output`, returning its byte length.
pub fn decode(target: &[u8], output: &mut [u8; PATH_CAPACITY]) -> Result<usize, PathError> {
    if target.first() != Some(&b'/') {
        return Err(PathError::Invalid);
    }
    let mut length = 0;
    let mut index = 0;
    while index < target.len() {
        let byte = if target[index] == b'%' {
            if index + 2 >= target.len() {
                return Err(PathError::Invalid);
            }
            let high = hex(target[index + 1]).ok_or(PathError::Invalid)?;
            let low = hex(target[index + 2]).ok_or(PathError::Invalid)?;
            index += 3;
            (high << 4) | low
        } else {
            let byte = target[index];
            index += 1;
            byte
        };
        if byte == 0 || byte < 0x20 || byte == 0x7f || byte == b'\\' {
            return Err(PathError::Invalid);
        }
        if length >= MAX_PATH_BYTES {
            return Err(PathError::TooLong);
        }
        output[length] = byte;
        length += 1;
    }
    let path = core::str::from_utf8(&output[..length]).map_err(|_| PathError::Utf8)?;
    if path == "/" {
        return Ok(length);
    }
    if path.len() < 2 || path.ends_with('/') {
        return Err(PathError::Invalid);
    }
    for component in path[1..].split('/') {
        if component.is_empty() || component == "." || component == ".." {
            return Err(PathError::Invalid);
        }
    }
    Ok(length)
}

fn short_byte(byte: u8) -> bool {
    if byte < 0x21 || byte > 0x7e {
        return false;
    }
    !matches!(byte, b'"' | b'*' | b'+' | b',' | b'/' | b':' | b';' | b'<' | b'=' | b'>' | b'?' | b'[' | b'\\' | b']' | b'|')
}

/// The FAT32 driver can create only a final 8.3 component for a new file.
pub fn new_file_name_valid(path: &str) -> bool {
    let Some(component) = path.rsplit('/').next() else {
        return false;
    };
    if component.is_empty() || component == "/" {
        return false;
    }
    let bytes = component.as_bytes();
    let mut dots = bytes.iter().enumerate().filter(|(_, byte)| **byte == b'.');
    let Some((dot, _)) = dots.next() else {
        return (1..=8).contains(&bytes.len()) && bytes.iter().copied().all(short_byte);
    };
    if dots.next().is_some() || dot == 0 || dot > 8 || dot + 1 == bytes.len() || bytes.len() - dot - 1 > 3 {
        return false;
    }
    bytes.iter().copied().all(short_byte)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;
    use std::vec;

    fn decoded(target: &[u8]) -> Result<String, PathError> {
        let mut output = [0; PATH_CAPACITY];
        decode(target, &mut output).map(|length| String::from_utf8(output[..length].to_vec()).unwrap())
    }

    #[test]
    fn percent_decoding_happens_before_component_checks() {
        assert_eq!(decoded(b"/bin/hello%2etxt").unwrap(), "/bin/hello.txt");
        assert_eq!(decoded(b"/a%2Fb").unwrap(), "/a/b");
        for target in [b"/../secret".as_slice(), b"/%2e%2e/secret", b"/a//b", b"/a/./b", b"/a/", b"relative", b"/a\\b", b"/a%5Cb", b"/a%00b", b"/a%0Ab", b"/a%ffb", b"/a%2", b"/a%xz"] {
            assert!(decoded(target).is_err(), "accepted {target:?}");
        }
    }

    #[test]
    fn enforces_the_path_byte_limit() {
        let mut target = vec![b'/'];
        target.extend(vec![b'a'; 510]);
        assert_eq!(decoded(&target).unwrap().len(), 511);
        target.push(b'a');
        assert_eq!(decoded(&target), Err(PathError::TooLong));
    }

    #[test]
    fn new_names_follow_the_fat_short_name_rules() {
        assert!(new_file_name_valid("/bin/hello"));
        assert!(new_file_name_valid("/hello.txt"));
        assert!(!new_file_name_valid("/"));
        assert!(!new_file_name_valid("/longfilename"));
        assert!(!new_file_name_valid("/file.long"));
        assert!(!new_file_name_valid("/bad?.txt"));
    }
}
