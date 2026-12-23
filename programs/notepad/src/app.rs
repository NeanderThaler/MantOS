use mantos_sdk as sdk;
use mantos_gui::{
    Canvas, Color, FrameWriter, Input, InputDecoder, Key, KeyDecoder,
    LARGE_COMMANDS, LARGE_FRAME_SIZE, Rect, TextBuffer, Theme,
};

use crate::browser::{self, Path};
use crate::document::{load_into, Document, DOCUMENT_CAPACITY, PATH_CAPACITY};
use crate::editor;
use crate::markdown::Renderer;

#[cfg(not(test))]
use mantos_sdk as files;
#[cfg(test)]
use tests::files;

const DEFAULT_WIDTH: i32 = 640;
const DEFAULT_HEIGHT: i32 = 520;
const MARGIN: i32 = 8;
const GAP: i32 = 4;
/// Height of a button, large enough for a finger.
const BUTTON_HEIGHT: i32 = 44;
/// From this width on, the file name is between the buttons; below it, the
/// name and the two views get a second row.
const WIDE_WIDTH: i32 = 800;
const FILE_BUTTON_WIDTH: i32 = 88;
const VIEW_BUTTON_WIDTH: i32 = 88;
/// Space between the edge of the page and its text.
const TEXT_INSET: i32 = 8;
const STATUS_HEIGHT: i32 = 24;
/// Height of a file in the list of a dialog, large enough for a finger.
const ROW_HEIGHT: i32 = 28;
const DIVIDER: Color = [0x24, 0x49, 0x3a];
const IO_CHUNK: usize = 2048;
const LISTING_BYTES: usize = 4096;

const CANVAS_BYTES: usize = core::mem::size_of::<Canvas<LARGE_COMMANDS>>();
const DOCUMENT_BYTES: usize = core::mem::size_of::<Document>();
const FRAME_BYTES: usize = LARGE_FRAME_SIZE;
const SCRATCH_BYTES: usize = DOCUMENT_CAPACITY;
const STORAGE_BYTES: usize =
    CANVAS_BYTES + DOCUMENT_BYTES + FRAME_BYTES + SCRATCH_BYTES + LISTING_BYTES;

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
    listing: &'a mut [u8],
}

impl Storage {
    fn map() -> Option<Self> {
        let address = sdk::memory_map(STORAGE_BYTES);
        if address <= 0 {
            return None;
        }
        Some(unsafe { Self::at(address as usize) })
    }

    /// # Safety
    /// `base` must be valid for writes of `STORAGE_BYTES` and aligned for a
    /// `Document`.
    unsafe fn at(base: usize) -> Self {
        let document = base as *mut Document;
        let canvas = (base + DOCUMENT_BYTES) as *mut Canvas<LARGE_COMMANDS>;
        let frame = (base + DOCUMENT_BYTES + CANVAS_BYTES) as *mut u8;
        let scratch = unsafe { frame.add(FRAME_BYTES) };
        unsafe {
            Document::init_in_place(document);
            Canvas::init_in_place(canvas);
        }
        Self { base, document, canvas, frame, scratch }
    }

    fn parts(&mut self) -> StorageParts<'_> {
        unsafe {
            StorageParts {
                document: &mut *self.document,
                canvas: &mut *self.canvas,
                frame: core::slice::from_raw_parts_mut(self.frame, FRAME_BYTES),
                scratch: core::slice::from_raw_parts_mut(self.scratch, SCRATCH_BYTES),
                listing: core::slice::from_raw_parts_mut(
                    self.scratch.add(SCRATCH_BYTES),
                    LISTING_BYTES,
                ),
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
    /// The button to the folder above.
    DialogUp,
    /// A file or folder of the dialog's list, by its place there.
    Entry(usize),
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
    /// The window needs a new frame.
    dirty: bool,
    /// The document differs from the file, or was never saved.
    modified: bool,
    scroll_row: usize,
    first_column: usize,
    preview_row: usize,
    path: TextBuffer<PATH_CAPACITY>,
    /// The name typed in a dialog.
    path_input: TextBuffer<PATH_CAPACITY>,
    /// The folder shown in a dialog, ending with `/`.
    folder: Path,
    listing_length: usize,
    /// The first file of the list which is shown.
    list_top: usize,
    dialog: Option<Dialog>,
    message: TextBuffer<128>,
}

impl App {
    fn new() -> Option<Self> {
        Some(Self::with_storage(Storage::map()?))
    }

    fn with_storage(storage: Storage) -> Self {
        let mut app = Self {
            storage,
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
            modified: false,
            scroll_row: 0,
            first_column: 0,
            preview_row: 0,
            path: TextBuffer::with_capacity(),
            path_input: TextBuffer::with_capacity(),
            folder: Path::with_capacity(),
            listing_length: 0,
            list_top: 0,
            dialog: None,
            message: TextBuffer::with_capacity(),
        };
        app.message("F5 preview, Ctrl+S save");
        app
    }

    fn message(&mut self, text: &str) {
        self.message.clear();
        let _ = self.message.insert(text);
    }

    fn header_height(width: i32) -> i32 {
        if width >= WIDE_WIDTH {
            BUTTON_HEIGHT + 2 * GAP
        } else {
            2 * BUTTON_HEIGHT + 3 * GAP
        }
    }

    /// The page with the text or the preview, between header and status.
    fn page(&self) -> Rect {
        let top = Self::header_height(self.width);
        Rect::new(
            MARGIN,
            top,
            (self.width - 2 * MARGIN).max(0),
            (self.height - top - STATUS_HEIGHT - GAP).max(0),
        )
    }

    fn content(&self) -> Rect {
        self.page().inset(TEXT_INSET)
    }

    /// The columns and rows of text which fit on the page.
    fn text_size(&self) -> (usize, usize) {
        let area = self.content();
        ((area.width / 8) as usize, (area.height / 16) as usize)
    }

    /// The file actions are on the left, the two views on the right.
    fn button_rect(index: usize, width: i32) -> Rect {
        let wide = width >= WIDE_WIDTH;
        if index < 4 {
            let button_width = if wide {
                FILE_BUTTON_WIDTH
            } else {
                ((width - 2 * MARGIN - 3 * GAP) / 4).max(1)
            };
            Rect::new(
                MARGIN + index as i32 * (button_width + GAP),
                GAP,
                button_width,
                BUTTON_HEIGHT,
            )
        } else {
            let from_right = (BUTTONS.len() - index) as i32;
            Rect::new(
                width - MARGIN - from_right * VIEW_BUTTON_WIDTH - (from_right - 1) * GAP,
                if wide { GAP } else { BUTTON_HEIGHT + 2 * GAP },
                VIEW_BUTTON_WIDTH,
                BUTTON_HEIGHT,
            )
        }
    }

    /// Where the file name and the state are shown.
    fn title_area(width: i32) -> Rect {
        let views = Self::button_rect(4, width);
        let x = if width >= WIDE_WIDTH {
            Self::button_rect(3, width).right() + 2 * MARGIN
        } else {
            MARGIN
        };
        Rect::new(x, views.y, (views.x - MARGIN - x).max(0), BUTTON_HEIGHT)
    }

    fn button_at(width: i32, x: i32, y: i32) -> Option<Button> {
        (0..BUTTONS.len()).find(|&index| {
            Self::button_rect(index, width).contains(x, y)
        }).map(|index| BUTTONS[index].0)
    }

    /// The dialog fills the window: the name, two buttons, the folder with a
    /// button to the one above, and the list. The name and the buttons are at
    /// the top, where an on-screen keyboard does not cover them.
    fn name_box(&self) -> Rect {
        Rect::new(
            MARGIN + 48,
            32,
            (self.width - 2 * MARGIN - 48).max(0),
            BUTTON_HEIGHT,
        )
    }

    fn dialog_button(&self, index: usize) -> Rect {
        let width = (self.width - 3 * MARGIN) / 2;
        Rect::new(
            MARGIN + index as i32 * (width + MARGIN),
            self.name_box().bottom() + GAP,
            width,
            BUTTON_HEIGHT,
        )
    }

    fn up_button(&self) -> Rect {
        Rect::new(
            self.width - MARGIN - 64,
            self.dialog_button(0).bottom() + GAP,
            64,
            BUTTON_HEIGHT,
        )
    }

    fn list_area(&self) -> Rect {
        let top = self.up_button().bottom() + GAP;
        Rect::new(
            MARGIN,
            top,
            (self.width - 2 * MARGIN).max(0),
            (self.height - STATUS_HEIGHT - GAP - top).max(ROW_HEIGHT),
        )
    }

    fn list_rows(&self) -> usize {
        (self.list_area().height / ROW_HEIGHT) as usize
    }

    /// The first file of the list which still fills it to the bottom.
    fn last_list_top(&mut self) -> usize {
        let count = {
            let parts = self.storage.parts();
            let listing = &parts.listing[..self.listing_length];
            browser::entries(core::str::from_utf8(listing).unwrap_or_default()).count()
        };
        count.saturating_sub(self.list_rows())
    }

    fn dialog_button_at(&self, x: i16, y: i16) -> Option<MouseTarget> {
        let (x, y) = (i32::from(x), i32::from(y));
        if self.dialog_button(0).contains(x, y) {
            return Some(if self.dialog == Some(Dialog::Open) {
                MouseTarget::DialogOpen
            } else {
                MouseTarget::DialogSave
            });
        }
        if self.dialog_button(1).contains(x, y) {
            return Some(MouseTarget::DialogCancel);
        }
        if self.up_button().contains(x, y) {
            return Some(MouseTarget::DialogUp);
        }
        let area = self.list_area();
        if !area.contains(x, y) {
            return None;
        }
        let row = ((y - area.y) / ROW_HEIGHT) as usize;
        (row < self.list_rows()).then_some(MouseTarget::Entry(self.list_top + row))
    }

    fn activate_dialog(&mut self, target: MouseTarget) {
        match target {
            MouseTarget::DialogCancel => {
                self.dialog = None;
                self.path_input.clear();
                self.message("");
            }
            MouseTarget::DialogOpen => self.open_file(),
            MouseTarget::DialogSave => self.save_path(true),
            MouseTarget::DialogUp => {
                let mut above = Path::with_capacity();
                let _ = above.insert(browser::parent(self.folder.as_str()));
                self.show_folder(above);
            }
            MouseTarget::Entry(index) => self.pick(index),
            _ => {}
        }
    }

    /// Enters a folder of the list, opens a file, or takes over its name.
    fn pick(&mut self, index: usize) {
        let mut name = Path::with_capacity();
        let mut folder = Path::with_capacity();
        let is_folder = {
            let parts = self.storage.parts();
            let listing = core::str::from_utf8(&parts.listing[..self.listing_length]);
            let Some((entry, is_folder)) =
                browser::entries(listing.unwrap_or_default()).nth(index)
            else {
                return;
            };
            let _ = name.insert(entry);
            is_folder
        };
        if is_folder {
            if folder.insert(self.folder.as_str())
                && folder.insert(name.as_str())
                && folder.insert("/")
            {
                self.show_folder(folder);
            }
            return;
        }
        self.path_input = name;
        if self.dialog == Some(Dialog::Open) {
            self.open_file();
        }
    }

    fn show_folder(&mut self, folder: Path) {
        self.folder = folder;
        self.list_top = 0;
        let listing = self.storage.parts().listing;
        let path = self.folder.as_str();
        // The listing takes a folder without the final slash.
        let path = path.strip_suffix('/').filter(|path| !path.is_empty()).unwrap_or(path);
        match files::list_directory(path, listing) {
            Some(length) => {
                self.listing_length = length;
                self.message("Tap a file or folder, or type a name");
            }
            None => {
                self.listing_length = 0;
                self.message("Could not list this folder");
            }
        }
    }

    /// Shows the folder of the current file, else `/tmp`, where files can be
    /// saved on boards without a disk.
    fn start_dialog(&mut self, dialog: Dialog) {
        self.dialog = Some(dialog);
        let mut folder = Path::with_capacity();
        self.path_input.clear();
        if self.path.is_empty() {
            let _ = folder.insert(if files::path_is_directory("/tmp") { "/tmp/" } else { "/" });
        } else {
            let (parent, name) = browser::split(self.path.as_str());
            let _ = folder.insert(parent);
            if dialog == Dialog::SaveAs {
                let _ = self.path_input.insert(name);
            }
        }
        self.show_folder(folder);
    }

    /// The path of the name in the dialog, with `.txt` for a new file without
    /// an extension.
    fn chosen_path(&self) -> Option<Path> {
        let name = self.path_input.as_str();
        if name.is_empty() {
            return None;
        }
        let mut path = browser::join(self.folder.as_str(), name)?;
        let new = self.dialog == Some(Dialog::SaveAs) && !files::file_exists(path.as_str());
        (!new || !browser::needs_extension(name) || path.insert(".txt")).then_some(path)
    }

    fn open_dialog(&mut self) {
        self.start_dialog(Dialog::Open);
    }

    fn save_dialog(&mut self) {
        if self.path.is_empty() {
            self.start_dialog(Dialog::SaveAs);
        } else {
            self.save_file();
        }
    }

    fn save_as_dialog(&mut self) {
        self.start_dialog(Dialog::SaveAs);
    }

    fn open_file(&mut self) {
        let Some(chosen) = self.chosen_path() else {
            self.message("Choose a file");
            return;
        };
        let path = chosen.as_str();
        let result = {
            let parts = self.storage.parts();
            load_into(path, parts.document, parts.scratch, |path, offset, output| {
                files::read_file_range(path, offset, output)
            })
        };
        match result {
            Ok(()) => {
                self.path.clear();
                let _ = self.path.insert(path);
                self.dialog = None;
                self.reset_view();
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
            let Some(chosen) = self.chosen_path() else {
                self.message("Type a name");
                return;
            };
            let saved = {
                let parts = self.storage.parts();
                files::write_file(chosen.as_str(), parts.document.as_bytes())
            };
            if saved {
                self.path = chosen;
                self.dialog = None;
                self.modified = false;
                self.message("Saved ");
                let _ = self.message.insert(self.path.as_str());
            } else {
                self.message("Could not save file");
            }
        } else {
            let saved = {
                let parts = self.storage.parts();
                files::write_file(self.path.as_str(), parts.document.as_bytes())
            };
            self.modified &= !saved;
            self.message(if saved { "Saved" } else { "Could not save file" });
        }
    }

    fn new_document(&mut self) {
        self.storage.parts().document.clear();
        self.path.clear();
        self.reset_view();
        self.message("New document");
    }

    /// Shows the start of another document in the editor.
    fn reset_view(&mut self) {
        self.modified = false;
        self.scroll_row = 0;
        self.first_column = 0;
        self.preview_row = 0;
        self.preview = false;
    }

    /// Switches the view. Each view keeps its own scroll position.
    fn set_preview(&mut self, preview: bool) {
        self.preview = preview;
        if preview {
            self.clamp_preview_scroll();
        }
        self.message(if preview { "Markdown preview" } else { "Plain editing" });
    }

    fn activate(&mut self, button: Button) {
        match button {
            Button::New => self.new_document(),
            Button::Open => self.open_dialog(),
            Button::Save => self.save_dialog(),
            Button::SaveAs => self.save_as_dialog(),
            Button::Plain => self.set_preview(false),
            Button::Preview => self.set_preview(true),
        }
    }

    fn mouse(&mut self, x: i16, y: i16, buttons: u8) {
        let left = buttons & 1 != 0;
        if left && !self.left {
            self.pressed = if self.dialog.is_some() {
                self.dialog_button_at(x, y)
            } else if let Some(button) = Self::button_at(self.width, i32::from(x), i32::from(y)) {
                Some(MouseTarget::Button(button))
            } else if self.page().contains(i32::from(x), i32::from(y)) {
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
                    MouseTarget::Text => false,
                    _ => self.dialog_button_at(x, y) == Some(target),
                };
                if same {
                    match target {
                        MouseTarget::Button(button) => self.activate(button),
                        MouseTarget::Text => {}
                        _ => self.activate_dialog(target),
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
        let (columns, rows) = self.text_size();
        if columns == 0 || rows == 0 {
            return;
        }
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

    /// The line and character column of the cursor, from zero.
    fn cursor_position(&mut self) -> (usize, usize) {
        let parts = self.storage.parts();
        let text = parts.document.as_str();
        (
            editor::line_row(text, parts.document.cursor()),
            editor::line_column(text, parts.document.cursor()),
        )
    }

    fn cursor_visible(&mut self) -> bool {
        let (columns, rows) = self.text_size();
        let (row, column) = self.cursor_position();
        (self.scroll_row..self.scroll_row + rows).contains(&row)
            && (self.first_column..self.first_column + columns).contains(&column)
    }

    fn scroll_to_cursor(&mut self) {
        let (columns, rows) = self.text_size();
        if columns == 0 || rows == 0 {
            return;
        }
        let (row, column) = self.cursor_position();
        if row < self.scroll_row {
            self.scroll_row = row;
        } else if row >= self.scroll_row + rows {
            self.scroll_row = row + 1 - rows;
        }
        if column < self.first_column {
            self.first_column = column;
        } else if column >= self.first_column + columns {
            self.first_column = column + 1 - columns;
        }
    }

    fn scroll(&mut self, steps: i32) {
        let row = if self.preview { self.preview_row } else { self.scroll_row };
        let row = if steps < 0 {
            row.saturating_sub((-steps) as usize)
        } else {
            row.saturating_add(steps as usize)
        };
        if self.preview {
            self.preview_row = row;
            self.clamp_preview_scroll();
            return;
        }
        let rows = self.text_size().1.max(1);
        let count = editor::line_count(self.storage.parts().document.as_str());
        self.scroll_row = row.min(count.saturating_sub(rows));
    }

    /// Keeps the editor from scrolling past the end of a line or the text.
    fn clamp_editor_scroll(&mut self) {
        let (columns, rows) = self.text_size();
        if columns == 0 || rows == 0 {
            return;
        }
        let text = self.storage.parts().document.as_str();
        let longest = text.split('\n').map(|line| line.chars().count()).max().unwrap_or(0);
        let count = editor::line_count(text);
        self.scroll_row = self.scroll_row.min(count.saturating_sub(rows));
        // One more column for the cursor behind the longest line.
        self.first_column = self.first_column.min((longest + 1).saturating_sub(columns));
    }

    /// Keeps the preview from scrolling past its last drawn row. The renderer
    /// does not count rows, so this searches for the last row from which it
    /// still draws something. It overwrites the canvas.
    fn clamp_preview_scroll(&mut self) {
        let area = self.content();
        let rows = self.text_size().1;
        if self.preview_row == 0 || rows == 0 {
            return;
        }
        let parts = self.storage.parts();
        let (canvas, source) = (parts.canvas, parts.document.as_str());
        let mut draws_from = |row| {
            canvas.clear();
            let below = Rect::new(area.x, 0, area.width, i32::MAX);
            let _ = Renderer::<LARGE_COMMANDS>::new(Theme::NIGHTFALL)
                .render(canvas, source, below, row);
            !canvas.commands().is_empty()
        };
        // Every row takes at least one byte of the source.
        self.preview_row = self.preview_row.min(source.len());
        let bottom = self.preview_row + rows - 1;
        if draws_from(bottom) {
            return;
        }
        let (mut low, mut high) = (0, bottom);
        while low < high {
            let middle = low + (high - low + 1) / 2;
            if draws_from(middle) {
                low = middle;
            } else {
                high = middle - 1;
            }
        }
        self.preview_row = (low + 1).saturating_sub(rows);
    }

    /// Takes over a new content size without losing the editing position.
    fn resize(&mut self, width: i32, height: i32) {
        let follow = self.cursor_visible();
        self.width = width;
        self.height = height;
        self.clamp_editor_scroll();
        if follow {
            self.scroll_to_cursor();
        }
        self.clamp_preview_scroll();
        self.list_top = self.list_top.min(self.last_list_top());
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
            self.set_preview(!self.preview);
            self.dirty = true;
            return;
        }
        if event.control && !event.alt {
            match event.key {
                Key::Char('o') | Key::Char('O') => self.open_dialog(),
                Key::Char('s') | Key::Char('S') => self.save_dialog(),
                Key::Home if self.preview => self.preview_row = 0,
                Key::End if self.preview => {
                    self.preview_row = usize::MAX;
                    self.clamp_preview_scroll();
                }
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
                Key::Home => self.preview_row = 0,
                Key::End => {
                    self.preview_row = usize::MAX;
                    self.clamp_preview_scroll();
                }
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
                self.modified |= self.storage.parts().document.insert("\n");
                self.scroll_to_cursor();
            }
            Key::Tab => {
                self.modified |= self.storage.parts().document.insert("    ");
                self.scroll_to_cursor();
            }
            Key::Backspace => {
                self.modified |= self.storage.parts().document.backspace();
                self.scroll_to_cursor();
            }
            Key::Delete => {
                self.modified |= self.storage.parts().document.delete();
                self.scroll_to_cursor();
            }
            Key::Char(character) => {
                let mut encoded = [0u8; 4];
                let text = character.encode_utf8(&mut encoded);
                self.modified |= self.storage.parts().document.insert(text);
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
                self.resize(i32::from(width).max(1), i32::from(height).max(1));
                self.dirty = true;
            }
            Input::Focus(focused) => {
                self.focused = focused;
                self.dirty = true;
            }
            Input::Wheel(steps) => {
                // Away from the user shows what is above, as in the shell.
                if self.dialog.is_some() {
                    let steps = i32::from(steps);
                    self.list_top = if steps > 0 {
                        self.list_top.saturating_sub(steps as usize)
                    } else {
                        (self.list_top + (-steps) as usize).min(self.last_list_top())
                    };
                } else {
                    self.scroll(-i32::from(steps) * 3);
                }
                self.dirty = true;
            }
        }
    }

    /// The buttons, the file name and the state of the document and the view.
    /// All of it is at the top, which an on-screen keyboard leaves visible.
    fn draw_header(&mut self) {
        let theme = Theme::NIGHTFALL;
        let (width, preview, modified, pressed) =
            (self.width, self.preview, self.modified, self.pressed);
        let title = Self::title_area(width);
        let columns = (title.width / 8).max(0) as usize;
        let marker = if modified { "* " } else { "" };
        let path = if self.path.is_empty() { "Untitled" } else { self.path.as_str() };
        let name = shorten_path(path, columns.saturating_sub(marker.len()));
        let state = match (preview, modified, self.path.is_empty()) {
            (false, true, _) => "Editing - unsaved",
            (false, false, false) => "Editing - saved",
            (false, false, true) => "Editing - new",
            (true, true, _) => "Preview - unsaved",
            (true, false, false) => "Preview - saved",
            (true, false, true) => "Preview - new",
        };
        let canvas = self.storage.parts().canvas;
        canvas.rect(0, Self::header_height(width) - 1, width, 1, DIVIDER);
        for (index, (button, label)) in BUTTONS.iter().enumerate() {
            let look = match button {
                Button::Plain if !preview => Look::Selected,
                Button::Preview if preview => Look::Selected,
                Button::Plain | Button::Preview => Look::Unselected,
                _ => Look::Action,
            };
            let area = Self::button_rect(index, width);
            paint_button(canvas, area, label, look);
            if pressed == Some(MouseTarget::Button(*button)) {
                canvas.rect(area.x + 8, area.y + 4, area.width - 16, 2, theme.accent);
            }
        }
        draw_text(canvas, title.x, title.y + 4, title.right(), marker, theme.accent);
        let x = title.x + 8 * marker.len() as i32;
        draw_text(canvas, x, title.y + 4, title.right(), name.as_str(), theme.text);
        let color = if modified { theme.accent } else { theme.muted };
        draw_text(canvas, title.x, title.y + 24, title.right(), state, color);
    }

    fn draw_status(&mut self) {
        let theme = Theme::NIGHTFALL;
        let mut position = TextBuffer::<48>::with_capacity();
        if self.dialog.is_none() {
            if self.preview {
                let _ = position.insert("Read only");
            } else {
                let (row, column) = self.cursor_position();
                let _ = position.insert("Ln ");
                insert_number(&mut position, row + 1);
                let _ = position.insert(", Col ");
                insert_number(&mut position, column + 1);
            }
        }
        let (width, top) = (self.width, self.height - STATUS_HEIGHT);
        let canvas = self.storage.parts().canvas;
        canvas.rect(0, top, width, 1, DIVIDER);
        let right = width - MARGIN - 8 * position.len() as i32;
        let end = if position.is_empty() { right } else { right - 2 * MARGIN };
        draw_text(canvas, MARGIN, top + 4, end, self.message.as_str(), theme.muted);
        draw_text(canvas, right, top + 4, width - MARGIN, position.as_str(), theme.text);
    }

    fn draw_dialog(&mut self) {
        let theme = Theme::NIGHTFALL;
        let (area, up, name) = (self.list_area(), self.up_button(), self.name_box());
        let confirm_button = self.dialog_button(0);
        let cancel_button = self.dialog_button(1);
        let (rows, top, width) = (self.list_rows(), self.list_top, self.width);
        let columns = ((area.width - 2 * MARGIN) / 8).max(1) as usize;
        let title = if self.dialog == Some(Dialog::Open) { "Open file" } else { "Save file as" };
        let folder_end = up.x - MARGIN;
        let folder = shorten_path(
            self.folder.as_str(),
            ((folder_end - MARGIN - 24) / 8).max(0) as usize,
        );
        // The end of a long name, where the next character appears.
        let typed = shorten_path(
            self.path_input.as_str(),
            ((name.width - 2 * MARGIN) / 8).max(0) as usize,
        );
        let parts = self.storage.parts();
        let listing = core::str::from_utf8(&parts.listing[..self.listing_length]);
        let canvas = parts.canvas;
        let right = width - MARGIN;
        draw_text(canvas, MARGIN, 8, right, title, theme.text);
        draw_text(canvas, MARGIN, up.y + 14, folder_end, "In", theme.muted);
        draw_text(canvas, MARGIN + 24, up.y + 14, folder_end, folder.as_str(), theme.text);
        draw_text(canvas, MARGIN, name.y + 14, name.x, "Name", theme.muted);
        paint_button(canvas, up, "Up", Look::Action);
        canvas.rect(area.x, area.y, area.width, area.height, DIVIDER);
        canvas.rect(area.x + 1, area.y, area.width - 2, area.height - 1, theme.background);
        let entries = browser::entries(listing.unwrap_or_default());
        for (row, (entry, is_folder)) in entries.skip(top).take(rows).enumerate() {
            let y = area.y + row as i32 * ROW_HEIGHT;
            let color = if is_folder { theme.accent } else { theme.text };
            let _ = canvas.text_utf8(area.x + MARGIN, y + 6, shortened(entry, columns), color);
            if is_folder {
                let x = area.x + MARGIN + 8 * shortened(entry, columns).chars().count() as i32;
                let _ = canvas.text_utf8(x, y + 6, "/", color);
            }
            canvas.rect(area.x, y + ROW_HEIGHT - 1, area.width, 1, DIVIDER);
        }
        // The name takes the keys: focus edge and caret.
        rounded(canvas, name, theme.border);
        rounded(canvas, name.inset(2), theme.background);
        draw_text(canvas, name.x + MARGIN, name.y + 14, name.right(), typed.as_str(), theme.text);
        let caret = name.x + MARGIN + 8 * typed.as_str().chars().count() as i32;
        canvas.rect(caret.min(name.right() - 4), name.y + 14, 2, 16, theme.accent);
        let confirm = if self.dialog == Some(Dialog::Open) { "Open" } else { "Save" };
        paint_button(canvas, confirm_button, confirm, Look::Action);
        paint_button(canvas, cancel_button, "Cancel", Look::Action);
        self.draw_status();
    }

    fn draw_plain(&mut self) {
        let theme = Theme::NIGHTFALL;
        let (page, area, width, height) = (self.page(), self.content(), self.width, self.height);
        let (columns, rows) = self.text_size();
        let (cursor_row, cursor_column) = self.cursor_position();
        let parts = self.storage.parts();
        let text = parts.document.as_str();
        let canvas = parts.canvas;
        // Tabs take more columns than they count, so the text is clipped.
        canvas.clip(area);
        for row in 0..rows {
            let y = area.y + row as i32 * 16;
            let line = editor::visible_line(text, self.scroll_row + row, self.first_column, columns);
            let _ = canvas.text_utf8(area.x, y, line, theme.text);
            if cursor_row == self.scroll_row + row
                && cursor_column >= self.first_column
                && cursor_column < self.first_column + columns
            {
                let x = area.x + (cursor_column - self.first_column) as i32 * 8;
                if self.focused {
                    canvas.rect(x, y, 2, 16, theme.accent);
                } else {
                    // A hollow box, as the window does not take keys.
                    canvas.rect(x, y, 8, 1, theme.muted);
                    canvas.rect(x, y + 15, 8, 1, theme.muted);
                    canvas.rect(x, y, 1, 16, theme.muted);
                    canvas.rect(x + 7, y, 1, 16, theme.muted);
                }
            }
        }
        canvas.clip(Rect::new(0, 0, width, height));
        let count = editor::line_count(text);
        if rows > 0 && count > rows {
            let track = rows as i32 * 16;
            let thumb = (i64::from(track) * rows as i64 / count as i64).max(16) as i32;
            let top = i64::from(track - thumb).max(0) * self.scroll_row as i64
                / (count - rows) as i64;
            canvas.rect(page.right() - 6, area.y + top as i32, 4, thumb.min(track), theme.border);
        }
    }

    /// The frame of the page. A wider, brighter edge shows that the window
    /// takes keys.
    fn draw_page(&mut self) {
        let theme = Theme::NIGHTFALL;
        let (page, focused) = (self.page(), self.focused);
        let (edge, thickness) = if focused { (theme.border, 2) } else { (DIVIDER, 1) };
        let canvas = self.storage.parts().canvas;
        rounded(canvas, page, edge);
        rounded(canvas, page.inset(thickness), theme.background);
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
            self.draw_page();
            if self.preview {
                let area = self.content();
                let parts = self.storage.parts();
                let mut renderer = Renderer::<LARGE_COMMANDS>::new(Theme::NIGHTFALL);
                let _ = renderer.render(parts.canvas, parts.document.as_str(), area, self.preview_row);
            } else {
                self.draw_plain();
            }
            self.draw_header();
            self.draw_status();
        }
        self.storage.parts().canvas.overflow() == false
    }

    fn send_frame(&mut self, id: u64) -> bool {
        let length = {
            let parts = self.storage.parts();
            let Some(length) = write_frame(parts.frame, parts.canvas) else {
                return false;
            };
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

/// Encodes a frame like `FrameWriter::canvas`, but lets a run of text continue
/// across spaces. They paint nothing, and the preview colors those between words
/// differently, which would split its lines into more runs than a frame of a
/// large window can hold.
fn write_frame<const N: usize>(frame: &mut [u8], canvas: &Canvas<N>) -> Option<usize> {
    let mut writer = FrameWriter::new(frame);
    let mut run = TextBuffer::<1024>::with_capacity();
    let (mut x, mut y, mut color, mut columns) = (0, 0, 0, 0);
    for command in canvas.commands() {
        let glyph = command.kind == mantos_sdk::DrawCommand::GLYPH;
        let character = command.width as u8;
        if glyph && character == b' ' {
            continue;
        }
        let mut encoded = [0u8; 4];
        let text = (character as char).encode_utf8(&mut encoded);
        let gap = command.x - (x + 8 * columns);
        let continues = glyph
            && !run.is_empty()
            && command.y == y
            && command.color == color
            && gap >= 0
            && gap % 8 == 0
            && run.len() + (gap / 8) as usize + text.len() <= 1024;
        if continues {
            for _ in 0..gap / 8 {
                let _ = run.insert(" ");
            }
            columns += gap / 8;
        } else {
            if !run.is_empty() && !writer.text(x, y, run.as_str(), color) {
                return None;
            }
            run.clear();
            (x, y, color, columns) = (command.x, command.y, command.color, 0);
        }
        if glyph {
            let _ = run.insert(text);
            columns += 1;
        } else if !writer.command(command) {
            return None;
        }
    }
    if !run.is_empty() && !writer.text(x, y, run.as_str(), color) {
        return None;
    }
    writer.finish()
}

/// The first `columns` characters.
fn shortened(text: &str, columns: usize) -> &str {
    let end = text.char_indices().nth(columns).map_or(text.len(), |(end, _)| end);
    &text[..end]
}

/// A path in at most `columns` characters. It keeps the end: as many whole
/// folders as fit, else the name, else the end of the name.
fn shorten_path(path: &str, columns: usize) -> TextBuffer<PATH_CAPACITY> {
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
            let start = path.char_indices().nth(skip).map_or(path.len(), |(start, _)| start);
            (dots, &path[start..])
        }
    };
    let _ = output.insert(prefix);
    let _ = output.insert(tail);
    output
}

fn insert_number<const N: usize>(text: &mut TextBuffer<N>, number: usize) {
    if number >= 10 {
        insert_number(text, number / 10);
    }
    let digit = [b'0' + (number % 10) as u8];
    let _ = text.insert(core::str::from_utf8(&digit).unwrap_or_default());
}

/// One line of text from `x`, cut off before `right`.
fn draw_text<const N: usize>(
    canvas: &mut Canvas<N>,
    x: i32,
    y: i32,
    right: i32,
    text: &str,
    color: Color,
) {
    let _ = mantos_gui::Label::new(Rect::new(x, y, right - x, 16), text, color).draw(canvas);
}

/// A rectangle with small rounded corners.
fn rounded<const N: usize>(canvas: &mut Canvas<N>, area: Rect, color: Color) {
    canvas.rect(area.x + 3, area.y, area.width - 6, area.height, color);
    canvas.rect(area.x + 1, area.y + 1, area.width - 2, area.height - 2, color);
    canvas.rect(area.x, area.y + 3, area.width, area.height - 6, color);
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Look {
    Action,
    /// The current view: an edge and a bar below the label, not only a color.
    Selected,
    Unselected,
}

fn paint_button<const N: usize>(canvas: &mut Canvas<N>, area: Rect, label: &str, look: Look) {
    let theme = Theme::NIGHTFALL;
    let (edge, fill, ink) = match look {
        Look::Action => (theme.surface, theme.surface, theme.text),
        Look::Selected => (theme.accent, theme.surface, theme.accent),
        Look::Unselected => (DIVIDER, theme.background, theme.muted),
    };
    rounded(canvas, area, edge);
    rounded(canvas, area.inset(1), fill);
    if look == Look::Selected {
        canvas.rect(area.x + 8, area.bottom() - 8, area.width - 16, 3, theme.accent);
    }
    let x = area.x + (area.width - 8 * label.chars().count() as i32).max(0) / 2;
    draw_text(canvas, x, area.y + (area.height - 16) / 2, area.right(), label, ink);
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
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::string::String;
    use std::vec::Vec;

    use mantos_sdk::DrawCommand;

    use super::*;

    std::thread_local! {
        static FILES: RefCell<BTreeMap<String, Vec<u8>>> = RefCell::new(BTreeMap::new());
    }

    /// The file calls of the SDK on a file system in memory, with all files in
    /// `/tmp`.
    pub(super) mod files {
        use super::*;

        pub fn path_is_directory(path: &str) -> bool {
            path == "/tmp"
        }

        pub fn file_exists(path: &str) -> bool {
            FILES.with(|files| files.borrow().contains_key(path))
        }

        pub fn list_directory(_path: &str, output: &mut [u8]) -> Option<usize> {
            FILES.with(|files| {
                let mut length = 0;
                for path in files.borrow().keys() {
                    let line = std::format!("{}\n", browser::split(path).1);
                    output[length..length + line.len()].copy_from_slice(line.as_bytes());
                    length += line.len();
                }
                Some(length)
            })
        }

        pub fn read_file_range(path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
            FILES.with(|files| {
                let files = files.borrow();
                let data = files.get(path)?.get(offset as usize..)?;
                let length = data.len().min(output.len());
                output[..length].copy_from_slice(&data[..length]);
                Some(length)
            })
        }

        pub fn write_file(path: &str, data: &[u8]) -> bool {
            FILES.with(|files| files.borrow_mut().insert(path.into(), data.to_vec()));
            true
        }
    }

    // The desktop's 384x480 minimum window and a maximized one at 1280x800.
    const MINIMUM: (i32, i32) = (368, 426);
    const MAXIMIZED: (i32, i32) = (1264, 690);

    fn app((width, height): (i32, i32), text: &str) -> App {
        let layout = std::alloc::Layout::from_size_align(STORAGE_BYTES, 16).unwrap();
        // Never freed: dropping mapped storage is a MantOS system call.
        let mut storage = unsafe { Storage::at(std::alloc::alloc_zeroed(layout) as usize) };
        storage.base = 0;
        let mut app = App::with_storage(storage);
        assert!(app.storage.parts().document.insert(text));
        assert!(app.storage.parts().document.set_cursor(0));
        resize(&mut app, (width, height));
        app
    }

    fn resize(app: &mut App, (width, height): (i32, i32)) {
        app.handle(Input::Resize { width: width as u16, height: height as u16 });
    }

    fn click(app: &mut App, area: Rect) {
        let (x, y) = ((area.x + area.width / 2) as i16, (area.y + area.height / 2) as i16);
        app.handle(Input::Mouse { x, y, buttons: 1 });
        app.handle(Input::Mouse { x, y, buttons: 0 });
    }

    fn tap(app: &mut App, button: Button) {
        let index = BUTTONS.iter().position(|&(other, _)| other == button).unwrap();
        click(app, App::button_rect(index, app.width));
    }

    // Only keys which need no keyboard layout from the kernel.
    fn press(app: &mut App, scancodes: &[u8]) {
        for &scancode in scancodes {
            app.handle(Input::Key(scancode));
        }
    }
    const ENTER: &[u8] = &[0x1c];
    const TAB: &[u8] = &[0x0f];
    const F5: &[u8] = &[0x3f];
    const DOWN: &[u8] = &[0xe0, 0x50];
    const END: &[u8] = &[0xe0, 0x4f];
    const PAGE_DOWN: &[u8] = &[0xe0, 0x51];

    fn long_text() -> String {
        (0..300)
            .map(|line| std::format!("## Line {line} {}\n", "word ".repeat(line % 60)))
            .collect()
    }

    /// Draws a frame and returns its text, row by row in drawing order.
    fn drawn_text(app: &mut App) -> String {
        assert!(app.draw());
        let mut text = String::new();
        let mut at = (0, 0);
        for command in app.storage.parts().canvas.commands() {
            if command.kind == DrawCommand::GLYPH {
                if (command.x, command.y) != at {
                    text.push('\n');
                }
                text.push(command.width as u8 as char);
                at = (command.x + 8, command.y);
            }
        }
        text
    }

    #[test]
    fn toolbar_buttons_fit_and_hit_their_drawn_areas() {
        for width in MINIMUM.0..=u16::MAX as i32 {
            let header = Rect::new(0, 0, width, App::header_height(width));
            let title = App::title_area(width);
            assert!(header.encloses(title) && title.width >= 20 * 8, "{width}: {title:?}");
            let mut canvas = Canvas::new();
            for (index, (button, label)) in BUTTONS.iter().enumerate() {
                let area = App::button_rect(index, width);
                assert!(header.encloses(area), "{width}: {area:?}");
                assert_eq!(area.height, BUTTON_HEIGHT);
                assert!(!area.intersects(title));
                for other in 0..index {
                    assert!(!area.intersects(App::button_rect(other, width)));
                }
                assert_eq!(App::button_at(width, area.x, area.y), Some(*button));
                assert_eq!(
                    App::button_at(width, area.right() - 1, area.bottom() - 1),
                    Some(*button)
                );
                paint_button(&mut canvas, area, label, Look::Selected);
                let glyphs = canvas.commands().iter()
                    .filter(|command| command.kind == DrawCommand::GLYPH)
                    .collect::<Vec<_>>();
                assert_eq!(glyphs.len(), label.chars().count(), "{width}: {label}");
                assert!(glyphs.iter().all(|command| {
                    command.x >= area.x && command.x + 8 <= area.right()
                }), "{width}: {label}");
                canvas.clear();
            }
        }
    }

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
    fn views_and_resizing_keep_the_editing_position() {
        let text = long_text();
        let mut app = app(MINIMUM, &text);
        for _ in 0..100 {
            press(&mut app, DOWN);
        }
        press(&mut app, END);
        let cursor = app.storage.parts().document.cursor();
        let scroll = (app.scroll_row, app.first_column);
        assert!(scroll.0 > 0 && scroll.1 > 0 && app.cursor_visible());

        press(&mut app, F5);
        press(&mut app, PAGE_DOWN);
        assert_eq!(app.preview_row, 10);
        tap(&mut app, Button::Plain);
        assert_eq!((app.scroll_row, app.first_column), scroll);
        tap(&mut app, Button::Preview);
        assert_eq!(app.preview_row, 10);

        // Also while the preview is shown.
        for size in [MAXIMIZED, (1, 1), MINIMUM, MAXIMIZED] {
            resize(&mut app, size);
        }
        press(&mut app, F5);
        assert!(app.cursor_visible());
        resize(&mut app, MINIMUM);
        assert!(app.cursor_visible());
        app.handle(Input::Focus(false));
        app.handle(Input::Focus(true));
        assert_eq!(app.storage.parts().document.cursor(), cursor);
        assert_eq!(app.storage.parts().document.as_str(), text);
        assert!(!app.modified);
    }

    #[test]
    fn preview_stops_at_its_last_row() {
        let mut app = app(MINIMUM, &"word\n\n".repeat(100));
        press(&mut app, F5);
        press(&mut app, END);
        let rows = app.text_size().1;
        // 100 paragraphs with 99 blank rows between them.
        assert_eq!(app.preview_row, 199 - rows);
        press(&mut app, PAGE_DOWN);
        assert_eq!(app.preview_row, 199 - rows);
        resize(&mut app, (MINIMUM.0, 2000));
        assert_eq!(app.preview_row, 199 - app.text_size().1);

        app.new_document();
        press(&mut app, F5);
        press(&mut app, END);
        press(&mut app, PAGE_DOWN);
        assert_eq!(app.preview_row, 0);
    }

    #[test]
    fn text_runs_continue_across_spaces() {
        let mut canvas = Canvas::new();
        assert!(canvas.text(0, 0, b"a", [1, 1, 1]));
        assert!(canvas.text(8, 0, b" ", [2, 2, 2]));
        assert!(canvas.text(16, 0, b"b", [1, 1, 1]));
        let mut frame = [0u8; 128];
        let length = write_frame(&mut frame, &canvas).unwrap();
        let run = mantos_gui::decode_command(&frame[mantos_gui::FRAME_HEADER_SIZE..]).unwrap();
        assert_eq!((run.kind, run.x, run.width), (mantos_gui::TEXT_COMMAND, 0, 3));
        assert_eq!(length, mantos_gui::FRAME_HEADER_SIZE + mantos_gui::COMMAND_SIZE + 3);
        assert_eq!(&frame[length - 3..length], b"a b");
    }

    #[test]
    fn every_view_stays_inside_the_window_and_its_frame() {
        files::write_file("/tmp/a-very-long-file-name-which-does-not-fit.txt", b"");
        for text in [String::new(), long_text(), "x\ty\t".repeat(400)] {
            for size in [MINIMUM, (799, 500), (800, 500), MAXIMIZED, (2560, 1600)] {
                let mut app = app(size, &text);
                let window = Rect::new(0, 0, size.0, size.1);
                for view in 0..4 {
                    match view {
                        1 => press(&mut app, F5),
                        2 => app.start_dialog(Dialog::Open),
                        3 => {
                            app.start_dialog(Dialog::SaveAs);
                            assert!(app.path_input.insert(&"n".repeat(400)));
                        }
                        _ => {}
                    }
                    assert!(app.draw());
                    let parts = app.storage.parts();
                    for command in parts.canvas.commands() {
                        let (width, height) = match command.kind {
                            DrawCommand::RECT => (command.width, command.height),
                            DrawCommand::GLYPH => (8, 16),
                            _ => continue,
                        };
                        // Tabs may pass the page; the clip cuts them off.
                        if view == 0 && text.contains('\t') && command.kind == DrawCommand::GLYPH {
                            continue;
                        }
                        let area = Rect::new(command.x, command.y, width, height);
                        assert!(window.encloses(area), "{size:?} {view}: {area:?}");
                    }
                    assert!(write_frame(parts.frame, parts.canvas).is_some(), "{size:?} {view}");
                }
            }
        }
    }

    #[test]
    fn dialogs_save_and_open_from_both_views() {
        let mut app = app(MINIMUM, "");
        assert!(drawn_text(&mut app).contains("Editing - new"));
        press(&mut app, TAB);
        let text = drawn_text(&mut app);
        assert!(text.contains("* ") && text.contains("Editing - unsaved"), "{text}");

        tap(&mut app, Button::Preview);
        tap(&mut app, Button::Save);
        let cancel = app.dialog_button(1);
        click(&mut app, cancel);
        assert!(app.dialog.is_none() && app.preview && app.modified);

        tap(&mut app, Button::Save);
        assert_eq!(app.dialog, Some(Dialog::SaveAs));
        assert!(app.path_input.insert("notes"));
        let confirm = app.dialog_button(0);
        click(&mut app, confirm);
        assert!(app.dialog.is_none() && app.preview && !app.modified);
        let text = drawn_text(&mut app);
        assert!(text.contains("/tmp/notes.txt") && text.contains("Preview - saved"), "{text}");

        tap(&mut app, Button::Plain);
        press(&mut app, ENTER);
        assert!(app.modified);
        tap(&mut app, Button::Save);
        assert!(app.dialog.is_none() && !app.modified);

        tap(&mut app, Button::New);
        assert!(app.storage.parts().document.is_empty());
        tap(&mut app, Button::Preview);
        tap(&mut app, Button::Open);
        let list = app.list_area();
        click(&mut app, Rect::new(list.x, list.y, list.width, ROW_HEIGHT));
        assert!(app.dialog.is_none() && !app.preview && !app.modified);
        assert_eq!(app.path.as_str(), "/tmp/notes.txt");
        assert_eq!(app.storage.parts().document.as_str(), "    \n");
    }
}
