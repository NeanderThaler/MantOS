pub const COLUMNS: usize = 40;
pub const ROWS: usize = 15;
pub const CELL_COUNT: usize = COLUMNS * ROWS;

#[derive(Clone, Copy)]
pub struct TerminalScreen {
    cells: [u8; CELL_COUNT],
    row: usize,
    column: usize,
}

impl TerminalScreen {
    pub const fn new() -> Self {
        Self {
            cells: [b' '; CELL_COUNT],
            row: 0,
            column: 0,
        }
    }

    pub fn clear(&mut self) {
        self.cells = [b' '; CELL_COUNT];
        self.row = 0;
        self.column = 0;
    }

    fn index(&self) -> usize {
        self.row * COLUMNS + self.column
    }

    fn scroll(&mut self) {
        for row in 1..ROWS {
            let source = row * COLUMNS;
            let destination = (row - 1) * COLUMNS;
            self.cells.copy_within(source..source + COLUMNS, destination);
        }
        let last = (ROWS - 1) * COLUMNS;
        self.cells[last..last + COLUMNS].fill(b' ');
        self.row = ROWS - 1;
        self.column = 0;
    }

    fn advance(&mut self) {
        self.column += 1;
        if self.column == COLUMNS {
            self.column = 0;
            if self.row + 1 == ROWS {
                self.scroll();
            } else {
                self.row += 1;
            }
        }
    }

    pub fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            match byte {
                b'\n' => {
                    self.column = 0;
                    if self.row + 1 == ROWS {
                        self.scroll();
                    } else {
                        self.row += 1;
                    }
                }
                b'\r' => self.column = 0,
                8 => {
                    if self.column > 0 {
                        self.column -= 1;
                    } else if self.row > 0 {
                        self.row -= 1;
                        self.column = COLUMNS - 1;
                    }
                    self.cells[self.index()] = b' ';
                }
                32..=126 => {
                    self.cells[self.index()] = byte;
                    self.advance();
                }
                _ => {}
            }
        }
    }

    pub fn cells(&self) -> &[u8; CELL_COUNT] {
        &self.cells
    }

    pub fn cursor(&self) -> (usize, usize) {
        (self.row, self.column)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_lines_and_backspace() {
        let mut screen = TerminalScreen::new();
        screen.write(b"abc\nxy");
        assert_eq!(screen.cells()[0..3], *b"abc");
        assert_eq!(screen.cells()[COLUMNS..COLUMNS + 2], *b"xy");
        screen.write(b"\x08 ");
        assert_eq!(screen.cells()[COLUMNS + 1], b' ');
    }

    #[test]
    fn wraps_and_scrolls_at_bottom() {
        let mut screen = TerminalScreen::new();
        for _ in 0..ROWS {
            screen.write(b"line\n");
        }
        screen.write(b"last");
        assert_eq!(screen.cursor(), (ROWS - 1, 4));
        screen.write(b"\nmore");
        let last_row = (ROWS - 1) * COLUMNS;
        assert_eq!(&screen.cells()[last_row..last_row + 4], b"more");
    }

    #[test]
    fn ignores_non_printable_bytes() {
        let mut screen = TerminalScreen::new();
        screen.write(&[0, 1, 127, 255]);
        assert_eq!(screen.cursor(), (0, 0));
    }
}
