//! Draws only cells that differ from the last picture.

use mantos_sdk::terminal_screen::{TerminalScreen, MAX_COLUMNS, MAX_ROWS};
use mantos_sdk::{DrawCommand, GraphicsInfo};

const GLYPH_WIDTH: usize = 8;
const GLYPH_HEIGHT: usize = 16;

pub const BATCH: usize = 256;
pub const EMPTY_COMMAND: DrawCommand = DrawCommand {
    kind: 0,
    x: 0,
    y: 0,
    width: 0,
    height: 0,
    color: 0,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cell {
    pub character: u8,
    pub cursor: bool,
}

impl Cell {
    pub const EMPTY: Self = Self {
        character: 0,
        cursor: false,
    };
}

pub type Cells = [[Cell; MAX_COLUMNS]; MAX_ROWS];

fn glyph(character: u8) -> Option<u8> {
    match character {
        0x20..=0x7e | 0xa0..=0xff => Some(character),
        _ => None,
    }
}

pub struct View {
    info: GraphicsInfo,
    previous: &'static mut Cells,
    commands: &'static mut [DrawCommand; BATCH],
    count: usize,
    changed: bool,
    initialized: bool,
    cursor: Option<(usize, usize)>,
}

impl View {
    pub fn new(
        info: GraphicsInfo,
        previous: &'static mut Cells,
        commands: &'static mut [DrawCommand; BATCH],
    ) -> Self {
        Self {
            info,
            previous,
            commands,
            count: 0,
            changed: false,
            initialized: false,
            cursor: None,
        }
    }

    pub fn changed(&self) -> bool {
        self.changed
    }

    fn push(&mut self, command: DrawCommand, draw: &mut impl FnMut(&[DrawCommand]) -> bool) -> bool {
        if self.count == BATCH && !self.flush(draw) {
            return false;
        }
        self.commands[self.count] = command;
        self.count += 1;
        true
    }

    fn flush(&mut self, draw: &mut impl FnMut(&[DrawCommand]) -> bool) -> bool {
        let ok = self.count == 0 || draw(&self.commands[..self.count]);
        self.count = 0;
        ok
    }

    pub fn draw(&mut self, screen: &mut TerminalScreen) -> bool {
        self.draw_with(screen, |commands| mantos_sdk::graphics_draw(commands))
    }

    /// The closure makes change detection testable on the host.
    pub fn draw_with(
        &mut self,
        screen: &mut TerminalScreen,
        mut draw: impl FnMut(&[DrawCommand]) -> bool,
    ) -> bool {
        self.changed = false;
        let rows = screen.visible_rows();
        let foreground = self.info.rgb(230, 230, 230);
        let background = self.info.rgb(0, 0, 0);
        let cursor = screen.cursor();
        let previous_cursor = core::mem::replace(&mut self.cursor, cursor);
        let damage = screen.take_damage();
        let first_frame = !self.initialized;
        self.initialized = true;

        let mut first = rows;
        let mut last = 0;
        let mut needed = first_frame;
        if first_frame {
            first = 0;
            last = rows - 1;
            if !self.push(
                DrawCommand::rect(
                    0,
                    0,
                    self.info.width as i32,
                    self.info.height as i32,
                    background,
                ),
                &mut draw,
            ) {
                return false;
            }
            self.changed = true;
        }
        if let Some((from, to)) = damage {
            first = first.min(from);
            last = last.max(to);
            needed = true;
        }
        if previous_cursor != cursor {
            for row in [
                previous_cursor.map(|position| position.0),
                cursor.map(|position| position.0),
            ]
            .into_iter()
            .flatten()
            {
                if row < rows {
                    first = first.min(row);
                    last = last.max(row);
                    needed = true;
                }
            }
        }
        if !needed {
            return self.flush(&mut draw);
        }
        let columns = screen.row(0).len();
        let last = last.min(rows - 1);
        for row in first..=last {
            for column in 0..columns {
                let cell = Cell {
                    character: screen.row(row)[column],
                    cursor: cursor == Some((row, column)),
                };
                if self.previous[row][column] == cell {
                    continue;
                }
                let (back, ink) = if cell.cursor {
                    (foreground, background)
                } else {
                    (background, foreground)
                };
                let x = (column * GLYPH_WIDTH) as i32;
                let y = (row * GLYPH_HEIGHT) as i32;
                if !self.push(DrawCommand::rect(x, y, 8, 16, back), &mut draw) {
                    return false;
                }
                if let Some(character) = glyph(cell.character) {
                    if !self.push(DrawCommand::glyph(x, y, character, ink), &mut draw) {
                        return false;
                    }
                }
                self.previous[row][column] = cell;
                self.changed = true;
            }
        }
        self.flush(&mut draw)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use mantos_sdk::terminal_screen::{Text, LINES};

    fn text() -> &'static mut Text {
        std::vec![[0; MAX_COLUMNS]; LINES].leak().try_into().unwrap()
    }

    fn view() -> View {
        let info = GraphicsInfo {
            width: 240,
            height: 240,
            ..GraphicsInfo::EMPTY
        };
        let previous = std::vec![[Cell::EMPTY; MAX_COLUMNS]; MAX_ROWS]
            .leak()
            .try_into()
            .unwrap();
        let commands = std::vec![EMPTY_COMMAND; BATCH].leak().try_into().unwrap();
        View::new(info, previous, commands)
    }

    #[test]
    fn a_240_by_240_screen_fits_in_bounded_batches() {
        let mut view = view();
        let mut screen = TerminalScreen::new(text());
        screen.resize(240 / GLYPH_WIDTH, 240 / GLYPH_HEIGHT);
        let mut batches = std::vec![];
        assert!(view.draw_with(&mut screen, |commands| {
            assert!(commands.len() <= BATCH);
            batches.push(commands.len());
            true
        }));
        assert_eq!((screen.row(0).len(), screen.visible_rows()), (30, 15));
        assert_eq!(batches.iter().sum::<usize>(), 30 * 15 * 2 + 1);
        assert!(batches.len() > 1);
    }

    #[test]
    fn only_changed_cells_are_drawn() {
        let mut view = view();
        let mut screen = TerminalScreen::new(text());
        screen.resize(30, 15);
        assert!(view.draw_with(&mut screen, |_| true));
        screen.write(b"a");
        let mut commands = std::vec![];
        assert!(view.draw_with(&mut screen, |batch| {
            commands.extend_from_slice(batch);
            true
        }));
        assert_eq!(commands.len(), 4);
        assert!(commands.iter().all(|command| {
            (command.x == 0 || command.x == 8) && command.y == 0
        }));
        assert!(view.draw_with(&mut screen, |batch| {
            assert!(batch.is_empty());
            true
        }));
    }

    #[test]
    fn leaving_a_cursor_row_redraws_it_without_damage() {
        let mut view = view();
        let mut screen = TerminalScreen::new(text());
        screen.resize(10, 3);
        assert!(view.draw_with(&mut screen, |_| true));
        screen.write(b"\x1b[2;1H");
        screen.take_damage();
        let mut commands = std::vec![];
        assert!(view.draw_with(&mut screen, |batch| {
            commands.extend_from_slice(batch);
            true
        }));
        assert_eq!(commands.len(), 4);
        assert!(commands.iter().any(|command| command.y == 0));
        assert!(commands.iter().any(|command| command.y == 16));
    }
}
