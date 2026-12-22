//! Reads 256-color BMP files, plain or run-length compressed.

const CHUNK: usize = 16 * 1024;
const HEADERS: usize = 14 + 40;
const COMPRESSION_NONE: u32 = 0;
const COMPRESSION_RUNS: u32 = 1;
const MAX_SIZE: u32 = 4096;

/// `source` fills a buffer with the next bytes of the file and returns their
/// number, which is 0 at the end.
struct Reader<F> {
    source: F,
    buffer: [u8; CHUNK],
    next: usize,
    len: usize,
}

impl<F: FnMut(&mut [u8]) -> usize> Reader<F> {
    fn byte(&mut self) -> Option<u8> {
        if self.next == self.len {
            self.len = (self.source)(&mut self.buffer).min(CHUNK);
            self.next = 0;
        }
        let byte = *self.buffer[..self.len].get(self.next)?;
        self.next += 1;
        Some(byte)
    }

    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let mut bytes = [0; N];
        for byte in &mut bytes {
            *byte = self.byte()?;
        }
        Some(bytes)
    }

    fn number(&mut self) -> Option<u32> {
        self.bytes().map(u32::from_le_bytes)
    }

    fn skip(&mut self, count: usize) -> Option<()> {
        for _ in 0..count {
            self.byte()?;
        }
        Some(())
    }
}

pub struct Bitmap<F> {
    reader: Reader<F>,
    pub width: usize,
    pub height: usize,
    /// Red, green and blue.
    pub colors: [[u8; 3]; 256],
    compressed: bool,
}

impl<F: FnMut(&mut [u8]) -> usize> Bitmap<F> {
    /// Reads everything before the pixels.
    pub fn open(source: F) -> Option<Self> {
        let mut reader = Reader { source, buffer: [0; CHUNK], next: 0, len: 0 };
        if reader.bytes()? != *b"BM" {
            return None;
        }
        reader.skip(8)?;
        let pixels_at = reader.number()? as usize;
        let header = reader.number()? as usize;
        let (width, height) = (reader.number()?, reader.number()?);
        // Rows are stored from the bottom up; a negative height is not supported.
        let [_, _, bits, 0] = reader.bytes()? else { return None };
        let compression = reader.number()?;
        reader.skip(12)?;
        let used = reader.number()? as usize;
        reader.skip(4)?;
        if bits != 8
            || !(1..=MAX_SIZE).contains(&width)
            || !(1..=MAX_SIZE).contains(&height)
            || !(COMPRESSION_NONE..=COMPRESSION_RUNS).contains(&compression)
            || used > 256
        {
            return None;
        }
        reader.skip(header.checked_sub(40).filter(|extra| *extra < 256)?)?;
        let mut colors = [[0; 3]; 256];
        let count = if used == 0 { 256 } else { used };
        for color in &mut colors[..count] {
            let [blue, green, red, _] = reader.bytes()?;
            *color = [red, green, blue];
        }
        let done = HEADERS - 40 + header + count * 4;
        reader.skip(pixels_at.checked_sub(done).filter(|gap| *gap < CHUNK)?)?;
        Some(Self {
            reader,
            width: width as usize,
            height: height as usize,
            colors,
            compressed: compression == COMPRESSION_RUNS,
        })
    }

    /// Fills `width * height` bytes with palette numbers, from the top down.
    /// Pixels that the file leaves out keep their value.
    pub fn pixels(mut self, output: &mut [u8]) -> bool {
        if output.len() != self.width * self.height {
            return false;
        }
        if self.compressed {
            self.runs(output).is_some()
        } else {
            self.rows(output).is_some()
        }
    }

    fn rows(&mut self, output: &mut [u8]) -> Option<()> {
        for row in output.chunks_exact_mut(self.width).rev() {
            for pixel in row {
                *pixel = self.reader.byte()?;
            }
            self.reader.skip(self.width.next_multiple_of(4) - self.width)?;
        }
        Some(())
    }

    fn runs(&mut self, output: &mut [u8]) -> Option<()> {
        const END_OF_ROW: u8 = 0;
        const END: u8 = 1;
        const MOVE: u8 = 2;
        let (mut x, mut row) = (0, 0);
        loop {
            let [count, value] = self.reader.bytes()?;
            let length = match (count, value) {
                (0, END_OF_ROW) => {
                    (x, row) = (0, row + 1);
                    continue;
                }
                (0, END) => return Some(()),
                (0, MOVE) => {
                    let [right, up] = self.reader.bytes()?;
                    (x, row) = (x + usize::from(right), row + usize::from(up));
                    continue;
                }
                (0, plain) => usize::from(plain),
                (count, _) => usize::from(count),
            };
            if row >= self.height || x + length > self.width {
                return None;
            }
            let start = (self.height - 1 - row) * self.width + x;
            let target = &mut output[start..start + length];
            if count == 0 {
                for pixel in target {
                    *pixel = self.reader.byte()?;
                }
                self.reader.skip(length % 2)?;
            } else {
                target.fill(value);
            }
            x += length;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn file(width: u32, height: u32, compression: u32, pixels: &[u8]) -> Vec<u8> {
        let mut file = b"BM\0\0\0\0\0\0\0\0".to_vec();
        for number in [54 + 8 + 2, 40, width, height] {
            file.extend(number.to_le_bytes());
        }
        file.extend([1, 0, 8, 0]);
        for number in [compression, 0, 0, 0, 2, 0] {
            file.extend(number.to_le_bytes());
        }
        file.extend([1, 2, 3, 0, 4, 5, 6, 0]);
        // A gap before the pixels is allowed.
        file.extend([9, 9]);
        file.extend(pixels);
        file
    }

    /// Returns the pixels, given a file that arrives in pieces of `step` bytes.
    fn decode(file: &[u8], step: usize) -> Option<Vec<u8>> {
        let mut rest = file;
        let bitmap = Bitmap::open(|buffer: &mut [u8]| {
            let (now, later) = rest.split_at(rest.len().min(step));
            buffer[..now.len()].copy_from_slice(now);
            rest = later;
            now.len()
        })?;
        assert_eq!(bitmap.colors[..3], [[3, 2, 1], [6, 5, 4], [0; 3]]);
        let mut output = std::vec![7; bitmap.width * bitmap.height];
        bitmap.pixels(&mut output).then_some(output)
    }

    #[test]
    fn reads_plain_rows_from_the_bottom_up() {
        let file = file(3, 2, 0, &[1, 0, 1, 99, 0, 1, 0, 99]);
        for step in [1, 7, 1000] {
            assert_eq!(decode(&file, step), Some(std::vec![0, 1, 0, 1, 0, 1]));
        }
        assert_eq!(decode(&file[..file.len() - 5], 100), None);
    }

    #[test]
    fn reads_runs_plain_bytes_and_moves() {
        let pixels = [4, 1, 0, 0, 0, 3, 1, 0, 1, 99, 0, 0, 0, 2, 1, 0, 2, 0, 0, 1];
        let expected = std::vec![7, 0, 0, 7, 1, 0, 1, 7, 1, 1, 1, 1];
        assert_eq!(decode(&file(4, 3, 1, &pixels), 5), Some(expected));
    }

    #[test]
    fn refuses_damaged_and_unsupported_files() {
        // Too long for the row, too many rows, and a missing end.
        for pixels in [&[5, 1, 0, 1][..], &[0, 0, 0, 0, 1, 1, 0, 1], &[4, 1]] {
            assert_eq!(decode(&file(4, 2, 1, pixels), 100), None);
        }
        assert_eq!(decode(&file(0, 2, 0, &[]), 100), None);
        assert_eq!(decode(&file(4, -2i32 as u32, 0, &[0; 8]), 100), None);
        assert_eq!(decode(&file(4, 2, 2, &[0; 8]), 100), None);
        assert_eq!(decode(b"not a bitmap", 100), None);
    }
}
