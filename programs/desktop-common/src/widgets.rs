//! Reusable, fixed-capacity controls for the Nightfall desktop.
//!
//! The controls own their interaction state, while the application owns the
//! window focus and routes pointer and key events to them. Coordinates are
//! content-relative, like the other `mantos-gui` drawing helpers.

use mantos_gui::canvas::{CHARACTER_WIDTH, LINE_HEIGHT};
use mantos_gui::text::TEXT_CAPACITY;
use mantos_gui::{Canvas, Color, Key, KeyEvent, Label, Rect, TextBuffer, Theme};

use crate::display::rounded;

/// The largest number of rows shown by an open combo box.
pub const COMBO_MAX_VISIBLE_ROWS: usize = 6;

fn rounded_shape<const N: usize>(canvas: &mut Canvas<N>, area: Rect, color: Color) -> bool {
    if area.is_empty() {
        return true;
    }
    if area.width > 6 && area.height > 6 {
        rounded(canvas, area, color);
        !canvas.overflow()
    } else {
        canvas.rect(area.x, area.y, area.width, area.height, color)
    }
}

fn panel<const N: usize>(
    canvas: &mut Canvas<N>,
    area: Rect,
    theme: &Theme,
    fill: Color,
    edge: Color,
    focused: bool,
) -> bool {
    if area.is_empty() {
        return true;
    }
    let mut ok = rounded_shape(canvas, area, if focused { theme.accent } else { edge });
    let inner = area.inset(if focused { 2 } else { 1 });
    if !inner.is_empty() {
        ok &= rounded_shape(canvas, inner, fill);
    }
    // The extra bar makes focus visible even when the accent is hard to see.
    if focused && area.width >= 24 && area.height >= 24 {
        ok &= canvas.rect(
            area.x.saturating_add(8),
            area.bottom() - 4,
            area.width - 16,
            2,
            theme.accent,
        );
    }
    ok
}

fn draw_line<const N: usize>(canvas: &mut Canvas<N>, area: Rect, text: &str, color: Color) -> bool {
    if area.height < LINE_HEIGHT || area.width < CHARACTER_WIDTH {
        return true;
    }
    Label::new(
        Rect::new(area.x, area.y, area.width, LINE_HEIGHT),
        text,
        color,
    )
    .draw(canvas)
}

fn text_area(area: Rect) -> Rect {
    Rect::new(
        area.x.saturating_add(8),
        area.y.saturating_add(4),
        area.width.saturating_sub(16).max(0),
        area.height.saturating_sub(8).max(0),
    )
}

fn byte_at_column(text: &str, column: usize) -> usize {
    text.char_indices()
        .nth(column)
        .map_or(text.len(), |(index, _)| index)
}

/// A push button with pointer, keyboard and disabled state handling.
pub struct Button<'a> {
    pub area: Rect,
    pub label: &'a str,
    enabled: bool,
    focused: bool,
    hovered: bool,
    pressed: bool,
    pointer_down: bool,
    pointer_down_inside: bool,
}

impl<'a> Button<'a> {
    pub const fn new(area: Rect, label: &'a str) -> Self {
        Self {
            area,
            label,
            enabled: true,
            focused: false,
            hovered: false,
            pressed: false,
            pointer_down: false,
            pointer_down_inside: false,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    pub fn hovered(&self) -> bool {
        self.hovered
    }

    pub fn pressed(&self) -> bool {
        self.pressed
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.focused = false;
            self.hovered = false;
            self.pressed = false;
            self.pointer_down = false;
            self.pointer_down_inside = false;
        }
    }

    pub fn set_focus(&mut self, focused: bool) {
        self.focused = focused && self.enabled;
        if !self.focused {
            self.pressed = false;
            self.pointer_down = false;
            self.pointer_down_inside = false;
        }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.enabled && self.area.contains(x, y)
    }

    /// `left = true` starts a press on the first event and thereafter reports
    /// the held button. Activation requires both press and release inside.
    pub fn mouse(&mut self, x: i32, y: i32, left: bool) -> bool {
        if !self.enabled {
            self.pressed = false;
            self.hovered = false;
            self.pointer_down = false;
            self.pointer_down_inside = false;
            return false;
        }
        self.hovered = self.area.contains(x, y);
        if left {
            if !self.pointer_down {
                self.pointer_down = true;
                self.pointer_down_inside = self.hovered;
                self.pressed = self.hovered;
                if self.hovered {
                    self.focused = true;
                }
            } else {
                self.pressed = self.pointer_down_inside && self.hovered;
            }
            false
        } else {
            let activated = self.pointer_down && self.pointer_down_inside && self.hovered;
            self.pressed = false;
            self.pointer_down = false;
            self.pointer_down_inside = false;
            activated
        }
    }

    /// Activates a focused button with Enter or Space.
    pub fn key(&mut self, event: &KeyEvent) -> bool {
        if !event.pressed || !self.enabled || !self.focused || event.control || event.alt {
            return false;
        }
        matches!(event.key, Key::Enter | Key::Char(' '))
    }

    pub fn draw<const N: usize>(&self, canvas: &mut Canvas<N>, theme: &Theme) -> bool {
        let (fill, edge, ink) = if !self.enabled {
            (theme.background, theme.border, theme.muted)
        } else if self.pressed {
            (theme.selection, theme.accent, theme.accent)
        } else if self.hovered {
            (theme.surface_active, theme.accent, theme.text)
        } else {
            (theme.surface, theme.border, theme.text)
        };
        let mut ok = panel(
            canvas,
            self.area,
            theme,
            fill,
            edge,
            self.focused && self.enabled,
        );
        ok &= draw_line(canvas, self.area.inset(8), self.label, ink);
        ok
    }
}

/// One member of a radio group. The caller supplies the group's selected value.
pub struct RadioButton<'a> {
    pub area: Rect,
    pub label: &'a str,
    value: usize,
    enabled: bool,
    focused: bool,
    pointer_down: bool,
    pointer_down_inside: bool,
}

impl<'a> RadioButton<'a> {
    pub const fn new(area: Rect, label: &'a str, value: usize) -> Self {
        Self {
            area,
            label,
            value,
            enabled: true,
            focused: false,
            pointer_down: false,
            pointer_down_inside: false,
        }
    }

    pub fn value(&self) -> usize {
        self.value
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.focused = false;
            self.pointer_down = false;
            self.pointer_down_inside = false;
        }
    }

    pub fn set_focus(&mut self, focused: bool) {
        self.focused = focused && self.enabled;
        if !self.focused {
            self.pointer_down = false;
            self.pointer_down_inside = false;
        }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.enabled && self.area.contains(x, y)
    }

    /// Selects this value in the caller-owned group, replacing the old value.
    pub fn select(&mut self, group: &mut Option<usize>) -> bool {
        if !self.enabled {
            return false;
        }
        *group = Some(self.value);
        self.focused = true;
        true
    }

    /// Selects only on a completed press inside this radio button. Motion with
    /// the button held must not repeatedly change the group selection.
    pub fn mouse(&mut self, x: i32, y: i32, left: bool, group: &mut Option<usize>) -> bool {
        if !self.enabled {
            self.pointer_down = false;
            self.pointer_down_inside = false;
            return false;
        }
        let inside = self.area.contains(x, y);
        if left {
            if !self.pointer_down {
                self.pointer_down = true;
                self.pointer_down_inside = inside;
                self.focused = inside;
            }
            false
        } else {
            let selected =
                self.pointer_down && self.pointer_down_inside && inside && self.select(group);
            self.pointer_down = false;
            self.pointer_down_inside = false;
            selected
        }
    }

    pub fn key(&mut self, event: &KeyEvent, group: &mut Option<usize>) -> bool {
        if !event.pressed || !self.enabled || !self.focused || event.control || event.alt {
            return false;
        }
        matches!(event.key, Key::Enter | Key::Char(' ')) && self.select(group)
    }

    pub fn draw<const N: usize>(
        &self,
        canvas: &mut Canvas<N>,
        theme: &Theme,
        selected: bool,
    ) -> bool {
        if self.area.is_empty() {
            return true;
        }
        let mut ok = true;
        let size = 16.min(self.area.height).min(self.area.width).max(0);
        if size > 0 {
            let indicator = Rect::new(
                self.area.x,
                self.area.y.saturating_add((self.area.height - size) / 2),
                size,
                size,
            );
            let edge = if !self.enabled {
                theme.muted
            } else if self.focused {
                theme.accent
            } else {
                theme.border
            };
            ok &= rounded_shape(canvas, indicator, edge);
            let inner = indicator.inset(if self.focused { 2 } else { 1 });
            if !inner.is_empty() {
                ok &= rounded_shape(canvas, inner, theme.background);
                if selected && inner.width >= 6 && inner.height >= 6 {
                    ok &= rounded_shape(canvas, inner.inset(3), theme.accent);
                }
            }
        }
        let label_area = Rect::new(
            self.area.x.saturating_add(24),
            self.area.y,
            self.area.width.saturating_sub(24).max(0),
            self.area.height,
        );
        let ink = if self.enabled {
            theme.text
        } else {
            theme.muted
        };
        ok &= draw_line(canvas, label_area, self.label, ink);
        ok
    }
}

/// A single-line UTF-8 editor with a fixed byte capacity.
///
/// Control characters are rejected so the field remains one line. There is no
/// selection or clipboard state; cursor editing and mouse focus are provided.
pub struct TextField<const N: usize = TEXT_CAPACITY> {
    pub area: Rect,
    text: TextBuffer<N>,
    enabled: bool,
    focused: bool,
    first_column: usize,
    visible_columns: usize,
    left: bool,
}

impl<const N: usize> TextField<N> {
    pub const fn new(area: Rect) -> Self {
        Self {
            area,
            text: TextBuffer::with_capacity(),
            enabled: true,
            focused: false,
            first_column: 0,
            visible_columns: 0,
            left: false,
        }
    }

    pub fn text(&self) -> &str {
        self.text.as_str()
    }

    /// Byte offset of the cursor, always on a UTF-8 character boundary.
    pub fn cursor(&self) -> usize {
        self.text.cursor()
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.focused = false;
            self.first_column = 0;
            self.left = false;
        }
    }

    pub fn set_focus(&mut self, focused: bool) {
        self.focused = focused && self.enabled;
        if self.focused {
            self.ensure_visible();
        } else {
            self.left = false;
        }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.enabled && self.area.contains(x, y)
    }

    /// Replaces the contents atomically if they fit and are single-line UTF-8.
    pub fn set_text(&mut self, text: &str) -> bool {
        if text.len() > N || text.chars().any(|character| character.is_control()) {
            return false;
        }
        self.text.clear();
        let inserted = self.text.insert(text);
        debug_assert!(inserted);
        self.text.end();
        self.first_column = 0;
        inserted
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.first_column = 0;
    }

    pub fn set_cursor(&mut self, cursor: usize) -> bool {
        let result = self.text.set_cursor(cursor);
        if result {
            self.ensure_visible();
        }
        result
    }

    fn columns(&self) -> usize {
        (text_area(self.area).width / CHARACTER_WIDTH).max(0) as usize
    }

    fn cursor_column(&self) -> usize {
        self.text.as_str()[..self.text.cursor()].chars().count()
    }

    fn character_count(&self) -> usize {
        self.text.as_str().chars().count()
    }

    fn ensure_visible(&mut self) {
        let columns = self.columns();
        if columns != self.visible_columns {
            self.first_column = 0;
            self.visible_columns = columns;
        }
        if columns == 0 {
            self.first_column = 0;
            return;
        }
        let cursor = self.cursor_column();
        if cursor < self.first_column {
            self.first_column = cursor;
        } else if cursor >= self.first_column.saturating_add(columns) {
            self.first_column = cursor + 1 - columns;
        }
    }

    /// Focuses the field and places the cursor at the clicked character.
    /// Call this for every mouse event; only a new press moves the cursor.
    pub fn mouse(&mut self, x: i32, y: i32, left: bool) -> bool {
        let rising = left && !self.left;
        self.left = left;
        if !self.enabled || !rising || !self.contains(x, y) {
            return false;
        }
        self.focused = true;
        let content = text_area(self.area);
        let columns = self.columns();
        if columns > 0 {
            self.ensure_visible();
            let relative = (x.saturating_sub(content.x) / CHARACTER_WIDTH).max(0) as usize;
            let column = self
                .first_column
                .saturating_add(relative)
                .min(self.character_count());
            let cursor = byte_at_column(self.text.as_str(), column);
            let _ = self.text.set_cursor(cursor);
            self.ensure_visible();
        }
        true
    }

    /// Updates the visible text area after the application changes `area`.
    pub fn resize(&mut self, area: Rect) {
        self.area = area;
        self.first_column = 0;
        self.visible_columns = 0;
        self.ensure_visible();
    }

    /// Handles editing and cursor keys only while focused. Returns false for
    /// an unhandled key or an edit which could not be performed.
    pub fn key(&mut self, event: &KeyEvent) -> bool {
        if !event.pressed || !self.enabled || !self.focused || event.control || event.alt {
            return false;
        }
        let result = match event.key {
            Key::Left => self.text.move_left(),
            Key::Right => self.text.move_right(),
            Key::Home => {
                self.text.home();
                true
            }
            Key::End => {
                self.text.end();
                true
            }
            Key::Backspace => self.text.backspace(),
            Key::Delete => self.text.delete(),
            Key::Char(character) if !character.is_control() => {
                let mut encoded = [0u8; 4];
                self.text.insert(character.encode_utf8(&mut encoded))
            }
            _ => false,
        };
        self.ensure_visible();
        result
    }

    pub fn draw<const C: usize>(&mut self, canvas: &mut Canvas<C>, theme: &Theme) -> bool {
        let (fill, edge, ink) = if !self.enabled {
            (theme.background, theme.border, theme.muted)
        } else {
            (theme.surface, theme.border, theme.text)
        };
        let mut ok = panel(
            canvas,
            self.area,
            theme,
            fill,
            edge,
            self.focused && self.enabled,
        );
        let content = text_area(self.area);
        if content.height < LINE_HEIGHT || content.width < CHARACTER_WIDTH {
            return ok;
        }
        self.ensure_visible();
        let start = byte_at_column(self.text.as_str(), self.first_column);
        let end = byte_at_column(
            self.text.as_str(),
            self.first_column.saturating_add(self.columns()),
        );
        let shown = &self.text.as_str()[start..end];
        ok &= draw_line(
            canvas,
            Rect::new(content.x, content.y, content.width, LINE_HEIGHT),
            shown,
            ink,
        );
        if self.focused && self.enabled {
            let column = self.cursor_column().saturating_sub(self.first_column);
            let column = column.min(i32::MAX as usize) as i32;
            let x = content
                .x
                .saturating_add(column.saturating_mul(CHARACTER_WIDTH))
                .min(content.right() - 2)
                .max(content.x);
            ok &= canvas.rect(x, content.y, 2, LINE_HEIGHT, theme.accent);
        }
        ok
    }
}

/// An on/off switch. The knob position and the On/Off text both show state.
pub struct OnOff<'a> {
    pub area: Rect,
    pub label: &'a str,
    on: bool,
    enabled: bool,
    focused: bool,
    pressed: bool,
    pointer_down: bool,
    pointer_down_inside: bool,
}

impl<'a> OnOff<'a> {
    pub const fn new(area: Rect, label: &'a str, on: bool) -> Self {
        Self {
            area,
            label,
            on,
            enabled: true,
            focused: false,
            pressed: false,
            pointer_down: false,
            pointer_down_inside: false,
        }
    }

    pub fn on(&self) -> bool {
        self.on
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    pub fn set_on(&mut self, on: bool) {
        self.on = on;
    }

    pub fn toggle(&mut self) -> bool {
        if !self.enabled {
            return false;
        }
        self.on = !self.on;
        true
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.focused = false;
            self.pressed = false;
            self.pointer_down = false;
            self.pointer_down_inside = false;
        }
    }

    pub fn set_focus(&mut self, focused: bool) {
        self.focused = focused && self.enabled;
        if !self.focused {
            self.pressed = false;
            self.pointer_down = false;
            self.pointer_down_inside = false;
        }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.enabled && self.area.contains(x, y)
    }

    /// `left = true` starts a press on the first event and thereafter reports
    /// the held button. Toggling requires both press and release inside.
    pub fn mouse(&mut self, x: i32, y: i32, left: bool) -> bool {
        if !self.enabled {
            self.pressed = false;
            self.pointer_down = false;
            self.pointer_down_inside = false;
            return false;
        }
        let inside = self.area.contains(x, y);
        if left {
            if !self.pointer_down {
                self.pointer_down = true;
                self.pointer_down_inside = inside;
                self.pressed = inside;
                if inside {
                    self.focused = true;
                }
            } else {
                self.pressed = self.pointer_down_inside && inside;
            }
            false
        } else {
            let toggled = self.pointer_down && self.pointer_down_inside && inside;
            self.pressed = false;
            self.pointer_down = false;
            self.pointer_down_inside = false;
            toggled && self.toggle()
        }
    }

    pub fn key(&mut self, event: &KeyEvent) -> bool {
        if !event.pressed || !self.enabled || !self.focused || event.control || event.alt {
            return false;
        }
        if matches!(event.key, Key::Enter | Key::Char(' ')) {
            self.toggle()
        } else {
            false
        }
    }

    pub fn draw<const N: usize>(&self, canvas: &mut Canvas<N>, theme: &Theme) -> bool {
        if self.area.is_empty() {
            return true;
        }
        let track = Rect::new(
            self.area.x,
            self.area
                .y
                .saturating_add((self.area.height - 20.min(self.area.height)) / 2),
            40.min(self.area.width),
            20.min(self.area.height),
        );
        let mut ok = panel(
            canvas,
            track,
            theme,
            if self.on {
                theme.selection
            } else {
                theme.background
            },
            if self.focused {
                theme.accent
            } else {
                theme.border
            },
            self.focused && self.enabled,
        );
        if track.width >= 8 && track.height >= 8 {
            let knob_size = 12.min(track.height - 4).min(track.width - 4);
            let x = if self.on {
                track.right() - knob_size - 2
            } else {
                track.x + 2
            };
            ok &= rounded_shape(
                canvas,
                Rect::new(x, track.y + 2, knob_size, knob_size),
                if self.on { theme.accent } else { theme.muted },
            );
        }
        let after_track = track.right().saturating_add(8);
        let state_width = 32.min(self.area.right().saturating_sub(after_track).max(0));
        let state_area = Rect::new(after_track, self.area.y, state_width, self.area.height);
        let state = if self.on { "On" } else { "Off" };
        let state_ink = if !self.enabled {
            theme.muted
        } else if self.on {
            theme.accent
        } else {
            theme.text
        };
        ok &= draw_line(canvas, state_area, state, state_ink);
        let label_x = after_track.saturating_add(36);
        let label_area = Rect::new(
            label_x,
            self.area.y,
            self.area.right().saturating_sub(label_x).max(0),
            self.area.height,
        );
        if !self.label.is_empty() {
            ok &= draw_line(
                canvas,
                label_area,
                self.label,
                if self.enabled {
                    theme.text
                } else {
                    theme.muted
                },
            );
        }
        ok
    }
}

/// A combo box with bounded popup height and caller-provided items.
pub struct ComboBox<'a> {
    pub area: Rect,
    items: &'a [&'a str],
    row_height: i32,
    selected: usize,
    highlight: usize,
    offset: usize,
    open: bool,
    focused: bool,
    enabled: bool,
    pointer_down: bool,
    pressed_item: Option<usize>,
    close_on_release: bool,
}

impl<'a> ComboBox<'a> {
    pub const fn new(area: Rect, items: &'a [&'a str]) -> Self {
        Self::with_row_height(area, items, 24)
    }

    pub const fn with_row_height(area: Rect, items: &'a [&'a str], row_height: i32) -> Self {
        Self {
            area,
            items,
            row_height: if row_height > 0 { row_height } else { 24 },
            selected: 0,
            highlight: 0,
            offset: 0,
            open: false,
            focused: false,
            enabled: true,
            pointer_down: false,
            pressed_item: None,
            close_on_release: false,
        }
    }

    pub fn selected_index(&self) -> Option<usize> {
        if self.items.is_empty() {
            None
        } else {
            Some(self.selected.min(self.items.len() - 1))
        }
    }

    pub fn selected_text(&self) -> Option<&'a str> {
        self.selected_index()
            .and_then(|index| self.items.get(index))
            .copied()
    }

    pub fn highlight(&self) -> usize {
        self.highlight
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn focused(&self) -> bool {
        self.focused
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.open = false;
            self.focused = false;
            self.pointer_down = false;
            self.pressed_item = None;
            self.close_on_release = false;
        }
    }

    pub fn set_focus(&mut self, focused: bool) {
        self.focused = focused && self.enabled;
        if !self.focused {
            self.close();
            self.pointer_down = false;
            self.pressed_item = None;
            self.close_on_release = false;
        }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        self.enabled && self.area.contains(x, y)
    }

    pub fn open(&mut self) -> bool {
        if !self.enabled || self.items.is_empty() {
            return false;
        }
        self.open = true;
        self.focused = true;
        self.highlight = self.selected_index().unwrap_or(0);
        self.ensure_visible();
        true
    }

    pub fn close(&mut self) {
        self.open = false;
        self.highlight = self.selected;
    }

    pub fn toggle(&mut self) -> bool {
        if self.open {
            self.close();
            false
        } else {
            self.open()
        }
    }

    pub fn select(&mut self, index: usize) -> bool {
        if !self.enabled || index >= self.items.len() {
            return false;
        }
        self.selected = index;
        self.highlight = index;
        self.ensure_visible();
        true
    }

    fn visible_rows(&self) -> usize {
        self.items
            .len()
            .saturating_sub(self.offset)
            .min(COMBO_MAX_VISIBLE_ROWS)
    }

    fn ensure_visible(&mut self) {
        if self.items.is_empty() {
            self.selected = 0;
            self.highlight = 0;
            self.offset = 0;
            self.open = false;
            return;
        }
        let last = self.items.len() - 1;
        self.selected = self.selected.min(last);
        self.highlight = self.highlight.min(last);
        let visible = self.items.len().min(COMBO_MAX_VISIBLE_ROWS);
        if self.highlight < self.offset {
            self.offset = self.highlight;
        } else if self.highlight >= self.offset.saturating_add(visible) {
            self.offset = self.highlight + 1 - visible;
        }
        self.offset = self.offset.min(self.items.len().saturating_sub(visible));
    }

    fn move_highlight(&mut self, delta: i32) {
        if self.items.is_empty() {
            return;
        }
        self.highlight = if delta < 0 {
            self.highlight
                .saturating_sub(delta.saturating_neg() as usize)
        } else {
            self.highlight.saturating_add(delta as usize)
        }
        .min(self.items.len() - 1);
        self.ensure_visible();
    }

    /// The popup is below the closed control and never exceeds six rows.
    pub fn popup_area(&self) -> Rect {
        if !self.open || self.items.is_empty() {
            return Rect::EMPTY;
        }
        let rows = self.items.len().min(COMBO_MAX_VISIBLE_ROWS);
        Rect::new(
            self.area.x,
            self.area.bottom(),
            self.area.width,
            (rows as i32).saturating_mul(self.row_height).max(0),
        )
    }

    /// Returns the item under the pointer, excluding rows beyond the item list.
    pub fn item_at(&self, x: i32, y: i32) -> Option<usize> {
        if !self.enabled || !self.open || !self.popup_area().contains(x, y) {
            return None;
        }
        let popup = self.popup_area();
        let row = (y.saturating_sub(popup.y) / self.row_height).max(0) as usize;
        if row >= self.visible_rows() {
            return None;
        }
        let index = self.offset.checked_add(row)?;
        (index < self.items.len()).then_some(index)
    }

    /// Opens on the initial press and commits a popup item only on release.
    /// Motion with the button held must not select an item accidentally.
    pub fn mouse(&mut self, x: i32, y: i32, left: bool) -> Option<usize> {
        if !self.enabled {
            self.pointer_down = false;
            self.pressed_item = None;
            self.close_on_release = false;
            return None;
        }
        if left {
            if !self.pointer_down {
                self.pointer_down = true;
                self.pressed_item = None;
                self.close_on_release = false;
                if self.open {
                    self.pressed_item = self.item_at(x, y);
                    self.close_on_release = self.pressed_item.is_none();
                } else if self.area.contains(x, y) {
                    self.focused = true;
                    let _ = self.open();
                }
            }
            return None;
        }
        let selected = self
            .pressed_item
            .and_then(|index| (self.item_at(x, y) == Some(index)).then_some(index));
        if let Some(index) = selected {
            self.selected = index;
            self.highlight = index;
            self.open = false;
            self.focused = true;
        } else if self.close_on_release {
            self.close();
        }
        self.pointer_down = false;
        self.pressed_item = None;
        self.close_on_release = false;
        selected
    }

    /// Returns the selected index when Enter or Space commits the highlight.
    pub fn key(&mut self, event: &KeyEvent) -> Option<usize> {
        if !event.pressed || !self.enabled || !self.focused || event.control || event.alt {
            return None;
        }
        if !self.open {
            if matches!(event.key, Key::Enter | Key::Char(' ') | Key::Up | Key::Down) {
                let _ = self.open();
            }
            return None;
        }
        match event.key {
            Key::Up => self.move_highlight(-1),
            Key::Down => self.move_highlight(1),
            Key::Home => {
                self.highlight = 0;
                self.ensure_visible();
            }
            Key::End => {
                self.highlight = self.items.len().saturating_sub(1);
                self.ensure_visible();
            }
            Key::Enter | Key::Char(' ') => {
                let index = self.highlight.min(self.items.len().saturating_sub(1));
                self.selected = index;
                self.highlight = index;
                self.open = false;
                return Some(index);
            }
            Key::Escape => self.close(),
            _ => {}
        }
        None
    }

    pub fn draw<const N: usize>(&self, canvas: &mut Canvas<N>, theme: &Theme) -> bool {
        let fill = if self.open {
            theme.surface_active
        } else {
            theme.surface
        };
        let mut ok = panel(
            canvas,
            self.area,
            theme,
            fill,
            theme.border,
            self.focused && self.enabled,
        );
        let label_area = Rect::new(
            self.area.x.saturating_add(8),
            self.area.y.saturating_add(4),
            self.area.width.saturating_sub(32).max(0),
            self.area.height.saturating_sub(8).max(0),
        );
        let ink = if self.enabled {
            theme.text
        } else {
            theme.muted
        };
        ok &= draw_line(canvas, label_area, self.selected_text().unwrap_or(""), ink);
        if self.area.width >= 20 && self.area.height >= 6 {
            let x = self.area.right() - 16;
            let y = self.area.y.saturating_add((self.area.height - 6) / 2);
            ok &= canvas.rect(x + 2, y, 8, 2, theme.muted);
            ok &= canvas.rect(x + 4, y + 2, 4, 2, theme.muted);
            ok &= canvas.rect(x + 6, y + 4, 2, 2, theme.muted);
        }
        let popup = self.popup_area();
        if popup.is_empty() {
            return ok;
        }
        ok &= canvas.rect(
            popup.x,
            popup.y,
            popup.width,
            popup.height,
            theme.background,
        );
        for row in 0..self.visible_rows() {
            let Some(index) = self.offset.checked_add(row) else {
                break;
            };
            let Some(item) = self.items.get(index) else {
                break;
            };
            let row_area = Rect::new(
                popup.x,
                popup
                    .y
                    .saturating_add((row as i32).saturating_mul(self.row_height)),
                popup.width,
                self.row_height,
            );
            if index == self.highlight {
                ok &= canvas.rect(
                    row_area.x,
                    row_area.y,
                    row_area.width,
                    row_area.height,
                    theme.selection,
                );
            }
            let color = if index == self.selected {
                theme.accent
            } else {
                theme.text
            };
            ok &= draw_line(canvas, row_area.inset(4), item, color);
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mantos_sdk::DrawCommand;

    fn key(key: Key) -> KeyEvent {
        KeyEvent {
            key,
            pressed: true,
            shift: false,
            control: false,
            alt: false,
        }
    }

    #[test]
    fn button_pointer_and_keyboard_respect_focus_and_disabled_state() {
        let mut button = Button::new(Rect::new(10, 20, 80, 32), "Open");
        assert!(!button.mouse(10, 20, true));
        assert!(button.focused() && button.pressed());
        assert!(!button.mouse(90, 20, false));
        assert!(!button.pressed());
        button.mouse(90, 20, true);
        assert!(!button.mouse(10, 20, true));
        assert!(!button.mouse(10, 20, false));
        button.mouse(10, 20, true);
        assert!(button.mouse(10, 20, false));
        assert!(button.key(&key(Key::Enter)));
        button.set_enabled(false);
        assert!(!button.contains(10, 20));
        assert!(!button.key(&key(Key::Enter)));
        assert!(!button.mouse(10, 20, true));
    }

    #[test]
    fn text_field_edits_utf8_without_splitting_characters() {
        let mut field = TextField::<16>::new(Rect::new(0, 0, 100, 32));
        assert!(field.set_text("a€b"));
        field.set_focus(true);
        let end = field.text().len();
        assert!(field.set_cursor(end));
        assert!(field.key(&key(Key::Left)));
        assert_eq!(field.cursor(), 4);
        assert!(field.key(&key(Key::Backspace)));
        assert_eq!(field.text(), "ab");
        assert!(field.key(&key(Key::Char('λ'))));
        assert_eq!(field.text(), "aλb");
        assert!(field.key(&key(Key::Home)));
        assert!(field.key(&key(Key::Delete)));
        assert_eq!(field.text(), "λb");
    }

    #[test]
    fn text_field_disable_and_focus_loss_cancel_pending_press() {
        let mut field = TextField::<16>::new(Rect::new(0, 0, 100, 32));
        assert!(field.set_text("abcd"));
        assert!(field.mouse(8, 4, true));
        field.set_enabled(false);
        assert!(!field.focused());
        field.set_enabled(true);
        assert!(field.mouse(8, 4, true));
        assert!(field.focused());
        field.mouse(8, 4, false);

        assert!(field.mouse(8, 4, true));
        field.set_focus(false);
        assert!(!field.focused());
        field.set_focus(true);
        assert!(field.mouse(8, 4, true));
        assert!(field.focused());
    }

    #[test]
    fn text_field_capacity_and_single_line_limits_are_atomic() {
        let mut field = TextField::<4>::new(Rect::new(0, 0, 100, 32));
        assert!(!field.set_text("€€"));
        assert_eq!(field.text(), "");
        assert!(field.set_text("€a"));
        field.set_focus(true);
        assert!(!field.key(&key(Key::Char('b'))));
        assert_eq!(field.text(), "€a");
        assert!(!field.set_text("a\nb"));
        assert_eq!(field.text(), "€a");
        assert!(!field.set_cursor(2));
    }

    #[test]
    fn radio_group_is_exclusive_and_disabled_radio_does_not_change_it() {
        let mut group = None;
        let mut first = RadioButton::new(Rect::new(0, 0, 100, 24), "One", 1);
        let mut second = RadioButton::new(Rect::new(0, 24, 100, 24), "Two", 2);
        assert!(!first.mouse(1, 1, true, &mut group));
        assert!(first.mouse(1, 1, false, &mut group));
        assert_eq!(group, Some(1));
        assert!(!first.mouse(101, 1, true, &mut group));
        assert!(!first.mouse(1, 1, false, &mut group));
        assert_eq!(group, Some(1));
        second.set_focus(true);
        assert!(second.key(&key(Key::Char(' ')), &mut group));
        assert_eq!(group, Some(2));
        second.set_enabled(false);
        assert!(!second.select(&mut group));
        assert_eq!(group, Some(2));
    }

    #[test]
    fn combo_navigation_scrolls_and_commits_only_valid_items() {
        let items = ["a", "b", "c", "d", "e", "f", "g", "h"];
        let mut combo = ComboBox::new(Rect::new(10, 20, 120, 32), &items);
        assert!(combo.open());
        assert_eq!(combo.popup_area().height, 6 * 24);
        assert!(combo.key(&key(Key::End)).is_none());
        assert_eq!(combo.highlight(), 7);
        assert_eq!(combo.item_at(10, 52), Some(2));
        assert_eq!(combo.item_at(10, 52 + 6 * 24), None);
        assert_eq!(combo.key(&key(Key::Enter)), Some(7));
        assert_eq!(combo.selected_text(), Some("h"));
        assert!(!combo.is_open());
        assert!(combo.select(1));
        assert!(!combo.select(8));
        assert!(combo.select(0));
        assert!(combo.open());

        let mut clicked = ComboBox::new(Rect::new(10, 20, 120, 32), &items);
        assert_eq!(clicked.mouse(10, 20, true), None);
        assert_eq!(clicked.mouse(10, 20, false), None);
        assert!(clicked.is_open());
        assert_eq!(clicked.mouse(500, 500, true), None);
        assert_eq!(clicked.mouse(500, 500, false), None);
        assert!(!clicked.is_open());

        let popup = combo.popup_area();
        let first_item = popup.y;
        assert_eq!(combo.mouse(10, first_item, true), None);
        assert_eq!(combo.selected_index(), Some(0));
        assert_eq!(combo.mouse(10, first_item, true), None);
        assert_eq!(combo.mouse(10, first_item, false), Some(0));
        assert_eq!(combo.selected_index(), Some(0));

        assert!(combo.open());
        assert_eq!(combo.mouse(10, first_item, true), None);
        assert_eq!(combo.mouse(10, first_item + 24, true), None);
        assert_eq!(combo.mouse(10, first_item + 24, false), None);
        assert_eq!(combo.selected_index(), Some(0));
        assert!(combo.is_open());
        combo.set_enabled(false);
        assert!(!combo.is_open());
        assert_eq!(combo.mouse(10, first_item, true), None);
        combo.set_enabled(true);
        assert!(combo.open());

        let mut empty = ComboBox::new(Rect::new(0, 0, 100, 32), &[]);
        assert!(!empty.open());
        assert_eq!(empty.selected_text(), None);
    }

    #[test]
    fn switch_toggles_by_mouse_and_key_but_not_when_disabled() {
        let mut switch = OnOff::new(Rect::new(0, 0, 160, 32), "Wi-fi", false);
        switch.set_focus(true);
        assert!(switch.key(&key(Key::Char(' '))));
        assert!(switch.on());
        switch.mouse(161, 1, true);
        assert!(!switch.mouse(1, 1, true));
        assert!(!switch.mouse(1, 1, false));
        assert!(switch.on());
        switch.mouse(1, 1, true);
        assert!(switch.mouse(1, 1, false));
        assert!(!switch.on());
        switch.set_enabled(false);
        assert!(!switch.key(&key(Key::Enter)));
        assert!(!switch.toggle());
        assert!(!switch.on());
    }

    #[test]
    fn text_drawing_stays_inside_the_field_and_short_controls_emit_no_text() {
        let theme = Theme::NIGHTFALL;
        let mut field = TextField::<32>::new(Rect::new(0, 0, 40, 32));
        assert!(field.set_text("abcdef"));
        field.set_focus(true);
        let end = field.text().len();
        assert!(field.set_cursor(end));
        let mut canvas = Canvas::new();
        assert!(field.draw(&mut canvas, &theme));
        let content = text_area(field.area);
        assert!(canvas
            .commands()
            .iter()
            .filter(|command| command.kind == DrawCommand::GLYPH)
            .all(|command| command.x >= content.x && command.x + 8 <= content.right()));

        let mut canvas = Canvas::new();
        let button = Button::new(Rect::new(0, 0, 80, 8), "Open");
        assert!(button.draw(&mut canvas, &theme));
        assert!(canvas
            .commands()
            .iter()
            .all(|command| command.kind != DrawCommand::GLYPH));
    }
}
