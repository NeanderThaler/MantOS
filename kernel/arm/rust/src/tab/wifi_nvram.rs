//! The chip's NVRAM: the board's settings, which the firmware reads from the end
//! of its memory.
//!
//! Adapted from `brcmf_fw_nvram_strip` of Linux's `brcmfmac` (`firmware.c`):
//! Copyright (c) 2013 Broadcom Corporation
//!
//! Permission to use, copy, modify, and/or distribute this software for any
//! purpose with or without fee is hereby granted, provided that the above
//! copyright notice and this permission notice appear in all copies.
//!
//! THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
//! WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
//! MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR ANY
//! SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
//! WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN ACTION
//! OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF OR IN
//! CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.

/// Converts the text of an NVRAM file: `key=value` entries, each ending in a
/// zero, padded to 4 bytes, then the length in words and its complement.
/// Returns the length in `out`, or `None` if there is no entry or no room.
pub fn convert(text: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut length = 0;
    let mut has_board_revision = false;
    for line in text.split(|&byte| byte == b'\n') {
        let line = line.trim_ascii_start();
        // A value ends at a comment or a control character such as '\r'.
        let end = line
            .iter()
            .position(|&byte| !(0x20..0x7f).contains(&byte) || byte == b'#')
            .unwrap_or(line.len());
        let line = &line[..end];
        let Some(equals) = line.iter().position(|&byte| byte == b'=') else {
            continue;
        };
        let key = &line[..equals];
        if key.is_empty() || key.contains(&b' ') || key.starts_with(b"RAW1") {
            continue;
        }
        has_board_revision |= key == b"boardrev";
        length = append(out, length, line)?;
    }
    if length == 0 {
        return None;
    }
    if !has_board_revision {
        length = append(out, length, b"boardrev=0xff")?;
    }
    let padded = (length + 1).next_multiple_of(4);
    out.get_mut(length..padded)?.fill(0);
    let words = (padded / 4) as u32;
    let token = !words << 16 | words & 0xffff;
    out.get_mut(padded..padded + 4)?
        .copy_from_slice(&token.to_le_bytes());
    Some(padded + 4)
}

fn append(out: &mut [u8], at: usize, entry: &[u8]) -> Option<usize> {
    let end = at + entry.len();
    out.get_mut(at..end)?.copy_from_slice(entry);
    *out.get_mut(end)? = 0;
    Some(end + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_entries_and_ends_with_the_length_token() {
        let text = b"# board\r\nboardrev=0x1101\r\n\r\n  ccode=GB # note\n#x=1\nRAW1=2\nbad key=3\nnoise\nmacaddr=00:90:4c:c5:12:38";
        let mut out = [0xff; 128];
        let length = convert(text, &mut out).unwrap();
        let entries = b"boardrev=0x1101\0ccode=GB \0macaddr=00:90:4c:c5:12:38\0";
        let padded = (entries.len() + 1).next_multiple_of(4);
        assert_eq!(length, padded + 4);
        assert_eq!(&out[..entries.len()], entries);
        assert!(out[entries.len()..padded].iter().all(|&byte| byte == 0));
        let words = padded as u16 / 4;
        assert_eq!(
            out[padded..length],
            [words.to_le_bytes(), (!words).to_le_bytes()].concat()[..]
        );
    }

    #[test]
    fn adds_a_board_revision_and_rejects_what_does_not_fit() {
        let mut out = [0; 64];
        let length = convert(b"a=1\n", &mut out).unwrap();
        assert_eq!(&out[..18], b"a=1\0boardrev=0xff\0");
        assert_eq!(length, 24);
        assert_eq!(convert(b"a=1\n", &mut out[..20]), None);
        assert_eq!(convert(b"# nothing\n", &mut out), None);
    }
}
