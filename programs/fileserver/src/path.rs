pub const PATH_CAPACITY: usize = 512;
fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
/// Percent-decode once, then validate UTF-8 and every component.
pub fn decode(target: &[u8], out: &mut [u8; PATH_CAPACITY]) -> Result<usize, u16> {
    if target.first() != Some(&b'/') {
        return Err(400);
    }
    let (mut n, mut i) = (0, 0);
    while i < target.len() {
        let b = if target[i] == b'%' {
            if i + 2 >= target.len() {
                return Err(400);
            }
            let hi = hex(target[i + 1]).ok_or(400u16)?;
            let lo = hex(target[i + 2]).ok_or(400u16)?;
            i += 3;
            (hi << 4) | lo
        } else {
            let b = target[i];
            i += 1;
            b
        };
        if b == 0 || b < 0x20 || b == 0x7f || b == b'\\' || n >= 511 {
            return if n >= 511 { Err(414) } else { Err(400) };
        }
        out[n] = b;
        n += 1;
    }
    let path = core::str::from_utf8(&out[..n]).map_err(|_| 400u16)?;
    if path == "/" {
        return Ok(n);
    }
    if path.len() < 2 || path.ends_with('/') {
        return Err(400);
    }
    if path[1..]
        .split('/')
        .any(|c| c.is_empty() || c == "." || c == "..")
    {
        return Err(400);
    }
    Ok(n)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::string::String;
    use std::vec;
    fn text(target: &[u8]) -> Result<String, u16> {
        let mut out = [0; PATH_CAPACITY];
        decode(target, &mut out).map(|n| String::from_utf8(out[..n].to_vec()).unwrap())
    }
    #[test]
    fn decoding_and_refusals() {
        assert_eq!(text(b"/bin/hello%2etxt").unwrap(), "/bin/hello.txt");
        assert_eq!(text(b"/a%2Fb").unwrap(), "/a/b");
        for p in [
            b"/../x".as_slice(),
            b"/%2e%2e/x",
            b"/a//b",
            b"/a/./b",
            b"/a/",
            b"relative",
            b"/a\\b",
            b"/a%5Cb",
            b"/a%00b",
            b"/a%0Ab",
            b"/a%ffb",
            b"/a%2",
        ] {
            assert!(text(p).is_err());
        }
    }
    #[test]
    fn limit() {
        let mut p = vec![b'/'];
        p.extend(vec![b'a'; 510]);
        assert_eq!(text(&p).unwrap().len(), 511);
        p.push(b'a');
        assert_eq!(text(&p), Err(414));
    }
}
