//! Terminal text, wrapping, scrolling, editing, and selection.

/// The grid fits a full-screen window at 2560x1600 with 8x16 characters.
pub const MAX_COLUMNS: usize = 320;
pub const MAX_ROWS: usize = 96;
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

/// A line and the number of characters before a place in it. Lines are counted
/// from the first one ever shown, so scrolling does not change them.
type Position = (usize, usize);

fn join(a: Option<(usize, usize)>, b: Option<(usize, usize)>) -> Option<(usize, usize)> {
    match (a, b) {
        (Some(a), Some(b)) => Some((a.0.min(b.0), a.1.max(b.1))),
        _ => a.or(b),
    }
}

/// Text of one terminal. Cells hold Latin-1 characters.
pub struct TerminalScreen {
    /// A ring, so that scrolling does not move any text.
    lines: &'static mut Text,
    /// Which lines continue on the next one, because they were too long.
    wrapped: [bool; LINES],
    /// The cursor is on a new line only because the last one was full.
    wrapping: bool,
    /// The number of the line at the top of the screen, when it is not scrolled
    /// back. The place in the ring is the remainder of dividing by `LINES`.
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
    /// Where selecting started, and where it ends now.
    selection: Option<(Position, Position)>,
    damage: Option<(usize, usize)>,
    /// Displayed rows whose highlighting changed.
    selection_damage: Option<(usize, usize)>,
}

impl TerminalScreen {
    pub fn new(lines: &'static mut Text) -> Self {
        lines.fill([b' '; MAX_COLUMNS]);
        Self {
            lines,
            wrapped: [false; LINES],
            wrapping: false,
            first: 0,
            history: 0,
            scrolled: 0,
            columns: 80,
            rows: 25,
            row: 0,
            column: 0,
            utf8_lead: 0,
            sequence: Sequence::None,
            selection: None,
            damage: None,
            selection_damage: None,
        }
    }

    pub fn clear(&mut self) {
        self.lines.fill([b' '; MAX_COLUMNS]);
        self.wrapped = [false; LINES];
        self.wrapping = false;
        self.selection = None;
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

    /// Changes one character. Text that changes is no longer selected.
    fn set(&mut self, column: usize, character: u8) {
        let selected = self.selected_in(self.first + self.row);
        let cell = &mut self.line(self.row)[column];
        let changed = core::mem::replace(cell, character) != character;
        if changed && selected.is_some_and(|(from, to)| (from..to).contains(&column)) {
            self.deselect();
        }
    }

    /// Clears a line from a column on.
    fn erase(&mut self, row: usize, column: usize) {
        let number = self.first + row;
        let selected = self.selected_in(number).is_some_and(|(_, to)| to > column);
        if selected && self.line(row)[column..].iter().any(|&character| character != b' ') {
            self.deselect();
        }
        self.line(row)[column..].fill(b' ');
        self.wrapped[number % LINES] = false;
    }

    /// Moves the first line of the screen into the scrollback.
    fn advance(&mut self) {
        self.first += 1;
        self.history = (self.history + 1).min(HISTORY);
        let oldest = self.first - self.history;
        if self.selection.is_some_and(|(start, end)| start.min(end).0 < oldest) {
            self.deselect();
        }
        // This held the oldest scrollback line until now.
        self.erase(MAX_ROWS - 1, 0);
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
            self.first -= returned;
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
        self.damage = join(self.damage, Some((row, row)));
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
        self.erase(self.rows - 1, 0);
        if self.scrolled != 0 {
            // Keep showing the same lines.
            self.scrolled = (self.scrolled + 1).min(self.history);
        }
        self.mark_all();
    }

    fn put(&mut self, character: u8) {
        self.set(self.column, character);
        if self.wrapping {
            self.wrapping = false;
            self.wrapped[(self.first + self.row - 1) % LINES] = true;
        }
        self.column += 1;
        if self.column == self.columns {
            self.next_line();
            self.wrapping = true;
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
                self.wrapping = false;
            }
            (b'J', 2) => {
                for row in 0..MAX_ROWS {
                    self.erase(row, 0);
                }
                self.mark_all();
            }
            (b'K', 0) => self.erase(self.row, self.column),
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
            // Control characters move the cursor away from the wrapped text.
            self.wrapping &= byte >= b' ';
            match byte {
                b'\n' => {
                    self.wrapped[(self.first + self.row) % LINES] = false;
                    self.next_line();
                }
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
                        self.wrapped[(self.first + self.row) % LINES] = false;
                    }
                    self.set(self.column, b' ');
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

    /// Starts selecting at a visible row, before the given column.
    pub fn select(&mut self, row: usize, column: usize) {
        self.deselect();
        let position = self.position(row, column);
        self.selection = Some((position, position));
    }

    /// Moves the end of the selection, unless its text has changed meanwhile.
    pub fn extend_selection(&mut self, row: usize, column: usize) {
        let position = self.position(row, column);
        if let Some((_, end)) = &mut self.selection {
            let old = core::mem::replace(end, position);
            if old != position {
                self.mark_selection(old.0.min(position.0), old.0.max(position.0));
            }
        }
    }

    pub fn deselect(&mut self) {
        if let Some((start, end)) = self.selection.take() {
            self.mark_selection(start.0.min(end.0), start.0.max(end.0));
        }
    }

    pub fn has_selection(&self) -> bool {
        self.selection.is_some_and(|(start, end)| start != end)
    }

    fn position(&self, row: usize, column: usize) -> Position {
        (self.first - self.scrolled + row.min(self.rows - 1), column.min(self.columns))
    }

    /// Marks the displayed ones of a range of lines.
    fn mark_selection(&mut self, from: usize, to: usize) {
        let top = self.first - self.scrolled;
        if to >= top && from < top + self.rows {
            let rows = (from.saturating_sub(top), (to - top).min(self.rows - 1));
            self.selection_damage = join(self.selection_damage, Some(rows));
        }
    }

    /// Returns the first selected column of a line and the one after the last.
    fn selected_in(&self, line: usize) -> Option<(usize, usize)> {
        let (a, b) = self.selection?;
        let (start, end) = (a.min(b), a.max(b));
        let from = if line == start.0 { start.1 } else { 0 };
        let to = if line == end.0 { end.1.min(self.columns) } else { self.columns };
        ((start.0..=end.0).contains(&line) && from < to).then_some((from, to))
    }

    /// Returns the selected columns of a visible row.
    pub fn selected(&self, row: usize) -> Option<(usize, usize)> {
        self.selected_in(self.first - self.scrolled + row)
    }

    /// Copies the selected text and returns its length. Lines that were too
    /// long for the window are joined again, and empty space after the end of
    /// a line is left out.
    pub fn copy(&self, output: &mut [u8]) -> usize {
        let Some((a, b)) = self.selection else {
            return 0;
        };
        let last = a.max(b).0;
        let mut length = 0;
        for number in a.min(b).0..=last {
            let line = &self.lines[number % LINES][..self.columns];
            let continues = self.wrapped[number % LINES];
            let used = if continues { line.len() } else { line.trim_ascii_end().len() };
            let (from, to) = self.selected_in(number).unwrap_or((0, 0));
            let text = line.get(from..to.min(used)).unwrap_or(&[]);
            let end: &[u8] = if continues || number == last { b"" } else { b"\n" };
            for part in [text, end] {
                let Some(target) = output.get_mut(length..length + part.len()) else {
                    return length;
                };
                target.copy_from_slice(part);
                length += part.len();
            }
        }
        length
    }

    pub fn visible_rows(&self) -> usize {
        self.rows
    }

    /// Returns a visible row, which is scrollback if the screen is scrolled.
    pub fn row(&self, row: usize) -> &[u8] {
        let line = (self.first - self.scrolled + row) % LINES;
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
        let selection = self.selection_damage.take();
        let mut damage = self.damage.take();
        if self.scrolled != 0 && damage.is_some() {
            // Changed rows are elsewhere on the screen, and so is the position.
            damage = Some((0, self.rows - 1));
        }
        join(damage, selection)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text() -> &'static mut Text {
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

    fn copied(screen: &TerminalScreen) -> std::string::String {
        let mut output = [0; 200];
        let length = screen.copy(&mut output);
        output[..length].iter().map(|&byte| char::from(byte)).collect()
    }

    #[test]
    fn copies_the_selected_text_in_either_direction() {
        let mut screen = screen(10, 5);
        screen.write("one two\n\nß 3   \nfour".as_bytes());
        screen.select(0, 4);
        assert_eq!((screen.selected(0), copied(&screen)), (None, "".into()));
        screen.extend_selection(3, 2);
        assert_eq!(copied(&screen), "two\n\nß 3\nfo");
        assert_eq!((screen.selected(0), screen.selected(1)), (Some((4, 10)), Some((0, 10))));
        assert_eq!((screen.selected(3), screen.selected(4)), (Some((0, 2)), None));
        screen.select(3, 2);
        screen.extend_selection(0, 4);
        assert_eq!(copied(&screen), "two\n\nß 3\nfo");
        // A space between words counts, the empty rest of a line does not.
        screen.select(0, 0);
        screen.extend_selection(0, 4);
        assert_eq!(copied(&screen), "one ");
        screen.extend_selection(99, 99);
        assert_eq!(copied(&screen), "one two\n\nß 3\nfour\n");
    }

    #[test]
    fn copying_joins_lines_only_if_text_was_wrapped() {
        let mut screen = screen(4, 6);
        screen.write(b"abc defg\x08h\nx");
        screen.select(0, 0);
        screen.extend_selection(5, 4);
        assert_eq!(copied(&screen).trim_end(), "abc defh\n\nx");
        // Programs that fill the window place each row themselves.
        screen.write(b"\x1b[2J\x1b[1;1Habcd\x1b[2;1Hefgh\x1b[3;1Hx");
        screen.select(0, 0);
        screen.extend_selection(2, 4);
        assert_eq!(copied(&screen), "abcd\nefgh\nx");
    }

    #[test]
    fn a_selection_stays_on_its_text_until_that_changes() {
        let mut screen = screen(8, 3);
        screen.write(b"1\n2\n3");
        screen.select(1, 0);
        screen.extend_selection(1, 1);
        screen.take_damage();
        // Other text on the same row does not matter.
        screen.write(b"\x1b[2;3Hx\x1b[3;2H\n4\n5");
        assert_eq!(copied(&screen), "2");
        assert!((0..3).all(|row| screen.selected(row).is_none()));
        screen.scroll(1);
        assert_eq!(screen.selected(0), Some((0, 1)));
        screen.take_damage();
        screen.extend_selection(1, 1);
        assert_eq!((screen.take_damage(), copied(&screen)), (Some((0, 1)), "2 x\n3".into()));
        screen.resize(5, 4);
        assert_eq!(copied(&screen), "2 x\n3");

        screen.write(b"\x1b[2;1H3");
        assert_eq!(copied(&screen), "2 x\n3");
        screen.write(b"\x1b[2;1H4");
        assert_eq!(copied(&screen), "");
        screen.select(0, 0);
        screen.extend_selection(0, 1);
        screen.write(b"\x1b[2J");
        assert_eq!(copied(&screen), "");
    }

    #[test]
    fn a_selection_ends_when_its_lines_are_dropped() {
        let mut screen = screen(8, 3);
        screen.write(b"old");
        screen.select(0, 0);
        screen.extend_selection(0, 3);
        for _ in 0..HISTORY + 2 {
            screen.write(b"\n");
        }
        assert_eq!(copied(&screen), "old");
        screen.write(b"\n");
        assert_eq!(copied(&screen), "");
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
