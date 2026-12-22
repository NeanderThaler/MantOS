use mantos_sdk as sdk;
use mantos_gui::{
    Canvas, FrameWriter, Input, InputDecoder, Key, KeyDecoder,
    LARGE_COMMANDS, LARGE_FRAME_SIZE, Rect, TextBuffer, Theme,
};

use crate::document::{load_into, Document, DOCUMENT_CAPACITY, PATH_CAPACITY};
use crate::editor;
use crate::markdown::Renderer;

const DEFAULT_WIDTH: i32 = 640;
const DEFAULT_HEIGHT: i32 = 520;
const MARGIN: i32 = 8;
const GAP: i32 = 2;
const TOOLBAR_HEIGHT: i32 = 36;
const STATUS_HEIGHT: i32 = 24;
const DIALOG_WIDTH: i32 = 360;
const DIALOG_HEIGHT: i32 = 112;
const IO_CHUNK: usize = 2048;

const CANVAS_BYTES: usize = core::mem::size_of::<Canvas<LARGE_COMMANDS>>();
const DOCUMENT_BYTES: usize = core::mem::size_of::<Document>();
const FRAME_BYTES: usize = LARGE_FRAME_SIZE;
const SCRATCH_BYTES: usize = DOCUMENT_CAPACITY;
const STORAGE_BYTES: usize = CANVAS_BYTES + DOCUMENT_BYTES + FRAME_BYTES + SCRATCH_BYTES;

struct Storage {
    base: usize,
    document: *mut Document,
    canvas: *mut Canvas<LARGE_COMMANDS>,
    frame: *mut u8,
    scratch: *mut u8,
}

struct StorageParts<'a> {
    document: &'a mut Document,
    canvas: &'a mut Canvas<LARGE_COMMANDS>,
    frame: &'a mut [u8],
    scratch: &'a mut [u8],
}

impl Storage {
    fn map() -> Option<Self> {
        let address = sdk::memory_map(STORAGE_BYTES);
        if address <= 0 {
            return None;
        }
        let base = address as usize;
        let document = base as *mut Document;
        let canvas = (base + DOCUMENT_BYTES) as *mut Canvas<LARGE_COMMANDS>;
        let frame = (base + DOCUMENT_BYTES + CANVAS_BYTES) as *mut u8;
        let scratch = unsafe { frame.add(FRAME_BYTES) };
        unsafe {
            Document::init_in_place(document);
            Canvas::init_in_place(canvas);
        }
        Some(Self { base, document, canvas, frame, scratch })
    }

    fn parts(&mut self) -> StorageParts<'_> {
        unsafe {
            StorageParts {
                document: &mut *self.document,
                canvas: &mut *self.canvas,
                frame: core::slice::from_raw_parts_mut(self.frame, FRAME_BYTES),
                scratch: core::slice::from_raw_parts_mut(self.scratch, SCRATCH_BYTES),
            }
        }
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        if self.base != 0 {
            let _ = sdk::memory_unmap(self.base, STORAGE_BYTES);
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Button {
    New,
    Open,
    Save,
    SaveAs,
    Plain,
    Preview,
}

const BUTTONS: [(Button, &str); 6] = [
    (Button::New, "New"),
    (Button::Open, "Open"),
    (Button::Save, "Save"),
    (Button::SaveAs, "Save As"),
    (Button::Plain, "Plain"),
    (Button::Preview, "Preview"),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Dialog {
    Open,
    SaveAs,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MouseTarget {
    Button(Button),
    DialogOpen,
    DialogSave,
    DialogCancel,
    Text,
}

pub struct App {
    storage: Storage,
    width: i32,
    height: i32,
    mouse_x: i16,
    mouse_y: i16,
    left: bool,
    pressed: Option<MouseTarget>,
    keys: KeyDecoder,
    preview: bool,
    focused: bool,
    dirty: bool,
    scroll_row: usize,
    first_column: usize,
    path: TextBuffer<PATH_CAPACITY>,
    path_input: TextBuffer<PATH_CAPACITY>,
    dialog: Option<Dialog>,
    message: TextBuffer<128>,
}

impl App {
    fn new() -> Option<Self> {
        let mut app = Self {
            storage: Storage::map()?,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            mouse_x: -1,
            mouse_y: -1,
            left: false,
            pressed: None,
            keys: KeyDecoder::new(),
            preview: false,
            focused: true,
            dirty: true,
            scroll_row: 0,
            first_column: 0,
            path: TextBuffer::with_capacity(),
            path_input: TextBuffer::with_capacity(),
            dialog: None,
            message: TextBuffer::with_capacity(),
        };
        app.message("Ready - Ctrl+O opens, Ctrl+S saves, F5 previews");
        Some(app)
    }

    fn message(&mut self, text: &str) {
        self.message.clear();
        let _ = self.message.insert(text);
    }

    fn content(&self) -> Rect {
        Rect::new(
            MARGIN,
            TOOLBAR_HEIGHT,
            (self.width - 2 * MARGIN).max(0),
            (self.height - TOOLBAR_HEIGHT - STATUS_HEIGHT).max(0),
        )
    }

    fn button_rect(index: usize, width: i32) -> Rect {
        let button_width = ((width - 2 * MARGIN - 5 * GAP) / 6).max(1);
        Rect::new(
            MARGIN + index as i32 * (button_width + GAP),
            4,
            button_width,
            TOOLBAR_HEIGHT - 8,
        )
    }

    fn button_at(width: i32, x: i32, y: i32) -> Option<Button> {
        (0..BUTTONS.len()).find(|&index| {
            Self::button_rect(index, width).contains(x, y)
        }).map(|index| BUTTONS[index].0)
    }

    fn dialog_rect(&self) -> Rect {
        Rect::new(
            (self.width - DIALOG_WIDTH) / 2,
            (self.height - DIALOG_HEIGHT) / 2,
            DIALOG_WIDTH.min(self.width),
            DIALOG_HEIGHT.min(self.height),
        )
    }

    fn dialog_button(&self, index: usize) -> Rect {
        let area = self.dialog_rect();
        let width = (area.width - 3 * MARGIN) / 2;
        Rect::new(
            area.x + MARGIN + index as i32 * (width + MARGIN),
            area.bottom() - 36,
            width,
            28,
        )
    }

    fn dialog_button_at(&self, x: i16, y: i16) -> Option<MouseTarget> {
        if self.dialog_button(0).contains(i32::from(x), i32::from(y)) {
            return Some(if self.dialog == Some(Dialog::Open) {
                MouseTarget::DialogOpen
            } else {
                MouseTarget::DialogSave
            });
        }
        if self.dialog_button(1).contains(i32::from(x), i32::from(y)) {
            return Some(MouseTarget::DialogCancel);
        }
        None
    }

    fn activate_dialog(&mut self, target: MouseTarget) {
        match target {
            MouseTarget::DialogCancel => {
                self.dialog = None;
                self.path_input.clear();
            }
            MouseTarget::DialogOpen => self.open_file(),
            MouseTarget::DialogSave => self.save_path(true),
            _ => {}
        }
    }

    fn open_dialog(&mut self) {
        self.dialog = Some(Dialog::Open);
        self.path_input.clear();
        let _ = self.path_input.insert(self.path.as_str());
        self.message("Enter a file path");
    }

    fn save_dialog(&mut self) {
        if self.path.is_empty() {
            self.dialog = Some(Dialog::SaveAs);
            self.path_input.clear();
            let _ = self.path_input.insert(".txt");
            self.message("Enter a file path");
        } else {
            self.save_file();
        }
    }

    fn save_as_dialog(&mut self) {
        self.dialog = Some(Dialog::SaveAs);
        self.path_input.clear();
        let _ = self.path_input.insert(self.path.as_str());
        self.message("Enter a new file path");
    }

    fn open_file(&mut self) {
        let path = self.path_input.as_str();
        let result = {
            let parts = self.storage.parts();
            load_into(path, parts.document, parts.scratch, |path, offset, output| {
                sdk::read_file_range(path, offset, output)
            })
        };
        match result {
            Ok(()) => {
                self.path.clear();
                let _ = self.path.insert(path);
                self.dialog = None;
                self.scroll_row = 0;
                self.first_column = 0;
                self.preview = false;
                self.message("Opened");
            }
            Err(crate::document::LoadError::InvalidUtf8) => self.message("File is not UTF-8"),
            Err(crate::document::LoadError::TooLarge) => self.message("File exceeds 64 KiB"),
            Err(crate::document::LoadError::Read) => self.message("Could not read file"),
        }
    }

    fn save_file(&mut self) {
        if self.path.is_empty() {
            self.save_as_dialog();
            return;
        }
        self.save_path(false);
    }

    fn save_path(&mut self, from_dialog: bool) {
        if from_dialog {
            let saved = {
                let parts = self.storage.parts();
                sdk::write_file(self.path_input.as_str(), parts.document.as_bytes())
            };
            if saved {
                let mut new_path = TextBuffer::<PATH_CAPACITY>::with_capacity();
                let _ = new_path.insert(self.path_input.as_str());
                self.path = new_path;
                self.dialog = None;
                self.message("Saved");
            } else {
                self.message("Could not save file");
            }
        } else {
            let saved = {
                let parts = self.storage.parts();
                sdk::write_file(self.path.as_str(), parts.document.as_bytes())
            };
            self.message(if saved { "Saved" } else { "Could not save file" });
        }
    }

    fn new_document(&mut self) {
        self.storage.parts().document.clear();
        self.path.clear();
        self.scroll_row = 0;
        self.first_column = 0;
        self.preview = false;
        self.message("New document");
    }

    fn toggle_preview(&mut self) {
        self.preview = !self.preview;
        self.scroll_row = 0;
        self.first_column = 0;
        self.message(if self.preview { "Read-only Markdown preview" } else { "Plain editing" });
    }

    fn activate(&mut self, button: Button) {
        match button {
            Button::New => self.new_document(),
            Button::Open => self.open_dialog(),
            Button::Save => self.save_dialog(),
            Button::SaveAs => self.save_as_dialog(),
            Button::Plain => {
                self.preview = false;
                self.message("Plain editing");
            }
            Button::Preview => {
                self.preview = true;
                self.scroll_row = 0;
                self.message("Read-only Markdown preview");
            }
        }
    }

    fn mouse(&mut self, x: i16, y: i16, buttons: u8) {
        let left = buttons & 1 != 0;
        if left && !self.left {
            self.pressed = if self.dialog.is_some() {
                self.dialog_button_at(x, y)
            } else if let Some(button) = Self::button_at(self.width, i32::from(x), i32::from(y)) {
                Some(MouseTarget::Button(button))
            } else if self.content().contains(i32::from(x), i32::from(y)) {
                self.place_cursor(x, y);
                Some(MouseTarget::Text)
            } else {
                None
            };
        } else if !left && self.left {
            if let Some(target) = self.pressed.take() {
                let same = match target {
                    MouseTarget::Button(button) => {
                        Self::button_at(self.width, i32::from(x), i32::from(y)) == Some(button)
                    }
                    MouseTarget::DialogOpen | MouseTarget::DialogSave | MouseTarget::DialogCancel => {
                        self.dialog_button_at(x, y) == Some(target)
                    }
                    MouseTarget::Text => false,
                };
                if same {
                    match target {
                        MouseTarget::Button(button) => self.activate(button),
                        MouseTarget::DialogOpen | MouseTarget::DialogSave | MouseTarget::DialogCancel => {
                            self.activate_dialog(target)
                        }
                        MouseTarget::Text => {}
                    }
                }
            }
        }
        self.mouse_x = x;
        self.mouse_y = y;
        self.left = left;
        self.dirty = true;
    }

    fn place_cursor(&mut self, x: i16, y: i16) {
        if self.preview {
            return;
        }
        let area = self.content();
        let columns = (area.width / 8).max(1) as usize;
        let rows = (area.height / 16).max(1) as usize;
        let row = ((i32::from(y) - area.y) / 16).max(0) as usize;
        let column = ((i32::from(x) - area.x) / 8).max(0) as usize;
        {
            let parts = self.storage.parts();
            let text = parts.document.as_str();
            let cursor = editor::cursor_at(
                text,
                self.scroll_row + row.min(rows - 1),
                self.first_column + column.min(columns - 1),
            );
            let _ = parts.document.set_cursor(cursor);
        }
        self.scroll_to_cursor();
    }

    fn scroll_to_cursor(&mut self) {
        if self.preview {
            return;
        }
        let area = self.content();
        let rows = (area.height / 16).max(1) as usize;
        let (row, column) = {
            let parts = self.storage.parts();
            let text = parts.document.as_str();
            (
                editor::line_row(text, parts.document.cursor()),
                editor::line_column(text, parts.document.cursor()),
            )
        };
        if row < self.scroll_row {
            self.scroll_row = row;
        } else if row >= self.scroll_row + rows {
            self.scroll_row = row + 1 - rows;
        }
        let columns = (area.width / 8).max(1) as usize;
        if column < self.first_column {
            self.first_column = column;
        } else if column >= self.first_column + columns {
            self.first_column = column + 1 - columns;
        }
    }

    fn scroll(&mut self, steps: i32) {
        if self.preview {
            self.scroll_row = if steps < 0 {
                self.scroll_row.saturating_sub((-steps) as usize)
            } else {
                self.scroll_row.saturating_add(steps as usize)
            };
            return;
        }
        let rows = (self.content().height / 16).max(1) as usize;
        let count = editor::line_count(self.storage.parts().document.as_str());
        self.scroll_row = if steps < 0 {
            self.scroll_row.saturating_sub((-steps) as usize)
        } else {
            self.scroll_row.saturating_add(steps as usize)
        }.min(count.saturating_sub(rows));
    }

    fn key(&mut self, scancode: u8) {
        let Some(event) = self.keys.push(scancode) else { return };
        if !event.pressed {
            return;
        }
        if self.dialog.is_some() {
            match event.key {
                Key::Escape => {
                    self.dialog = None;
                    self.path_input.clear();
                }
                Key::Enter => {
                    if self.dialog == Some(Dialog::Open) {
                        self.open_file();
                    } else {
                        self.save_path(true);
                    }
                }
                Key::Backspace => {
                    self.path_input.backspace();
                }
                Key::Char(character) if !event.control && !event.alt => {
                    let mut encoded = [0u8; 4];
                    let _ = self.path_input.insert(character.encode_utf8(&mut encoded));
                }
                _ => {}
            }
            self.dirty = true;
            return;
        }
        if event.key == Key::F(5) {
            self.toggle_preview();
            self.dirty = true;
            return;
        }
        if event.control && !event.alt {
            match event.key {
                Key::Char('o') | Key::Char('O') => self.open_dialog(),
                Key::Char('s') | Key::Char('S') => self.save_dialog(),
                Key::Home => {
                    let _ = self.storage.parts().document.set_cursor(0);
                    self.scroll_to_cursor();
                }
                Key::End => {
                    self.storage.parts().document.end();
                    self.scroll_to_cursor();
                }
                _ => {}
            }
            self.dirty = true;
            return;
        }
        if event.alt {
            return;
        }
        if self.preview {
            match event.key {
                Key::Up => self.scroll(-1),
                Key::Down => self.scroll(1),
                Key::PageUp => self.scroll(-10),
                Key::PageDown => self.scroll(10),
                Key::Home => self.scroll_row = 0,
                _ => {}
            }
            self.dirty = true;
            return;
        }
        match event.key {
            Key::Up | Key::Down => {
                let down = event.key == Key::Down;
                {
                    let parts = self.storage.parts();
                    let document = &mut *parts.document;
                    let row = editor::line_row(document.as_str(), document.cursor());
                    let row = if down { row + 1 } else { row.saturating_sub(1) };
                    let column = editor::line_column(document.as_str(), document.cursor());
                    let cursor = editor::cursor_at(document.as_str(), row, column);
                    let _ = document.set_cursor(cursor);
                }
                self.scroll_to_cursor();
            }
            Key::Left => {
                self.storage.parts().document.move_left();
                self.scroll_to_cursor();
            }
            Key::Right => {
                self.storage.parts().document.move_right();
                self.scroll_to_cursor();
            }
            Key::Home | Key::End => {
                {
                    let parts = self.storage.parts();
                    let document = &mut *parts.document;
                    let cursor = if event.key == Key::Home {
                        editor::line_start(document.as_str(), document.cursor())
                    } else {
                        editor::line_end(document.as_str(), document.cursor())
                    };
                    let _ = document.set_cursor(cursor);
                }
                self.scroll_to_cursor();
            }
            Key::PageUp => self.scroll(-10),
            Key::PageDown => self.scroll(10),
            Key::Enter => {
                let _ = self.storage.parts().document.insert("\n");
                self.scroll_to_cursor();
            }
            Key::Tab => {
                let _ = self.storage.parts().document.insert("    ");
                self.scroll_to_cursor();
            }
            Key::Backspace => {
                self.storage.parts().document.backspace();
                self.scroll_to_cursor();
            }
            Key::Delete => {
                self.storage.parts().document.delete();
                self.scroll_to_cursor();
            }
            Key::Char(character) => {
                let mut encoded = [0u8; 4];
                let _ = self.storage.parts().document.insert(character.encode_utf8(&mut encoded));
                self.scroll_to_cursor();
            }
            _ => {}
        }
        self.dirty = true;
    }

    fn handle(&mut self, input: Input) {
        match input {
            Input::Mouse { x, y, buttons } => self.mouse(x, y, buttons),
            Input::Key(scancode) => self.key(scancode),
            Input::Resize { width, height } => {
                self.width = i32::from(width).max(1);
                self.height = i32::from(height).max(1);
                self.dirty = true;
            }
            Input::Focus(focused) => {
                self.focused = focused;
                self.dirty = true;
            }
            Input::Wheel(steps) => {
                self.scroll(i32::from(steps) * 3);
                self.dirty = true;
            }
        }
    }

    fn draw_chrome(&mut self) {
        let theme = Theme::NIGHTFALL;
        let canvas = self.storage.parts().canvas;
        canvas.rect(0, 0, self.width, TOOLBAR_HEIGHT, theme.surface);
        for (index, (button, label)) in BUTTONS.iter().enumerate() {
            let area = Self::button_rect(index, self.width);
            let active = self.preview && *button == Button::Preview
                || !self.preview && *button == Button::Plain;
            let control = mantos_gui::Button::new(area, label);
            let _ = control.draw(canvas, &theme, active);
        }
        self.draw_status();
    }

    fn draw_status(&mut self) {
        let theme = Theme::NIGHTFALL;
        let canvas = self.storage.parts().canvas;
        canvas.rect(0, self.height - STATUS_HEIGHT, self.width, STATUS_HEIGHT, theme.surface);
        let _ = mantos_gui::Label::new(
            Rect::new(MARGIN, self.height - STATUS_HEIGHT + 4, self.width - 2 * MARGIN, 16),
            self.message.as_str(),
            theme.muted,
        ).draw(canvas);
    }

    fn draw_dialog(&mut self) {
        let theme = Theme::NIGHTFALL;
        let area = self.dialog_rect();
        let confirm_button = self.dialog_button(0);
        let cancel_button = self.dialog_button(1);
        let canvas = self.storage.parts().canvas;
        canvas.rect(0, 0, self.width, self.height, theme.background);
        canvas.rect(area.x, area.y, area.width, area.height, theme.surface_active);
        let title = if self.dialog == Some(Dialog::Open) { "Open file" } else { "Save file as" };
        let _ = mantos_gui::Label::new(Rect::new(area.x + MARGIN, area.y + 10, area.width - 2 * MARGIN, 16), title, theme.text).draw(canvas);
        let _ = mantos_gui::Label::new(Rect::new(area.x + MARGIN, area.y + 34, area.width - 2 * MARGIN, 16), "Path:", theme.muted).draw(canvas);
        let _ = mantos_gui::Label::new(Rect::new(area.x + MARGIN, area.y + 52, area.width - 2 * MARGIN, 16), self.path_input.as_str(), theme.text).draw(canvas);
        let confirm = if self.dialog == Some(Dialog::Open) { "Open" } else { "Save" };
        let _ = mantos_gui::Button::new(confirm_button, confirm).draw(canvas, &theme, false);
        let _ = mantos_gui::Button::new(cancel_button, "Cancel").draw(canvas, &theme, false);
        self.draw_status();
    }

    fn draw_plain(&mut self) {
        let theme = Theme::NIGHTFALL;
        let area = self.content();
        let columns = (area.width / 8).max(1) as usize;
        let rows = (area.height / 16).max(1) as usize;
        let parts = self.storage.parts();
        let text = parts.document.as_str();
        let cursor_row = editor::line_row(text, parts.document.cursor());
        let cursor_column = editor::line_column(text, parts.document.cursor());
        let canvas = parts.canvas;
        for row in 0..rows {
            let line = editor::visible_line(text, self.scroll_row + row, self.first_column, columns);
            let _ = canvas.text_utf8(area.x, area.y + row as i32 * 16, line, theme.text);
            if self.focused && cursor_row == self.scroll_row + row
                && cursor_column >= self.first_column
                && cursor_column < self.first_column + columns
            {
                canvas.rect(
                    area.x + (cursor_column - self.first_column) as i32 * 8,
                    area.y + row as i32 * 16,
                    8,
                    14,
                    theme.accent,
                );
            }
        }
        if editor::line_count(text) > rows {
            canvas.rect(area.right() - 4, area.y, 4, area.height, theme.border);
        }
    }

    fn draw(&mut self) -> bool {
        {
            let canvas = self.storage.parts().canvas;
            canvas.clear();
            canvas.rect(0, 0, self.width, self.height, Theme::NIGHTFALL.background);
        }
        if self.dialog.is_some() {
            self.draw_dialog();
        } else {
            if self.preview {
                let area = self.content();
                let parts = self.storage.parts();
                let mut renderer = Renderer::<LARGE_COMMANDS>::new(Theme::NIGHTFALL);
                let _ = renderer.render(parts.canvas, parts.document.as_str(), area, self.scroll_row);
            } else {
                self.draw_plain();
            }
            self.draw_chrome();
        }
        self.storage.parts().canvas.overflow() == false
    }

    fn send_frame(&mut self, id: u64) -> bool {
        let length = {
            let parts = self.storage.parts();
            let mut writer = FrameWriter::new(parts.frame);
            if !writer.canvas(parts.canvas) {
                return false;
            }
            let Some(length) = writer.finish() else { return false };
            length
        };
        let parts = self.storage.parts();
        let frame = parts.frame;
        let mut rest = &frame[..length];
        while !rest.is_empty() {
            let count = rest.len().min(IO_CHUNK);
            let written = sdk::terminal_write(id, &rest[..count]);
            if written > 0 {
                rest = &rest[written as usize..];
            } else if written < 0 {
                return false;
            } else {
                sdk::wait_event(1);
            }
        }
        true
    }
}

pub fn initialize_terminal() -> Option<u64> {
    if sdk::argument_count() < 1 {
        return None;
    }
    let mut buffer = [0u8; 32];
    match sdk::argument(0, &mut buffer).map(|length| &buffer[..length]) {
        Some([digit @ b'1'..=b'4']) => {
            let id = u64::from(digit - b'0');
            (sdk::terminal_bind(id) == 0).then_some(id)
        }
        _ => None,
    }
}

pub fn run(id: u64) -> ! {
    let Some(mut app) = App::new() else {
        sdk::exit(1)
    };
    let mut decoder = InputDecoder::new();
    loop {
        let mut input = [0u8; 128];
        let count = sdk::terminal_read(id, &mut input);
        if count < 0 {
            sdk::exit(1);
        }
        for &byte in &input[..count as usize] {
            if let Some(event) = decoder.push(byte) {
                app.handle(event);
            }
        }
        if app.dirty {
            let drawn = app.draw();
            let sent = drawn && app.send_frame(id);
            if !sent {
                app.message("Could not render frame");
            }
            app.dirty = false;
        }
        sdk::wait_event(u32::MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toolbar_buttons_fit_and_hit_their_drawn_areas() {
        // The desktop's 384px minimum window minus its 16px horizontal insets.
        let minimum_width = 384 - 2 * 8;
        for width in minimum_width..=u16::MAX as i32 {
            let window = Rect::new(0, 0, width, TOOLBAR_HEIGHT);
            let mut canvas = Canvas::new();
            for (index, (button, label)) in BUTTONS.iter().enumerate() {
                let area = App::button_rect(index, width);
                assert!(window.encloses(area), "{width}: {area:?}");
                for other in 0..index {
                    assert!(!area.intersects(App::button_rect(other, width)));
                }
                assert_eq!(App::button_at(width, area.x, area.y), Some(*button));
                assert_eq!(
                    App::button_at(width, area.right() - 1, area.bottom() - 1),
                    Some(*button)
                );
                let control = mantos_gui::Button::new(area, label);
                assert!(control.draw(&mut canvas, &Theme::NIGHTFALL, false));
                let glyphs = canvas.commands().iter().filter(|command| {
                    command.kind == mantos_sdk::DrawCommand::GLYPH
                }).collect::<std::vec::Vec<_>>();
                assert_eq!(glyphs.len(), label.chars().count(), "{width}: {label}");
                assert!(glyphs.iter().all(|command| {
                    command.x >= area.x && command.x + 8 <= area.right()
                }), "{width}: {label}");
                canvas.clear();
            }
        }
    }
}
