use crate::canvas::{CHARACTER_WIDTH, LINE_HEIGHT};
use crate::{Canvas, Color, Rect, Theme};

/// A reusable push-button control. The application owns hit testing and the
/// action associated with the button.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Button<'a> {
    pub area: Rect,
    pub label: &'a str,
    pub enabled: bool,
}

impl<'a> Button<'a> {
    pub const fn new(area: Rect, label: &'a str) -> Self {
        Self {
            area,
            label,
            enabled: true,
        }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.enabled && self.area.contains(x, y)
    }

    pub fn draw<const N: usize>(&self, canvas: &mut Canvas<N>, theme: &Theme, active: bool) -> bool {
        let fill = if active && self.enabled {
            theme.surface_active
        } else {
            theme.surface
        };
        let ink = if !self.enabled {
            theme.muted
        } else if active {
            theme.accent
        } else {
            theme.text
        };
        let mut ok = canvas.rect(
            self.area.x,
            self.area.y,
            self.area.width,
            self.area.height,
            fill,
        );
        if self.area.height >= LINE_HEIGHT {
            let columns = (self.area.width / CHARACTER_WIDTH).max(0) as usize;
            let label = fit_single_line(self.label, columns);
            let x = self.area.x
                + (self.area.width - display_columns(label) as i32 * CHARACTER_WIDTH) / 2;
            let y = self.area.y + (self.area.height - LINE_HEIGHT) / 2;
            ok &= canvas.text_utf8(x, y, label, ink);
        }
        ok
    }
}

/// A single-line label which truncates rather than spilling into its neighbors.
pub struct Label<'a> {
    pub area: Rect,
    pub text: &'a str,
    pub color: Color,
}

impl<'a> Label<'a> {
    pub const fn new(area: Rect, text: &'a str, color: Color) -> Self {
        Self { area, text, color }
    }

    pub fn draw<const N: usize>(&self, canvas: &mut Canvas<N>) -> bool {
        if self.area.height < LINE_HEIGHT {
            return true;
        }
        let columns = (self.area.width / CHARACTER_WIDTH).max(0) as usize;
        let text = fit_single_line(self.text, columns);
        canvas.text_utf8(self.area.x, self.area.y, text, self.color)
    }
}

/// Selection and scrolling state shared by file lists and other row-based UI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ListView {
    selected: usize,
    offset: usize,
    row_height: i32,
}

impl ListView {
    pub const fn new(row_height: i32) -> Self {
        Self {
            selected: 0,
            offset: 0,
            row_height: if row_height > 0 { row_height } else { LINE_HEIGHT },
        }
    }

    pub fn selected(&self) -> usize {
        self.selected
    }

    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn move_selection(&mut self, delta: i32, len: usize) {
        if len == 0 {
            self.selected = 0;
            self.offset = 0;
            return;
        }
        let last = len - 1;
        self.selected = if delta < 0 {
            self.selected.saturating_sub(delta.saturating_neg() as usize)
        } else {
            self.selected.saturating_add(delta as usize)
        }
        .min(last);
    }

    pub fn ensure_visible(&mut self, len: usize, visible_rows: usize) {
        if len == 0 {
            self.selected = 0;
            self.offset = 0;
            return;
        }
        self.selected = self.selected.min(len - 1);
        let visible = visible_rows.max(1);
        if self.selected < self.offset {
            self.offset = self.selected;
        } else if self.selected >= self.offset.saturating_add(visible) {
            self.offset = self.selected + 1 - visible;
        }
        self.offset = self.offset.min(len.saturating_sub(visible));
    }

    pub fn scroll(&mut self, steps: i8, len: usize, visible_rows: usize) {
        if len == 0 {
            self.offset = 0;
            return;
        }
        let visible = visible_rows.max(1);
        let max_offset = len.saturating_sub(visible);
        self.offset = if steps < 0 {
            self.offset.saturating_sub((steps as i16).saturating_neg() as usize)
        } else {
            self.offset.saturating_add(steps as usize)
        }
        .min(max_offset);
    }

    pub fn draw<const N: usize>(
        &self,
        canvas: &mut Canvas<N>,
        area: Rect,
        items: &[&str],
        theme: &Theme,
    ) -> bool {
        let rows = (area.height / self.row_height).max(0) as usize;
        let mut ok = canvas.rect(area.x, area.y, area.width, area.height, theme.background);
        for row in 0..rows {
            let index = self.offset + row;
            let Some(item) = items.get(index) else {
                break;
            };
            let y = area.y + row as i32 * self.row_height;
            let selected = index == self.selected;
            if selected {
                ok &= canvas.rect(
                    area.x,
                    y,
                    area.width,
                    self.row_height,
                    theme.selection,
                );
            }
            let label = Label::new(
                Rect::new(area.x + 4, y + (self.row_height - LINE_HEIGHT) / 2, area.width - 8, LINE_HEIGHT),
                item,
                if selected { theme.accent } else { theme.text },
            );
            ok &= label.draw(canvas);
        }
        ok
    }
}

fn display_columns(text: &str) -> usize {
    let mut columns = 0;
    for character in text.chars() {
        match character {
            '\n' | '\r' => break,
            '\t' => columns += 8 - columns % 8,
            _ => columns += 1,
        }
    }
    columns
}

fn fit_single_line(text: &str, columns: usize) -> &str {
    if columns == 0 {
        return "";
    }
    let mut count = 0;
    for (index, character) in text.char_indices() {
        if matches!(character, '\n' | '\r') {
            return &text[..index];
        }
        let width = if character == '\t' { 8 - count % 8 } else { 1 };
        if count + width > columns {
            return &text[..index];
        }
        count += width;
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_use_content_coordinates_and_respect_enabled_state() {
        let button = Button::new(Rect::new(10, 20, 80, 32), "Open");
        assert!(button.contains(10, 20));
        assert!(!button.contains(90, 20));
        let mut disabled = button;
        disabled.enabled = false;
        assert!(!disabled.contains(10, 20));
    }

    #[test]
    fn list_selection_and_scrolling_stay_in_bounds() {
        let mut list = ListView::new(16);
        list.move_selection(20, 10);
        assert_eq!(list.selected(), 9);
        list.ensure_visible(10, 3);
        assert_eq!(list.offset(), 7);
        list.scroll(-20, 10, 3);
        assert_eq!(list.offset(), 0);
        list.move_selection(-20, 10);
        assert_eq!(list.selected(), 0);
        list.move_selection(1, 0);
        assert_eq!(list.selected(), 0);
    }

    #[test]
    fn labels_truncate_by_characters_not_bytes() {
        assert_eq!(fit_single_line("a€b", 2), "a€");
        assert_eq!(fit_single_line("abc", 0), "");
        assert_eq!(fit_single_line("abc", 8), "abc");
        assert_eq!(fit_single_line("a\nb", 8), "a");
        assert_eq!(fit_single_line("a\tb", 7), "a");
        assert_eq!(fit_single_line("a\tb", 8), "a\t");
        assert_eq!(display_columns("a\tb"), 9);
    }

    #[test]
    fn short_controls_do_not_emit_text_outside_their_bounds() {
        let theme = Theme::NIGHTFALL;
        let mut canvas = Canvas::new();
        let button = Button::new(Rect::new(0, 0, 80, 8), "Open");
        assert!(button.draw(&mut canvas, &theme, false));
        assert!(canvas
            .commands()
            .iter()
            .all(|command| command.kind != mantos_sdk::DrawCommand::GLYPH));

        let mut canvas = Canvas::new();
        let label = Label::new(Rect::new(0, 0, 80, 8), "text", theme.text);
        assert!(label.draw(&mut canvas));
        assert!(canvas.commands().is_empty());
    }
}
