/// The grid fits a full-screen window at 1920x1080 with 8x16 characters.
pub const MAX_COLUMNS: usize = 240;
pub const MAX_ROWS: usize = 64;
const TAB: usize = 8;
const ESCAPE: u8 = 0x1b;

/// Progress through an ANSI escape sequence.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Sequence {
    None,
    Started,
    /// Holds two numbers and the place of the current one.
    Control([usize; 2], usize),
}

/// Text of one terminal. Cells hold Latin-1 characters.
#[derive(Clone, Copy)]
pub struct TerminalScreen {
    cells: [[u8; MAX_COLUMNS]; MAX_ROWS],
    columns: usize,
    rows: usize,
    row: usize,
    column: usize,
    utf8_lead: u8,
    sequence: Sequence,
    damage: Option<(usize, usize)>,
}

impl TerminalScreen {
    pub const fn new() -> Self {
        Self {
            cells: [[b' '; MAX_COLUMNS]; MAX_ROWS],
            columns: 80,
            rows: 25,
            row: 0,
            column: 0,
            utf8_lead: 0,
            sequence: Sequence::None,
            damage: None,
        }
    }

    pub fn clear(&mut self) {
        *self = Self {
            columns: self.columns,
            rows: self.rows,
            ..Self::new()
        };
    }

    /// Changes the visible size. Text is not wrapped again, but the line with
    /// the cursor stays visible. Text hidden on the right returns when the
    /// window grows.
    pub fn resize(&mut self, columns: usize, rows: usize) {
        let columns = columns.clamp(1, MAX_COLUMNS);
        let rows = rows.clamp(1, MAX_ROWS);
        if (columns, rows) == (self.columns, self.rows) {
            return;
        }
        if self.row >= rows {
            let hidden = self.row + 1 - rows;
            self.cells.copy_within(hidden.., 0);
            self.cells[MAX_ROWS - hidden..].fill([b' '; MAX_COLUMNS]);
            self.row = rows - 1;
        }
        self.columns = columns;
        self.rows = rows;
        self.column = self.column.min(columns - 1);
        self.damage = Some((0, rows - 1));
    }

    fn mark(&mut self, row: usize) {
        self.damage = Some(match self.damage {
            Some((first, last)) => (first.min(row), last.max(row)),
            None => (row, row),
        });
    }

    fn next_line(&mut self) {
        self.column = 0;
        if self.row + 1 < self.rows {
            self.row += 1;
            return;
        }
        self.cells.copy_within(1.., 0);
        self.cells[MAX_ROWS - 1] = [b' '; MAX_COLUMNS];
        self.damage = Some((0, self.rows - 1));
    }

    fn put(&mut self, character: u8) {
        self.cells[self.row][self.column] = character;
        self.column += 1;
        if self.column == self.columns {
            self.next_line();
        }
    }

    /// Handles the bytes of an escape sequence. Supported are moving the cursor
    /// (`H`), and clearing the screen (`2J`) or the rest of a line (`K`).
    fn escape(&mut self, byte: u8) -> bool {
        self.sequence = match (self.sequence, byte) {
            (_, ESCAPE) => Sequence::Started,
            (Sequence::None, _) => return false,
            (Sequence::Started, b'[') => Sequence::Control([0; 2], 0),
            (Sequence::Control(mut numbers, place), b'0'..=b'9') => {
                if let Some(number) = numbers.get_mut(place) {
                    *number = (*number * 10 + usize::from(byte - b'0')).min(9999);
                }
                Sequence::Control(numbers, place)
            }
            (Sequence::Control(numbers, place), b';') => Sequence::Control(numbers, place + 1),
            (Sequence::Control(numbers, _), b'@'..=b'~') => {
                self.control(byte, numbers);
                Sequence::None
            }
            (sequence @ Sequence::Control(..), b' '..=b'?') => sequence,
            // An unfinished sequence ends at the first byte that cannot be in it.
            (Sequence::Control(..), _) => {
                self.sequence = Sequence::None;
                return false;
            }
            (Sequence::Started, _) => Sequence::None,
        };
        true
    }

    fn control(&mut self, command: u8, numbers: [usize; 2]) {
        match (command, numbers[0]) {
            (b'H', _) => {
                self.row = numbers[0].max(1).min(self.rows) - 1;
                self.column = numbers[1].max(1).min(self.columns) - 1;
            }
            (b'J', 2) => {
                self.cells = [[b' '; MAX_COLUMNS]; MAX_ROWS];
                self.damage = Some((0, self.rows - 1));
            }
            (b'K', 0) => self.cells[self.row][self.column..].fill(b' '),
            _ => {}
        }
    }

    pub fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.mark(self.row);
            if self.escape(byte) {
                self.mark(self.row);
                continue;
            }
            let lead = core::mem::replace(&mut self.utf8_lead, 0);
            match byte {
                b'\n' => self.next_line(),
                b'\r' => self.column = 0,
                b'\t' => {
                    let stop = ((self.column / TAB + 1) * TAB).min(self.columns - 1);
                    self.column = stop;
                }
                8 => {
                    if self.column > 0 {
                        self.column -= 1;
                    } else if self.row > 0 {
                        self.row -= 1;
                        self.column = self.columns - 1;
                    }
                    self.cells[self.row][self.column] = b' ';
                }
                32..=126 => self.put(byte),
                0xc2 | 0xc3 => self.utf8_lead = byte,
                0x80..=0xbf if lead != 0 => {
                    let character = (lead & 0x03) << 6 | byte & 0x3f;
                    if character >= 0xa0 {
                        self.put(character);
                    }
                }
                _ => {}
            }
            self.mark(self.row);
        }
    }

    pub fn visible_rows(&self) -> usize {
        self.rows
    }

    pub fn row(&self, row: usize) -> &[u8] {
        &self.cells[row][..self.columns]
    }

    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.column)
    }

    /// Returns the first and last row changed since the previous call.
    pub fn take_damage(&mut self) -> Option<(usize, usize)> {
        self.damage.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(columns: usize, rows: usize) -> TerminalScreen {
        let mut screen = TerminalScreen::new();
        screen.resize(columns, rows);
        screen.take_damage();
        screen
    }

    #[test]
    fn writes_lines_tabs_and_backspace() {
        let mut screen = screen(20, 4);
        screen.write(b"abc\nxy\x08z\ta");
        assert_eq!(&screen.row(0)[..4], b"abc ");
        assert_eq!(&screen.row(1)[..10], b"xz      a ");
        assert_eq!(screen.cursor(), (1, 9));
        screen.write(&[0, 1, 127, 255]);
        assert_eq!(screen.cursor(), (1, 9));
    }

    #[test]
    fn wraps_at_the_window_width_and_scrolls() {
        let mut screen = screen(4, 2);
        screen.write(b"abcdef\ngh");
        assert_eq!((screen.row(0), screen.row(1)), (&b"ef  "[..], &b"gh  "[..]));
        assert_eq!(screen.cursor(), (1, 2));
    }

    #[test]
    fn decodes_latin_characters_even_when_split() {
        let mut screen = screen(10, 2);
        let text = "aäß€x".as_bytes();
        screen.write(&text[..2]);
        screen.write(&text[2..]);
        assert_eq!(&screen.row(0)[..5], &[b'a', 0xe4, 0xdf, b'x', b' ']);
    }

    #[test]
    fn escape_sequences_move_the_cursor_and_clear() {
        let mut screen = screen(10, 4);
        screen.write(b"one\ntwo\x1b[1;2Hx\x1b[K");
        assert_eq!((&screen.row(0)[..4], screen.cursor()), (&b"ox  "[..], (0, 2)));
        // Sequences may arrive in pieces and positions may be out of range.
        screen.write(b"\x1b");
        screen.write(b"[9");
        screen.write(b"9;99H");
        assert_eq!(screen.cursor(), (3, 9));
        screen.write(b"\x1b[1;31m\x1b[?25l\x1b[H");
        assert_eq!(screen.cursor(), (0, 0));
        screen.take_damage();
        screen.write(b"\x1b[2J");
        assert_eq!(screen.take_damage(), Some((0, 3)));
        assert_eq!(screen.row(1), &[b' '; 10]);
        screen.write(b"\x1b[1\na");
        assert_eq!((screen.row(1)[0], screen.cursor()), (b'a', (1, 1)));
    }

    #[test]
    fn reports_changed_rows_once() {
        let mut screen = screen(10, 5);
        assert_eq!(screen.take_damage(), None);
        screen.write(b"a\nb");
        assert_eq!(screen.take_damage(), Some((0, 1)));
        assert_eq!(screen.take_damage(), None);
        screen.write(b"c");
        assert_eq!(screen.take_damage(), Some((1, 1)));
        screen.write(b"\n\n\n\n");
        assert_eq!(screen.take_damage(), Some((0, 4)));
    }

    #[test]
    fn keeps_the_cursor_line_when_shrinking() {
        let mut screen = screen(10, 5);
        screen.write(b"1\n2\n3\n4 wide\n5");
        screen.resize(4, 2);
        assert_eq!((screen.row(0), screen.row(1)), (&b"4 wi"[..], &b"5   "[..]));
        assert_eq!(screen.cursor(), (1, 1));
        screen.resize(10, 5);
        assert_eq!(screen.row(0), b"4 wide    ");
        assert_eq!(screen.row(2), b"          ");
        screen.resize(usize::MAX, usize::MAX);
        assert_eq!((screen.row(0).len(), screen.visible_rows()), (MAX_COLUMNS, MAX_ROWS));
    }
}