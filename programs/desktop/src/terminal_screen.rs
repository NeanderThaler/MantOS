/// The grid fits a full-screen window at 1920x1080 with 8x16 characters.
pub const MAX_COLUMNS: usize = 240;
pub const MAX_ROWS: usize = 64;
/// Lines kept for each terminal. All but `MAX_ROWS` are scrollback.
pub const LINES: usize = 512;
const HISTORY: usize = LINES - MAX_ROWS;
const TAB: usize = 8;
const ESCAPE: u8 = 0x1b;

/// Memory for the text of one terminal.
pub type Text = [[u8; MAX_COLUMNS]; LINES];

/// Progress through an ANSI escape sequence.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Sequence {
    None,
    Started,
    /// Holds two numbers and the place of the current one.
    Control([usize; 2], usize),
}

/// Text of one terminal. Cells hold Latin-1 characters.
pub struct TerminalScreen {
    /// A ring, so that scrolling does not move any text.
    lines: &'static mut Text,
    /// The line at the top of the screen, when it is not scrolled back.
    first: usize,
    /// How many lines before it are scrollback.
    history: usize,
    /// How many of those are scrolled into view.
    scrolled: usize,
    columns: usize,
    rows: usize,
    row: usize,
    column: usize,
    utf8_lead: u8,
    sequence: Sequence,
    damage: Option<(usize, usize)>,
}

impl TerminalScreen {
    pub fn new(lines: &'static mut Text) -> Self {
        lines.fill([b' '; MAX_COLUMNS]);
        Self {
            lines,
            first: 0,
            history: 0,
            scrolled: 0,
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
        self.lines.fill([b' '; MAX_COLUMNS]);
        self.first = 0;
        self.history = 0;
        self.scrolled = 0;
        self.row = 0;
        self.column = 0;
        self.utf8_lead = 0;
        self.sequence = Sequence::None;
        self.mark_all();
    }

    fn line(&mut self, row: usize) -> &mut [u8; MAX_COLUMNS] {
        &mut self.lines[(self.first + row) % LINES]
    }

    /// Moves the first line of the screen into the scrollback.
    fn advance(&mut self) {
        self.first = (self.first + 1) % LINES;
        self.history = (self.history + 1).min(HISTORY);
        // This held the oldest scrollback line until now.
        self.line(MAX_ROWS - 1).fill(b' ');
    }

    /// Changes the visible size. Text is not wrapped again, but the line with
    /// the cursor stays visible. Lines that do not fit move to the scrollback,
    /// and return when the window grows. So does text hidden on the right.
    pub fn resize(&mut self, columns: usize, rows: usize) {
        let columns = columns.clamp(1, MAX_COLUMNS);
        let rows = rows.clamp(1, MAX_ROWS);
        if (columns, rows) == (self.columns, self.rows) {
            return;
        }
        while self.row >= rows {
            self.advance();
            self.row -= 1;
        }
        if rows > self.rows && self.row + 1 == self.rows {
            let returned = self.history.min(rows - self.rows);
            self.first = (self.first + LINES - returned) % LINES;
            self.history -= returned;
            self.row += returned;
        }
        self.columns = columns;
        self.rows = rows;
        self.column = self.column.min(columns - 1);
        self.scrolled = 0;
        self.mark_all();
    }

    fn mark(&mut self, row: usize) {
        self.damage = Some(match self.damage {
            Some((first, last)) => (first.min(row), last.max(row)),
            None => (row, row),
        });
    }

    fn mark_all(&mut self) {
        self.damage = Some((0, self.rows - 1));
    }

    fn next_line(&mut self) {
        self.column = 0;
        if self.row + 1 < self.rows {
            self.row += 1;
            return;
        }
        self.advance();
        // A smaller window may have hidden text below the last row.
        self.line(self.rows - 1).fill(b' ');
        if self.scrolled != 0 {
            // Keep showing the same lines.
            self.scrolled = (self.scrolled + 1).min(self.history);
        }
        self.mark_all();
    }

    fn put(&mut self, character: u8) {
        let column = self.column;
        self.line(self.row)[column] = character;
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
                for row in 0..MAX_ROWS {
                    self.line(row).fill(b' ');
                }
                self.mark_all();
            }
            (b'K', 0) => {
                let column = self.column;
                self.line(self.row)[column..].fill(b' ');
            }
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
                    let column = self.column;
                    self.line(self.row)[column] = b' ';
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

    /// Scrolls back by a number of lines, or forward if it is negative.
    pub fn scroll(&mut self, lines: isize) {
        let scrolled = self.scrolled.saturating_add_signed(lines).min(self.history);
        if scrolled != self.scrolled {
            self.scrolled = scrolled;
            self.mark_all();
        }
    }

    pub fn scroll_to_end(&mut self) {
        self.scroll(isize::MIN);
    }

    /// While scrolled back, returns the first visible line and the number of
    /// all lines.
    pub fn scroll_position(&self) -> Option<(usize, usize)> {
        (self.scrolled != 0).then(|| (self.history - self.scrolled, self.history + self.rows))
    }

    pub fn visible_rows(&self) -> usize {
        self.rows
    }

    /// Returns a visible row, which is scrollback if the screen is scrolled.
    pub fn row(&self, row: usize) -> &[u8] {
        let line = (self.first + LINES - self.scrolled + row) % LINES;
        &self.lines[line][..self.columns]
    }

    /// Returns the visible row and column of the cursor, unless it is scrolled
    /// out of view.
    pub fn cursor(&self) -> Option<(usize, usize)> {
        let row = self.row + self.scrolled;
        (row < self.rows).then_some((row, self.column))
    }

    /// Returns the first and last visible row changed since the previous call.
    pub fn take_damage(&mut self) -> Option<(usize, usize)> {
        let damage = self.damage.take()?;
        if self.scrolled != 0 {
            // Changed rows are elsewhere on the screen, and so is the position.
            return Some((0, self.rows - 1));
        }
        Some(damage)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn text() -> &'static mut Text {
        std::vec![[0; MAX_COLUMNS]; LINES].leak().try_into().unwrap()
    }

    fn screen(columns: usize, rows: usize) -> TerminalScreen {
        let mut screen = TerminalScreen::new(text());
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
        assert_eq!(screen.cursor(), Some((1, 9)));
        screen.write(&[0, 1, 127, 255]);
        assert_eq!(screen.cursor(), Some((1, 9)));
    }

    #[test]
    fn wraps_at_the_window_width_and_scrolls() {
        let mut screen = screen(4, 2);
        screen.write(b"abcdef\ngh");
        assert_eq!((screen.row(0), screen.row(1)), (&b"ef  "[..], &b"gh  "[..]));
        assert_eq!(screen.cursor(), Some((1, 2)));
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
        assert_eq!((&screen.row(0)[..4], screen.cursor()), (&b"ox  "[..], Some((0, 2))));
        // Sequences may arrive in pieces and positions may be out of range.
        screen.write(b"\x1b");
        screen.write(b"[9");
        screen.write(b"9;99H");
        assert_eq!(screen.cursor(), Some((3, 9)));
        screen.write(b"\x1b[1;31m\x1b[?25l\x1b[H");
        assert_eq!(screen.cursor(), Some((0, 0)));
        screen.take_damage();
        screen.write(b"\x1b[2J");
        assert_eq!(screen.take_damage(), Some((0, 3)));
        assert_eq!(screen.row(1), &[b' '; 10]);
        screen.write(b"\x1b[1\na");
        assert_eq!((screen.row(1)[0], screen.cursor()), (b'a', Some((1, 1))));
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
    fn resizing_keeps_the_cursor_line_and_returns_hidden_text() {
        let mut screen = screen(10, 5);
        screen.write(b"1\n2\n3\n4 wide\n5");
        screen.resize(4, 2);
        assert_eq!((screen.row(0), screen.row(1)), (&b"4 wi"[..], &b"5   "[..]));
        assert_eq!(screen.cursor(), Some((1, 1)));
        screen.resize(10, 5);
        assert_eq!((screen.row(0)[0], screen.row(3)), (b'1', &b"4 wide    "[..]));
        assert_eq!(screen.cursor(), Some((4, 1)));

        // With the cursor further up, the rows below it are only hidden.
        screen.write(b"\x1b[1;1H");
        screen.resize(10, 2);
        screen.resize(10, 5);
        assert_eq!((screen.row(4)[0], screen.cursor()), (b'5', Some((0, 0))));
        screen.resize(usize::MAX, usize::MAX);
        assert_eq!((screen.row(0).len(), screen.visible_rows()), (MAX_COLUMNS, MAX_ROWS));
    }

    #[test]
    fn scrolls_back_and_stays_there_while_text_arrives() {
        let mut screen = screen(8, 3);
        screen.write(b"1\n2\n3\n4\n5");
        assert_eq!(screen.scroll_position(), None);
        screen.scroll(1);
        assert_eq!((screen.row(0)[0], screen.row(2)[0]), (b'2', b'4'));
        assert_eq!((screen.scroll_position(), screen.cursor()), (Some((1, 5)), None));
        screen.take_damage();
        screen.write(b"\n6");
        assert_eq!(screen.row(0)[0], b'2');
        assert_eq!(screen.take_damage(), Some((0, 2)));
        screen.scroll(100);
        assert_eq!(screen.row(0)[0], b'1');
        screen.scroll(-1);
        assert_eq!(screen.row(0)[0], b'2');
        screen.scroll_to_end();
        assert_eq!((screen.row(2)[0], screen.cursor()), (b'6', Some((2, 1))));
    }

    #[test]
    fn a_full_scrollback_drops_the_oldest_lines() {
        let mut screen = screen(8, 3);
        for line in 0..LINES * 2 {
            screen.write(std::format!("{line}\n").as_bytes());
        }
        screen.scroll(isize::MAX);
        // The screen itself shows the last two lines and an empty one.
        let oldest = std::format!("{:<8}", LINES * 2 - 2 - HISTORY);
        assert_eq!(screen.row(0), oldest.as_bytes());
        // Growing must not reveal old lines below the text.
        screen.scroll_to_end();
        screen.write(b"\x1b[2J\x1b[H");
        screen.resize(8, MAX_ROWS);
        assert!((0..MAX_ROWS).all(|row| screen.row(row) == [b' '; 8]));
    }
}
