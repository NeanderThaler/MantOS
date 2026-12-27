//! Small Nightfall drawing helpers shared by desktop applications.

use mantos_gui::{Canvas, Color, Label, Rect, TextBuffer, Theme};

use crate::browser::PATH_CAPACITY;

const DIVIDER: Color = [0x24, 0x49, 0x3a];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Look {
    Action,
    /// The current view: an edge and a bar below the label, not only a color.
    Selected,
    Unselected,
}

/// One line of text from `x`, cut off before `right`.
pub fn draw_text<const N: usize>(
    canvas: &mut Canvas<N>,
    x: i32,
    y: i32,
    right: i32,
    text: &str,
    color: Color,
) {
    let _ = Label::new(Rect::new(x, y, right - x, 16), text, color).draw(canvas);
}

/// A rectangle with small rounded corners.
pub fn rounded<const N: usize>(canvas: &mut Canvas<N>, area: Rect, color: Color) {
    canvas.rect(area.x + 3, area.y, area.width - 6, area.height, color);
    canvas.rect(
        area.x + 1,
        area.y + 1,
        area.width - 2,
        area.height - 2,
        color,
    );
    canvas.rect(area.x, area.y + 3, area.width, area.height - 6, color);
}

pub fn paint_button<const N: usize>(canvas: &mut Canvas<N>, area: Rect, label: &str, look: Look) {
    let theme = Theme::NIGHTFALL;
    let (edge, fill, ink) = match look {
        Look::Action => (theme.surface, theme.surface, theme.text),
        Look::Selected => (theme.accent, theme.surface, theme.accent),
        Look::Unselected => (DIVIDER, theme.background, theme.muted),
    };
    rounded(canvas, area, edge);
    rounded(canvas, area.inset(1), fill);
    if look == Look::Selected {
        canvas.rect(
            area.x + 8,
            area.bottom() - 8,
            area.width - 16,
            3,
            theme.accent,
        );
    }
    let x = area.x + (area.width - 8 * label.chars().count() as i32).max(0) / 2;
    draw_text(
        canvas,
        x,
        area.y + (area.height - 16) / 2,
        area.right(),
        label,
        ink,
    );
}

/// The first `columns` characters.
pub fn shortened(text: &str, columns: usize) -> &str {
    let end = text
        .char_indices()
        .nth(columns)
        .map_or(text.len(), |(end, _)| end);
    &text[..end]
}

/// A path in at most `columns` characters. It keeps the end: as many whole
/// folders as fit, else the name, else the end of the name.
pub fn shorten_path(path: &str, columns: usize) -> TextBuffer<PATH_CAPACITY> {
    let mut output = TextBuffer::with_capacity();
    let length = path.chars().count();
    if length <= columns {
        let _ = output.insert(path);
        return output;
    }
    let dots = if columns > 3 { "..." } else { "" };
    let name = &path[path.rfind('/').map_or(0, |slash| slash + 1)..];
    let folders = path
        .match_indices('/')
        .map(|(slash, _)| &path[slash..])
        .find(|tail| tail.len() > 1 && dots.len() + tail.chars().count() <= columns);
    let (prefix, tail) = match folders {
        Some(tail) => (dots, tail),
        None if !name.is_empty() && name.chars().count() <= columns => ("", name),
        None => {
            let skip = length.saturating_sub(columns - dots.len());
            let start = path
                .char_indices()
                .nth(skip)
                .map_or(path.len(), |(start, _)| start);
            (dots, &path[start..])
        }
    };
    let _ = output.insert(prefix);
    let _ = output.insert(tail);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_paths_keep_their_end() {
        let path = "/home/user/documents/notes.txt";
        assert_eq!(shorten_path(path, 30).as_str(), path);
        assert_eq!(shorten_path(path, 25).as_str(), ".../documents/notes.txt");
        assert_eq!(shorten_path(path, 14).as_str(), ".../notes.txt");
        assert_eq!(shorten_path(path, 10).as_str(), "notes.txt");
        assert_eq!(shorten_path(path, 8).as_str(), "...s.txt");
        assert_eq!(shorten_path("/a/long/folder/", 12).as_str(), ".../folder/");
        assert_eq!(shorten_path("/€€€€€€€€", 6).as_str(), "...€€€");
        assert_eq!(shorten_path(path, 0).as_str(), "");
    }

    #[test]
    fn shortened_text_uses_character_boundaries() {
        assert_eq!(shortened("a€b", 2), "a€");
        assert_eq!(shortened("abc", 0), "");
        assert_eq!(shortened("abc", 8), "abc");
    }
}
