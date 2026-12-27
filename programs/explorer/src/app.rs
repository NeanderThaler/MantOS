use mantos_desktop_common::{draw_text, paint_button, shortened, write_frame, Entries, Look, Path};
use mantos_gui::{
    Canvas, Color, Input, InputDecoder, Key, KeyDecoder, ListView, Rect, TextBuffer, Theme,
    LARGE_COMMANDS, LARGE_FRAME_SIZE,
};
use mantos_sdk as sdk;

#[cfg(not(test))]
use mantos_sdk as files;
#[cfg(test)]
use tests::files;

const DEFAULT_WIDTH: i32 = 640;
const DEFAULT_HEIGHT: i32 = 520;
const MARGIN: i32 = 8;
const GAP: i32 = 4;
const BUTTON_HEIGHT: i32 = 32;
const HEADER_HEIGHT: i32 = 72;
const STATUS_HEIGHT: i32 = 24;
const ROW_HEIGHT: i32 = 28;
const LISTING_BYTES: usize = 4096;
const FILE_BYTES: usize = 8192;
const IO_CHUNK: usize = 2048;
const DIVIDER: Color = [0x24, 0x49, 0x3a];

const CANVAS_BYTES: usize = core::mem::size_of::<Canvas<LARGE_COMMANDS>>();
const FRAME_BYTES: usize = LARGE_FRAME_SIZE;
const ENTRIES_BYTES: usize = core::mem::size_of::<Entries>();
const STORAGE_BYTES: usize =
    CANVAS_BYTES + FRAME_BYTES + LISTING_BYTES + FILE_BYTES * 2 + ENTRIES_BYTES;

struct Storage {
    base: usize,
    canvas: *mut Canvas<LARGE_COMMANDS>,
    frame: *mut u8,
    listing: *mut u8,
    file: *mut u8,
    next_file: *mut u8,
    entries: *mut Entries,
}

struct StorageParts<'a> {
    canvas: &'a mut Canvas<LARGE_COMMANDS>,
    frame: &'a mut [u8],
    listing: &'a mut [u8],
    file: &'a mut [u8],
    next_file: &'a mut [u8],
    entries: &'a mut Entries,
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
    /// `base` must be valid for writes of `STORAGE_BYTES` and aligned for a Canvas.
    unsafe fn at(base: usize) -> Self {
        let entries = base as *mut Entries;
        let canvas = (base + ENTRIES_BYTES) as *mut Canvas<LARGE_COMMANDS>;
        let frame = (base + ENTRIES_BYTES + CANVAS_BYTES) as *mut u8;
        let listing = frame.add(FRAME_BYTES);
        let file = listing.add(LISTING_BYTES);
        let next_file = file.add(FILE_BYTES);
        unsafe {
            Canvas::init_in_place(canvas);
            core::ptr::write_bytes(entries, 0, 1);
        }
        Self {
            base,
            canvas,
            frame,
            listing,
            file,
            next_file,
            entries,
        }
    }

    fn parts(&mut self) -> StorageParts<'_> {
        unsafe {
            StorageParts {
                canvas: &mut *self.canvas,
                frame: core::slice::from_raw_parts_mut(self.frame, FRAME_BYTES),
                listing: core::slice::from_raw_parts_mut(self.listing, LISTING_BYTES),
                file: core::slice::from_raw_parts_mut(self.file, FILE_BYTES),
                next_file: core::slice::from_raw_parts_mut(self.next_file, FILE_BYTES),
                entries: &mut *self.entries,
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
enum View {
    Folder,
    File,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MouseTarget {
    Up,
    Root,
    Open,
    Entry(usize),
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
    focused: bool,
    dirty: bool,
    folder: Path,
    current_file: Path,
    view: View,
    list: ListView,
    file_len: usize,
    file_offset: usize,
    file_truncated: bool,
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
            focused: true,
            dirty: true,
            folder: Path::with_capacity(),
            current_file: Path::with_capacity(),
            view: View::Folder,
            list: ListView::new(ROW_HEIGHT),
            file_len: 0,
            file_offset: 0,
            file_truncated: false,
            message: TextBuffer::with_capacity(),
        };
        let initial = if files::path_is_directory("/tmp") {
            "/tmp/"
        } else {
            "/"
        };
        let mut folder = Path::with_capacity();
        let _ = folder.insert(initial);
        app.show_folder(folder);
        app
    }

    fn message(&mut self, text: &str) {
        self.message.clear();
        let _ = self.message.insert(text);
    }

    fn list_area(&self) -> Rect {
        Rect::new(
            MARGIN,
            HEADER_HEIGHT,
            (self.width - 2 * MARGIN).max(0),
            (self.height - STATUS_HEIGHT - HEADER_HEIGHT - GAP).max(ROW_HEIGHT),
        )
    }

    fn list_rows(&self) -> usize {
        (self.list_area().height / ROW_HEIGHT).max(1) as usize
    }

    fn up_button(&self) -> Rect {
        Rect::new(MARGIN, 36, 64, BUTTON_HEIGHT)
    }

    fn root_button(&self) -> Rect {
        Rect::new(MARGIN + 72, 36, 64, BUTTON_HEIGHT)
    }

    fn open_button(&self) -> Rect {
        Rect::new(self.width - MARGIN - 80, 36, 80, BUTTON_HEIGHT)
    }

    fn button_at(&self, x: i16, y: i16) -> Option<MouseTarget> {
        let (x, y) = (i32::from(x), i32::from(y));
        if self.up_button().contains(x, y) {
            Some(MouseTarget::Up)
        } else if self.root_button().contains(x, y) {
            Some(MouseTarget::Root)
        } else if self.open_button().contains(x, y) {
            Some(MouseTarget::Open)
        } else {
            None
        }
    }

    fn entry_at(&self, x: i16, y: i16) -> Option<MouseTarget> {
        if self.view != View::Folder {
            return None;
        }
        let area = self.list_area();
        if !area.contains(i32::from(x), i32::from(y)) {
            return None;
        }
        let row = ((i32::from(y) - area.y) / ROW_HEIGHT).max(0) as usize;
        if row >= self.list_rows() {
            return None;
        }
        let index = self.list.offset() + row;
        (index < unsafe { &*self.storage.entries }.len()).then_some(MouseTarget::Entry(index))
    }

    fn target_at(&self, x: i16, y: i16) -> Option<MouseTarget> {
        self.button_at(x, y).or_else(|| self.entry_at(x, y))
    }

    fn select(&mut self, index: usize) {
        let len = self.storage.parts().entries.len();
        if index >= len {
            return;
        }
        let delta = index as i32 - self.list.selected() as i32;
        self.list.move_selection(delta, len);
        self.list.ensure_visible(len, self.list_rows());
    }

    fn show_folder(&mut self, folder: Path) {
        self.folder = folder;
        self.current_file.clear();
        self.view = View::Folder;
        self.file_len = 0;
        self.file_offset = 0;
        self.file_truncated = false;
        self.list = ListView::new(ROW_HEIGHT);
        self.pressed = None;
        self.storage.parts().entries.clear();
        let path = self.folder.as_str();
        let path = path
            .strip_suffix('/')
            .filter(|path| !path.is_empty())
            .unwrap_or(path);
        let parts = self.storage.parts();
        let mut invalid = false;
        let ok = files::folder_entries(path, parts.listing, |name, folder, size, _time| {
            let Ok(name) = core::str::from_utf8(name) else {
                invalid = true;
                return;
            };
            if !parts.entries.push(name, folder, size) && !parts.entries.truncated {
                invalid = true;
            }
        });
        parts.entries.sort();
        if !ok {
            parts.entries.clear();
            self.message("Could not list this folder");
        } else if invalid {
            self.message("Some names could not be shown");
        } else if parts.entries.truncated {
            self.message("Folder is too large; showing the first entries");
        } else {
            self.message("Enter opens a folder or file");
        }
        self.dirty = true;
    }

    fn reopen_folder(&mut self) {
        let mut folder = Path::with_capacity();
        if folder.insert(self.folder.as_str()) {
            self.show_folder(folder);
        }
    }

    fn root(&mut self) {
        let mut folder = Path::with_capacity();
        if folder.insert("/") {
            self.show_folder(folder);
        }
    }

    fn up(&mut self) {
        let mut folder = Path::with_capacity();
        let parent = mantos_desktop_common::parent(self.folder.as_str());
        if folder.insert(parent) {
            self.show_folder(folder);
        }
    }

    fn open_selected(&mut self) {
        let index = self.list.selected();
        let (name, is_folder) = {
            let parts = self.storage.parts();
            let Some(entry) = parts.entries.get(index) else {
                return;
            };
            let mut name = Path::with_capacity();
            if !name.insert(entry.name()) {
                self.message("File name is too long");
                return;
            }
            (name, entry.folder)
        };
        let mut path = Path::with_capacity();
        if !path.insert(self.folder.as_str()) || !path.insert(name.as_str()) {
            self.message("Path is too long");
            return;
        }
        if is_folder {
            if !path.insert("/") {
                self.message("Path is too long");
                return;
            }
            self.show_folder(path);
        } else {
            self.open_file(path);
        }
    }

    fn open_file(&mut self, path: Path) {
        let (length, truncated) = {
            let Some(status) = files::file_status(path.as_str()) else {
                self.message("Could not read file");
                return;
            };
            let parts = self.storage.parts();
            let Some(length) = files::read_file_range(path.as_str(), 0, parts.next_file) else {
                self.message("Could not read file");
                return;
            };
            (length, status.size > FILE_BYTES as u64)
        };
        let preview_length = {
            let parts = self.storage.parts();
            let preview = &parts.next_file[..length];
            match core::str::from_utf8(preview) {
                Ok(_) => length,
                Err(error) if truncated && error.error_len().is_none() => error.valid_up_to(),
                Err(_) => {
                    self.message("File is not UTF-8 in the preview");
                    return;
                }
            }
        };
        let parts = self.storage.parts();
        let file = parts.file;
        let next_file = parts.next_file;
        file[..preview_length].copy_from_slice(&next_file[..preview_length]);
        self.current_file = path;
        self.view = View::File;
        self.file_len = preview_length;
        self.file_offset = 0;
        self.file_truncated = truncated;
        self.message(if self.file_truncated {
            "Read only; first 8192 bytes"
        } else {
            "Read only preview"
        });
        self.dirty = true;
    }

    fn activate(&mut self, target: MouseTarget) {
        match target {
            MouseTarget::Up => self.up(),
            MouseTarget::Root => self.root(),
            MouseTarget::Open if self.view == View::File => self.reopen_folder(),
            MouseTarget::Open => self.open_selected(),
            MouseTarget::Entry(index) => {
                self.select(index);
                self.open_selected();
            }
        }
    }

    fn mouse(&mut self, x: i16, y: i16, buttons: u8) {
        let left = buttons & 1 != 0;
        if left && !self.left {
            self.pressed = self.target_at(x, y);
            if let Some(MouseTarget::Entry(index)) = self.pressed {
                self.select(index);
            }
        } else if !left && self.left {
            if let Some(target) = self.pressed.take() {
                if self.target_at(x, y) == Some(target) {
                    self.activate(target);
                }
            }
        }
        self.mouse_x = x;
        self.mouse_y = y;
        self.left = left;
        self.dirty = true;
    }

    fn key(&mut self, scancode: u8) {
        let Some(event) = self.keys.push(scancode) else {
            return;
        };
        if !event.pressed {
            return;
        }
        if event.alt || event.control {
            self.dirty = true;
            return;
        }
        match self.view {
            View::Folder => {
                let len = self.storage.parts().entries.len();
                match event.key {
                    Key::Up => self.list.move_selection(-1, len),
                    Key::Down => self.list.move_selection(1, len),
                    Key::PageUp => self.list.move_selection(-(self.list_rows() as i32), len),
                    Key::PageDown => self.list.move_selection(self.list_rows() as i32, len),
                    Key::Home => self.list.move_selection(-(len as i32), len),
                    Key::End => self.list.move_selection(len as i32, len),
                    Key::Enter => self.open_selected(),
                    Key::Backspace | Key::Left => self.up(),
                    Key::Escape => self.reopen_folder(),
                    _ => {}
                }
                self.list.ensure_visible(len, self.list_rows());
            }
            View::File => {
                let rows = (self.list_area().height / 16).max(1) as usize;
                let count = self.file_text().lines().count();
                match event.key {
                    Key::Up => self.file_offset = self.file_offset.saturating_sub(1),
                    Key::Down => self.file_offset = self.file_offset.saturating_add(1),
                    Key::PageUp => self.file_offset = self.file_offset.saturating_sub(rows),
                    Key::PageDown => self.file_offset = self.file_offset.saturating_add(rows),
                    Key::Home => self.file_offset = 0,
                    Key::End => self.file_offset = count.saturating_sub(rows),
                    Key::Backspace | Key::Left | Key::Escape | Key::Enter => self.reopen_folder(),
                    _ => {}
                }
                self.file_offset = self.file_offset.min(count.saturating_sub(rows));
            }
        }
        self.dirty = true;
    }

    fn file_text(&self) -> &str {
        // The mapped file storage remains valid until the next file is opened.
        unsafe {
            core::str::from_utf8(core::slice::from_raw_parts(
                self.storage.file,
                self.file_len,
            ))
            .unwrap_or("")
        }
    }

    fn handle(&mut self, input: Input) {
        match input {
            Input::Mouse { x, y, buttons } => self.mouse(x, y, buttons),
            Input::Key(scancode) => self.key(scancode),
            Input::Resize { width, height } => {
                self.width = i32::from(width).max(1);
                self.height = i32::from(height).max(1);
                let len = self.storage.parts().entries.len();
                self.list.ensure_visible(len, self.list_rows());
                if self.view == View::File {
                    let rows = (self.list_area().height / 16).max(1) as usize;
                    let count = self.file_text().lines().count();
                    self.file_offset = self.file_offset.min(count.saturating_sub(rows));
                }
                self.dirty = true;
            }
            Input::Focus(focused) => {
                self.focused = focused;
                if !focused {
                    self.left = false;
                    self.pressed = None;
                }
                self.dirty = true;
            }
            Input::Wheel(steps) => {
                match self.view {
                    View::Folder => {
                        let len = self.storage.parts().entries.len();
                        self.list
                            .scroll(steps.saturating_neg(), len, self.list_rows());
                    }
                    View::File => {
                        let rows = (self.list_area().height / 16).max(1) as usize;
                        let count = self.file_text().lines().count();
                        self.file_offset = if steps > 0 {
                            self.file_offset.saturating_sub(steps as usize)
                        } else {
                            self.file_offset
                                .saturating_add((-i32::from(steps)) as usize)
                        };
                        self.file_offset = self.file_offset.min(count.saturating_sub(rows));
                    }
                }
                self.dirty = true;
            }
        }
    }

    fn draw_header(&mut self) {
        let theme = Theme::NIGHTFALL;
        let path = if self.view == View::File {
            self.current_file.as_str()
        } else {
            self.folder.as_str()
        };
        let shown = mantos_desktop_common::shorten_path(
            path,
            ((self.width - 2 * MARGIN) / 8).max(0) as usize,
        );
        let (up, root, open) = (self.up_button(), self.root_button(), self.open_button());
        let parts = self.storage.parts();
        let canvas = parts.canvas;
        canvas.rect(0, HEADER_HEIGHT - 1, self.width, 1, DIVIDER);
        draw_text(
            canvas,
            MARGIN,
            8,
            self.width - MARGIN,
            shown.as_str(),
            theme.text,
        );
        paint_button(canvas, up, "Up", Look::Action);
        paint_button(canvas, root, "Root", Look::Action);
        paint_button(
            canvas,
            open,
            if self.view == View::File {
                "Back"
            } else {
                "Open"
            },
            Look::Action,
        );
    }

    fn draw_folder(&mut self) {
        let theme = Theme::NIGHTFALL;
        let area = self.list_area();
        let (offset, selected, rows) = (self.list.offset(), self.list.selected(), self.list_rows());
        let parts = self.storage.parts();
        let canvas = parts.canvas;
        canvas.rect(area.x, area.y, area.width, area.height, theme.background);
        let columns = ((area.width - 2 * MARGIN) / 8).max(1) as usize;
        for (row, entry) in parts.entries.iter().skip(offset).take(rows).enumerate() {
            let index = offset + row;
            let y = area.y + row as i32 * ROW_HEIGHT;
            if index == selected {
                canvas.rect(area.x, y, area.width, ROW_HEIGHT, theme.selection);
            }
            let name = shortened(
                entry.name(),
                columns.saturating_sub(usize::from(entry.folder)),
            );
            let color = if entry.folder {
                theme.accent
            } else {
                theme.text
            };
            draw_text(
                canvas,
                area.x + MARGIN,
                y + 6,
                area.right() - MARGIN,
                name,
                color,
            );
            if entry.folder {
                let x = area.x + MARGIN + 8 * name.chars().count() as i32;
                draw_text(canvas, x, y + 6, area.right() - MARGIN, "/", color);
            }
            canvas.rect(area.x, y + ROW_HEIGHT - 1, area.width, 1, DIVIDER);
        }
    }

    fn draw_file(&mut self) {
        let theme = Theme::NIGHTFALL;
        let area = self.list_area();
        let rows = (area.height / 16).max(1) as usize;
        let offset = self.file_offset;
        let columns = ((area.width - 2 * MARGIN) / 8).max(1) as usize;
        let parts = self.storage.parts();
        let text = core::str::from_utf8(&parts.file[..self.file_len]).unwrap_or("");
        let canvas = parts.canvas;
        canvas.rect(area.x, area.y, area.width, area.height, theme.background);
        canvas.clip(area);
        for (row, line) in text.lines().skip(offset).take(rows).enumerate() {
            let line = shortened(line, columns);
            draw_text(
                canvas,
                area.x + MARGIN,
                area.y + row as i32 * 16,
                area.right() - MARGIN,
                line,
                theme.text,
            );
        }
        canvas.clip(Rect::new(0, 0, self.width, self.height));
    }

    fn draw_status(&mut self) {
        let theme = Theme::NIGHTFALL;
        let top = self.height - STATUS_HEIGHT;
        let parts = self.storage.parts();
        let canvas = parts.canvas;
        canvas.rect(0, top, self.width, 1, DIVIDER);
        let state = match self.view {
            View::Folder => "Folder",
            View::File if self.file_truncated => "Preview truncated",
            View::File => "Read only",
        };
        draw_text(
            canvas,
            MARGIN,
            top + 4,
            self.width / 2,
            self.message.as_str(),
            theme.muted,
        );
        draw_text(
            canvas,
            self.width / 2,
            top + 4,
            self.width - MARGIN,
            state,
            theme.text,
        );
    }

    fn draw(&mut self) -> bool {
        {
            let canvas = self.storage.parts().canvas;
            canvas.clear();
            canvas.rect(0, 0, self.width, self.height, Theme::NIGHTFALL.background);
        }
        self.draw_header();
        if self.view == View::Folder {
            self.draw_folder();
        } else {
            self.draw_file();
        }
        self.draw_status();
        !self.storage.parts().canvas.overflow()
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
    use std::string::{String, ToString};
    use std::vec;
    use std::vec::Vec;

    use mantos_sdk::DrawCommand;

    use super::*;

    std::thread_local! {
        static FILES: RefCell<BTreeMap<String, Vec<u8>>> = RefCell::new(BTreeMap::new());
        static ENTRIES: RefCell<BTreeMap<String, (bool, u64)>> = RefCell::new(BTreeMap::new());
    }

    pub(super) mod files {
        use super::*;

        pub fn path_is_directory(path: &str) -> bool {
            let path = std::format!("{}/", path.trim_end_matches('/'));
            path == "/"
                || ENTRIES.with(|entries| entries.borrow().get(&path).is_some_and(|entry| entry.0))
        }

        pub fn folder_entries(
            path: &str,
            _output: &mut [u8],
            mut visit: impl FnMut(&[u8], bool, u64, u64),
        ) -> bool {
            let folder = std::format!("{}/", path.trim_end_matches('/'));
            ENTRIES.with(|entries| {
                for (path, (is_folder, size)) in entries.borrow().iter() {
                    let path = path.trim_end_matches('/');
                    let (parent, name) = mantos_desktop_common::split(path);
                    if parent != folder {
                        continue;
                    }
                    let name = name.trim_end_matches('/');
                    visit(name.as_bytes(), *is_folder, *size, 0u64);
                }
            });
            true
        }

        pub fn file_status(path: &str) -> Option<mantos_sdk::FileStatus> {
            FILES.with(|files| {
                files.borrow().get(path).map(|data| mantos_sdk::FileStatus {
                    size: data.len() as u64,
                    kind: 0,
                    time: 0,
                })
            })
        }

        pub fn read_file_range(path: &str, offset: u64, output: &mut [u8]) -> Option<usize> {
            FILES.with(|files| {
                let files = files.borrow();
                let data = files.get(path)?;
                let start = offset as usize;
                if start > data.len() {
                    return None;
                }
                let count = (data.len() - start).min(output.len());
                output[..count].copy_from_slice(&data[start..start + count]);
                Some(count)
            })
        }
    }

    fn reset_files() {
        FILES.with(|files| {
            files.borrow_mut().clear();
            files
                .borrow_mut()
                .insert("/tmp/a.txt".into(), b"first line\nsecond line\n".to_vec());
            files
                .borrow_mut()
                .insert("/tmp/bin/inside.txt".into(), b"inside".to_vec());
        });
        ENTRIES.with(|entries| {
            entries.borrow_mut().clear();
            for (path, folder) in [
                ("/tmp/", true),
                ("/tmp/bin/", true),
                ("/tmp/a.txt", false),
                ("/tmp/z.txt", false),
            ] {
                entries.borrow_mut().insert(path.into(), (folder, 0));
            }
        });
    }

    fn app((width, height): (i32, i32)) -> App {
        reset_files();
        let layout = std::alloc::Layout::from_size_align(STORAGE_BYTES, 16).unwrap();
        let mut storage = unsafe { Storage::at(std::alloc::alloc_zeroed(layout) as usize) };
        storage.base = 0;
        let mut app = App::with_storage(storage);
        app.handle(Input::Resize {
            width: width as u16,
            height: height as u16,
        });
        app
    }

    fn press(app: &mut App, scancodes: &[u8]) {
        for &scancode in scancodes {
            app.handle(Input::Key(scancode));
        }
    }

    const ENTER: &[u8] = &[0x1c];
    const BACKSPACE: &[u8] = &[0x0e];
    const DOWN: &[u8] = &[0xe0, 0x50];
    const UP: &[u8] = &[0xe0, 0x48];

    fn click(app: &mut App, area: Rect) {
        let x = (area.x + area.width / 2) as i16;
        let y = (area.y + area.height / 2) as i16;
        app.handle(Input::Mouse { x, y, buttons: 1 });
        app.handle(Input::Mouse { x, y, buttons: 0 });
    }

    #[test]
    fn keyboard_navigates_sorted_folders_and_files() {
        let mut app = app((640, 520));
        assert_eq!(app.folder.as_str(), "/tmp/");
        assert_eq!(app.storage.parts().entries.get(0).unwrap().name(), "bin");
        press(&mut app, ENTER);
        assert_eq!(app.folder.as_str(), "/tmp/bin/");
        press(&mut app, BACKSPACE);
        assert_eq!(app.folder.as_str(), "/tmp/");
        press(&mut app, DOWN);
        press(&mut app, ENTER);
        assert_eq!(app.view, View::File);
        assert_eq!(app.current_file.as_str(), "/tmp/a.txt");
        assert_eq!(app.file_text(), "first line\nsecond line\n");
        press(&mut app, BACKSPACE);
        assert_eq!(app.view, View::Folder);
        assert_eq!(app.folder.as_str(), "/tmp/");
    }

    #[test]
    fn preview_marks_files_beyond_its_limit() {
        let mut app = app((640, 520));
        FILES.with(|files| {
            files
                .borrow_mut()
                .insert("/tmp/large.txt".into(), std::vec![b'x'; FILE_BYTES + 1]);
        });
        let mut path = Path::with_capacity();
        assert!(path.insert("/tmp/large.txt"));
        app.open_file(path);
        assert_eq!(app.view, View::File);
        assert_eq!(app.file_len, FILE_BYTES);
        assert!(app.file_truncated);
    }

    #[test]
    fn truncated_preview_drops_only_an_incomplete_utf8_character() {
        let mut app = app((640, 520));
        let mut data = std::vec![b'x'; FILE_BYTES - 1];
        data.extend_from_slice("€".as_bytes());
        FILES.with(|files| {
            files.borrow_mut().insert("/tmp/utf8.txt".into(), data);
        });
        let mut path = Path::with_capacity();
        assert!(path.insert("/tmp/utf8.txt"));
        app.open_file(path);
        assert_eq!(app.view, View::File);
        assert_eq!(app.file_len, FILE_BYTES - 1);
        assert!(app.file_truncated);
        assert!(core::str::from_utf8(app.file_text().as_bytes()).is_ok());
    }

    #[test]
    fn failed_open_preserves_the_current_preview() {
        let mut app = app((640, 520));
        let mut valid = Path::with_capacity();
        assert!(valid.insert("/tmp/a.txt"));
        app.open_file(valid);
        let previous = app.file_text().to_string();
        let mut invalid = Path::with_capacity();
        assert!(invalid.insert("/tmp/invalid.txt"));
        FILES.with(|files| {
            files
                .borrow_mut()
                .insert("/tmp/invalid.txt".into(), vec![0xff]);
        });
        app.open_file(invalid);
        assert_eq!(app.view, View::File);
        assert_eq!(app.current_file.as_str(), "/tmp/a.txt");
        assert_eq!(app.file_text(), previous);
    }

    #[test]
    fn mouse_selects_and_opens_and_root_button_works() {
        let mut app = app((640, 520));
        let area = app.list_area();
        click(&mut app, Rect::new(area.x, area.y, area.width, ROW_HEIGHT));
        assert_eq!(app.folder.as_str(), "/tmp/bin/");
        let root = app.root_button();
        click(&mut app, root);
        assert_eq!(app.folder.as_str(), "/");
        let up = app.up_button();
        click(&mut app, up);
        assert_eq!(app.folder.as_str(), "/");
    }

    #[test]
    fn preview_scroll_is_bounded_and_resize_keeps_drawing_valid() {
        let mut app = app((368, 426));
        FILES.with(|files| {
            files
                .borrow_mut()
                .insert("/tmp/lines.txt".into(), "line\n".repeat(100).into_bytes());
        });
        let mut path = Path::with_capacity();
        assert!(path.insert("/tmp/lines.txt"));
        app.open_file(path);
        assert_eq!(app.view, View::File);
        let rows = (app.list_area().height / 16).max(1) as usize;
        press(&mut app, DOWN);
        assert_eq!(app.file_offset, 1);
        press(&mut app, UP);
        assert_eq!(app.file_offset, 0);
        press(&mut app, DOWN);
        for _ in 0..200 {
            press(&mut app, DOWN);
        }
        assert_eq!(app.file_offset, 100usize.saturating_sub(rows));
        assert!(app.draw());
        for command in app.storage.parts().canvas.commands() {
            if command.kind == DrawCommand::GLYPH {
                assert!(command.x >= 0 && command.y >= 0);
            }
        }
        app.handle(Input::Resize {
            width: 1264,
            height: 690,
        });
        let rows = (app.list_area().height / 16).max(1) as usize;
        assert_eq!(app.file_offset, 100usize.saturating_sub(rows));
        assert!(app.draw());
    }
}
