use crate::path;
use crate::{
    file_output, sys_clear_screen, sys_file_exists, sys_path_is_directory, sys_read_char,
    sys_read_file, sys_set_cursor, sys_translate, sys_write_error_str, sys_write_file, sys_write_vga,
};

/// The console may be larger, but the editor does not use more than this.
const MAX_COLUMNS: usize = 320;
const ROW_CAPACITY: usize = MAX_COLUMNS * 4;
const MAX_NEWLINES: usize = 65536;

/// The size of the console. The first row is the title and the last the help.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Screen {
    columns: usize,
    rows: usize,
}

impl Screen {
    fn new((columns, rows): (usize, usize)) -> Self {
        Self {
            columns: columns.clamp(20, MAX_COLUMNS),
            rows: rows.max(4),
        }
    }

    fn current() -> Self {
        Self::new(mantos_sdk::console_size())
    }

    fn text_rows(self) -> usize {
        self.rows - 2
    }
}

struct RowBuffer {
    bytes: [u8; ROW_CAPACITY],
    length: usize,
    columns: usize,
    limit: usize,
}

impl RowBuffer {
    fn new(limit: usize) -> Self {
        Self {
            bytes: [0; ROW_CAPACITY],
            length: 0,
            columns: 0,
            limit,
        }
    }

    fn push_char(&mut self, character: char) {
        if self.columns >= self.limit {
            return;
        }
        let mut encoded = [0u8; 4];
        let bytes = character.encode_utf8(&mut encoded).as_bytes();
        self.bytes[self.length..self.length + bytes.len()].copy_from_slice(bytes);
        self.length += bytes.len();
        self.columns += 1;
    }

    fn push_str(&mut self, text: &str) {
        for character in text.chars() {
            self.push_char(character);
        }
    }

    fn push_display_char(&mut self, character: char) {
        if character == '\t' {
            self.push_char(' ');
        } else if character.is_control() {
            self.push_char('?');
        } else {
            self.push_char(character);
        }
    }

    fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.length]
    }
}

struct Document<'a> {
    buffer: &'a mut [u8],
    length: usize,
    cursor: usize,
    top_line: usize,
    horizontal: usize,
    preferred_column: Option<usize>,
    path: [u8; path::PATH_CAPACITY],
    path_length: usize,
    dirty: bool,
    crlf: [u8; MAX_NEWLINES],
    crlf_len: usize,
    screen: Screen,
}

impl<'a> Document<'a> {
    fn new(buffer: &'a mut [u8]) -> Self {
        Self {
            buffer,
            length: 0,
            cursor: 0,
            top_line: 0,
            horizontal: 0,
            preferred_column: None,
            path: [0; path::PATH_CAPACITY],
            path_length: 0,
            dirty: false,
            crlf: [0; MAX_NEWLINES],
            crlf_len: 0,
            screen: Screen::new((80, 25)),
        }
    }

    fn path(&self) -> &[u8] {
        &self.path[..self.path_length]
    }

    fn set_path(&mut self, path: &[u8], length: usize) {
        self.path[..length].copy_from_slice(&path[..length]);
        self.path[length] = 0;
        self.path_length = length;
    }

    fn line_info(&self) -> (usize, usize, usize, usize) {
        let line_start = self.buffer[..self.cursor]
            .iter()
            .rposition(|byte| *byte == b'\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        let line = self.buffer[..self.cursor]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count();
        let line_end = line_end(self.buffer, self.length, line_start);
        let column = character_count(&self.buffer[line_start..self.cursor]);
        (line, line_start, line_end, column)
    }

    fn ensure_visible(&mut self) {
        let (line, _, _, column) = self.line_info();
        if line < self.top_line {
            self.top_line = line;
        } else if line >= self.top_line + self.screen.text_rows() {
            self.top_line = line + 1 - self.screen.text_rows();
        }
        if column < self.horizontal {
            self.horizontal = column;
        } else if column >= self.horizontal + self.screen.columns {
            self.horizontal = column + 1 - self.screen.columns;
        }
    }

    fn move_left(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let (_, line_start, _, _) = self.line_info();
        if self.cursor == line_start {
            self.cursor -= 1;
        } else {
            self.cursor = previous_character_start(&self.buffer[..self.length], self.cursor);
        }
        self.preferred_column = None;
        self.ensure_visible();
    }

    fn move_right(&mut self) {
        if self.cursor >= self.length {
            return;
        }
        let (_, _, line_end, _) = self.line_info();
        if self.cursor < line_end {
            self.cursor = next_character_end(&self.buffer[..self.length], self.cursor);
        } else {
            self.cursor += 1;
        }
        self.preferred_column = None;
        self.ensure_visible();
    }

    fn move_home(&mut self) {
        let (_, line_start, _, _) = self.line_info();
        self.cursor = line_start;
        self.preferred_column = None;
        self.ensure_visible();
    }

    fn move_end(&mut self) {
        let (_, _, line_end, _) = self.line_info();
        self.cursor = line_end;
        self.preferred_column = None;
        self.ensure_visible();
    }

    fn move_vertical(&mut self, delta: isize) {
        let (line, _, _, column) = self.line_info();
        let preferred = self.preferred_column.unwrap_or(column);
        let amount = if delta < 0 { (-delta) as usize } else { delta as usize };
        let target = if delta < 0 {
            line.saturating_sub(amount)
        } else {
            line.saturating_add(amount)
                .min(line_count(self.buffer, self.length) - 1)
        };
        let start = line_start_at(self.buffer, self.length, target);
        let end = line_end(self.buffer, self.length, start);
        self.cursor = offset_at_column(self.buffer, start, end, preferred);
        self.preferred_column = Some(preferred);
        self.ensure_visible();
    }

    fn insert_bytes(&mut self, bytes: &[u8]) -> bool {
        if self.length + bytes.len() > self.buffer.len() {
            return false;
        }
        let newline_index = self.buffer[..self.cursor]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count();
        let inserted_newlines = bytes.iter().filter(|byte| **byte == b'\n').count();
        let newline_style = if newline_index == 0 {
            self.crlf.first().copied().unwrap_or(0)
        } else {
            self.crlf[newline_index - 1]
        };
        self.buffer
            .copy_within(self.cursor..self.length, self.cursor + bytes.len());
        self.buffer[self.cursor..self.cursor + bytes.len()].copy_from_slice(bytes);
        self.length += bytes.len();
        self.cursor += bytes.len();
        if inserted_newlines != 0 {
            for index in (newline_index..self.crlf_len).rev() {
                self.crlf[index + inserted_newlines] = self.crlf[index];
            }
            for index in 0..inserted_newlines {
                self.crlf[newline_index + index] = newline_style;
            }
            self.crlf_len += inserted_newlines;
        }
        self.dirty = true;
        self.preferred_column = None;
        self.ensure_visible();
        true
    }

    fn insert_character(&mut self, character: char) -> bool {
        let mut encoded = [0u8; 4];
        let bytes = character.encode_utf8(&mut encoded).as_bytes();
        self.insert_bytes(bytes)
    }

    fn insert_newline(&mut self) -> bool {
        self.insert_bytes(b"\n")
    }

    fn insert_tab(&mut self) -> bool {
        self.insert_bytes(b"    ")
    }

    fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let start = previous_character_start(&self.buffer[..self.length], self.cursor);
        let removed = self.cursor - start;
        let newline_index = self.buffer[..start]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count();
        let removed_newlines = self.buffer[start..self.cursor]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count();
        self.buffer
            .copy_within(self.cursor..self.length, start);
        self.length -= removed;
        self.cursor = start;
        for index in newline_index..self.crlf_len - removed_newlines {
            self.crlf[index] = self.crlf[index + removed_newlines];
        }
        self.crlf_len -= removed_newlines;
        self.dirty = true;
        self.preferred_column = None;
        self.ensure_visible();
    }

    fn delete(&mut self) {
        if self.cursor >= self.length {
            return;
        }
        let end = next_character_end(&self.buffer[..self.length], self.cursor);
        let removed = end - self.cursor;
        let newline_index = self.buffer[..self.cursor]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count();
        let removed_newlines = self.buffer[self.cursor..end]
            .iter()
            .filter(|byte| **byte == b'\n')
            .count();
        self.buffer
            .copy_within(end..self.length, self.cursor);
        self.length -= removed;
        for index in newline_index..self.crlf_len - removed_newlines {
            self.crlf[index] = self.crlf[index + removed_newlines];
        }
        self.crlf_len -= removed_newlines;
        self.dirty = true;
        self.preferred_column = None;
        self.ensure_visible();
    }
}

fn normalize_crlf(
    buffer: &mut [u8],
    length: usize,
    crlf: &mut [u8; MAX_NEWLINES],
) -> (usize, usize) {
    let mut read = 0usize;
    let mut written = 0usize;
    let mut newline_count = 0usize;
    while read < length {
        if buffer[read] == b'\r' && read + 1 < length && buffer[read + 1] == b'\n' {
            buffer[written] = b'\n';
            written += 1;
            read += 2;
            crlf[newline_count] = 1;
            newline_count += 1;
        } else {
            let byte = buffer[read];
            buffer[written] = byte;
            written += 1;
            read += 1;
            if byte == b'\n' {
                crlf[newline_count] = 0;
                newline_count += 1;
            }
        }
    }
    (written, newline_count)
}

fn character_count(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .filter(|byte| **byte & 0xc0 != 0x80)
        .count()
}

fn previous_character_start(bytes: &[u8], cursor: usize) -> usize {
    let mut start = cursor - 1;
    while start > 0 && bytes[start] & 0xc0 == 0x80 {
        start -= 1;
    }
    start
}

fn next_character_end(bytes: &[u8], cursor: usize) -> usize {
    let mut end = cursor + 1;
    while end < bytes.len() && bytes[end] & 0xc0 == 0x80 {
        end += 1;
    }
    end
}

fn line_end(bytes: &[u8], length: usize, start: usize) -> usize {
    let mut end = start;
    while end < length && bytes[end] != b'\n' {
        end += 1;
    }
    end
}

fn line_start_at(bytes: &[u8], length: usize, target: usize) -> usize {
    let mut start = 0;
    let mut line = 0;
    while start < length && line < target {
        if bytes[start] == b'\n' {
            line += 1;
        }
        start += 1;
    }
    start
}

fn line_count(bytes: &[u8], length: usize) -> usize {
    1 + bytes[..length]
        .iter()
        .filter(|byte| **byte == b'\n')
        .count()
}

fn offset_at_column(bytes: &[u8], start: usize, end: usize, column: usize) -> usize {
    let text = match core::str::from_utf8(&bytes[start..end]) {
        Ok(text) => text,
        Err(_) => return end,
    };
    let mut current = 0;
    for (offset, _) in text.char_indices() {
        if current == column {
            return start + offset;
        }
        current += 1;
    }
    end
}

fn write_row(screen: Screen, row: usize, bytes: &[u8]) {
    if row >= screen.rows || bytes.is_empty() {
        return;
    }
    sys_set_cursor(row, 0);
    if row == screen.rows - 1 {
        // Filling the last cell would scroll the screen.
        let text = core::str::from_utf8(bytes).unwrap_or("?");
        let mut limited = RowBuffer::new(screen.columns - 1);
        for character in text.chars() {
            limited.push_char(character);
        }
        sys_write_vga(limited.as_slice());
    } else {
        sys_write_vga(bytes);
    }
}

fn render_with_help(document: &Document, help: &[u8]) {
    let screen = document.screen;
    sys_clear_screen();

    let mut title = RowBuffer::new(screen.columns);
    title.push_str("MantOS Edit");
    if document.path_length != 0 {
        title.push_str(" - ");
        let path = core::str::from_utf8(document.path()).unwrap_or("?");
        title.push_str(path);
    }
    if document.dirty {
        title.push_str(" *");
    }
    write_row(screen, 0, title.as_slice());

    let (cursor_line, _, _, cursor_column) = document.line_info();
    let count = line_count(document.buffer, document.length);
    let mut start = line_start_at(document.buffer, document.length, document.top_line);
    let mut has_line = document.top_line < count;
    for row in 0..screen.text_rows() {
        if !has_line {
            continue;
        }
        let end = line_end(document.buffer, document.length, start);
        let mut text = RowBuffer::new(screen.columns);
        let mut column = 0;
        let line_text = core::str::from_utf8(&document.buffer[start..end]).unwrap_or("?");
        for (_, character) in line_text.char_indices() {
            if column < document.horizontal {
                column += 1;
                continue;
            }
            if column >= document.horizontal + screen.columns {
                break;
            }
            text.push_display_char(character);
            column += 1;
        }
        write_row(screen, row + 1, text.as_slice());
        if end < document.length {
            start = end + 1;
        } else {
            has_line = false;
        }
    }

    let mut help_row = RowBuffer::new(screen.columns);
    let help_text = core::str::from_utf8(help).unwrap_or("?");
    for character in help_text.chars() {
        help_row.push_display_char(character);
    }
    write_row(screen, screen.rows - 1, help_row.as_slice());

    let row = 1 + cursor_line - document.top_line;
    let column = cursor_column - document.horizontal;
    sys_set_cursor(row, column);
}

fn render_normal(document: &Document, message: Option<&str>) {
    let mut help = RowBuffer::new(document.screen.columns);
    if let Some(message) = message {
        help.push_str(message);
    } else {
        help.push_str("^O Save  ^X Exit  Arrows/Home/End Move");
    }
    render_with_help(document, help.as_slice());
}

fn copy_path(document: &Document) -> [u8; path::PATH_CAPACITY] {
    let mut result = [0; path::PATH_CAPACITY];
    result[..document.path_length].copy_from_slice(document.path());
    result
}

fn append_input(input: &mut [u8], length: &mut usize, character: char) -> bool {
    let mut encoded = [0u8; 4];
    let bytes = character.encode_utf8(&mut encoded).as_bytes();
    if *length + bytes.len() > input.len() {
        return false;
    }
    input[*length..*length + bytes.len()].copy_from_slice(bytes);
    *length += bytes.len();
    true
}

fn remove_input_character(input: &[u8], length: &mut usize) {
    let mut start = *length - 1;
    while start > 0 && input[start] & 0xc0 == 0x80 {
        start -= 1;
    }
    *length = start;
}

/// Adapts to the size of the console and tells whether it has changed.
fn fit_console(document: &mut Document) -> bool {
    let screen = Screen::current();
    if screen == document.screen {
        return false;
    }
    document.screen = screen;
    document.ensure_visible();
    true
}

/// Waits for a key. Returns 0 if the console changed its size instead.
fn wait_key(document: &mut Document) -> u8 {
    loop {
        let scancode = sys_read_char();
        if scancode != 0 {
            return scancode;
        }
        if fit_console(document) {
            return 0;
        }
        mantos_sdk::wait_event_kind(u32::MAX, mantos_sdk::EVENT_KEY);
    }
}

fn prompt_path(
    document: &mut Document,
    cwd: &[u8; path::PATH_CAPACITY],
    cwd_length: usize,
) -> bool {
    let mut input = [0u8; path::MAX_PATH];
    let mut input_length = 0usize;
    let mut shift = false;

    loop {
        let input_text = core::str::from_utf8(&input[..input_length]).unwrap_or("?");
        let input_columns = input_text.chars().count();
        let prefix_columns = 6;
        let available = document.screen.columns - prefix_columns;
        let start = input_columns.saturating_sub(available - 1);
        let mut help = RowBuffer::new(document.screen.columns);
        help.push_str("File: ");
        let mut column = 0;
        for character in input_text.chars() {
            if column < start {
                column += 1;
                continue;
            }
            if column >= start + available {
                break;
            }
            help.push_display_char(character);
            column += 1;
        }
        help.push_str(" Enter=OK Esc=Cancel");
        render_with_help(document, help.as_slice());
        sys_set_cursor(document.screen.rows - 1, prefix_columns + input_columns - start);

        let scancode = wait_key(document);
        if scancode == 0 {
            continue;
        }
        match scancode {
            0x2a | 0x36 => shift = true,
            0xaa | 0xb6 => shift = false,
            0x1c => {
                if input_length == 0 {
                    continue;
                }
                let mut resolved = [0u8; path::PATH_CAPACITY];
                if let Some(length) = path::resolve(&cwd[..cwd_length], &input[..input_length], &mut resolved) {
                    document.set_path(&resolved, length);
                    return true;
                }
                return false;
            }
            0x01 => return false,
            0x0e => {
                if input_length > 0 {
                    remove_input_character(&input, &mut input_length);
                }
            }
            0xe0 => {}
            _ => {
                if let Some(character) = sys_translate(scancode, shift) {
                    append_input(&mut input, &mut input_length, character);
                }
            }
        }
    }
}

fn encode_document(document: &Document, output: &mut [u8]) -> Option<usize> {
    let mut output_length = 0usize;
    let mut newline_index = 0usize;
    for byte in &document.buffer[..document.length] {
        if *byte == b'\n' {
            if document.crlf.get(newline_index).copied().unwrap_or(0) != 0 {
                if output_length + 2 > output.len() {
                    return None;
                }
                output[output_length] = b'\r';
                output_length += 1;
            } else if output_length >= output.len() {
                return None;
            }
            newline_index += 1;
        }
        if output_length >= output.len() {
            return None;
        }
        output[output_length] = *byte;
        output_length += 1;
    }
    Some(output_length)
}

fn write_document(document: &Document) -> bool {
    let output = crate::save_output();
    let output_length = match encode_document(document, output) {
        Some(length) => length,
        None => return false,
    };
    sys_write_file(
        &document.path[..=document.path_length],
        &output[..output_length],
    )
}

fn save_document(
    document: &mut Document,
    cwd: &[u8; path::PATH_CAPACITY],
    cwd_length: usize,
) -> bool {
    if document.path_length == 0 && !prompt_path(document, cwd, cwd_length) {
        return false;
    }
    if write_document(document) {
        document.dirty = false;
        true
    } else {
        false
    }
}

fn open_document(
    document: &mut Document,
    argument: &[u8],
    cwd: &[u8; path::PATH_CAPACITY],
    cwd_length: usize,
) -> Result<(), &'static str> {
    if argument.is_empty() {
        return Ok(());
    }
    let mut resolved = [0u8; path::PATH_CAPACITY];
    let length = match path::resolve(&cwd[..cwd_length], argument, &mut resolved) {
        Some(length) => length,
        None => return Err("path too long"),
    };
    document.set_path(&resolved, length);
    let path = copy_path(document);
    let path_length = document.path_length;
    let path_c = &path[..=path_length];

    match sys_file_exists(path_c) {
        Some(true) => {
            let result = sys_read_file(path_c, document.buffer);
            let length = match result {
                Some(length) => length,
                None => return Err("could not read file"),
            };
            if core::str::from_utf8(&document.buffer[..length]).is_err() {
                return Err("file is not UTF-8");
            }
            let (normalized_length, crlf_len) =
                normalize_crlf(document.buffer, length, &mut document.crlf);
            document.length = normalized_length;
            document.crlf_len = crlf_len;
            document.cursor = 0;
            document.dirty = false;
        }
        Some(false) => {
            if sys_path_is_directory(path_c) {
                return Err("path is a directory");
            }
            document.length = 0;
            document.cursor = 0;
            document.dirty = false;
        }
        None => return Err("invalid path"),
    }
    Ok(())
}

pub fn run(
    argument: &[u8],
    cwd: &[u8; path::PATH_CAPACITY],
    cwd_length: usize,
) {
    let mut document = Document::new(file_output());
    document.screen = Screen::current();
    if let Err(message) = open_document(&mut document, argument, cwd, cwd_length) {
        sys_clear_screen();
        sys_write_error_str("edit: ");
        sys_write_error_str(message);
        sys_write_error_str("\n");
        return;
    }

    let mut shift = false;
    let mut control = false;
    let mut extended = false;
    let mut confirm_exit = false;
    let mut message = None;
    let mut changed = true;

    loop {
        let scancode = sys_read_char();
        if scancode == 0 {
            // Drawing after every key would make pasting slow.
            if fit_console(&mut document) || changed {
                render_normal(&document, message);
                changed = false;
            } else {
                mantos_sdk::wait_event_kind(u32::MAX, mantos_sdk::EVENT_KEY);
            }
            continue;
        }

        if extended {
            extended = false;
            match scancode {
                0x48 => document.move_vertical(-1),
                0x50 => document.move_vertical(1),
                0x4b => document.move_left(),
                0x4d => document.move_right(),
                0x47 => document.move_home(),
                0x4f => document.move_end(),
                0x49 => document.move_vertical(-(document.screen.text_rows() as isize)),
                0x51 => document.move_vertical(document.screen.text_rows() as isize),
                0x53 => document.delete(),
                _ => {}
            }
            message = None;
            changed = true;
            continue;
        }

        match scancode {
            0xe0 => {
                extended = true;
                continue;
            }
            0x2a | 0x36 => {
                shift = true;
                continue;
            }
            0xaa | 0xb6 => {
                shift = false;
                continue;
            }
            0x1d => {
                control = true;
                continue;
            }
            0x9d => {
                control = false;
                continue;
            }
            _ if control && scancode == 0x18 => {
                confirm_exit = false;
                let saved = save_document(&mut document, cwd, cwd_length);
                message = Some(if saved { "Saved" } else { "Could not save" });
                changed = true;
                continue;
            }
            _ if control && scancode == 0x2d => {
                if document.dirty && !confirm_exit {
                    confirm_exit = true;
                    message = Some("Unsaved changes - Ctrl+X again to exit");
                    changed = true;
                } else {
                    sys_clear_screen();
                    return;
                }
                continue;
            }
            _ if control => continue,
            _ => {}
        }

        confirm_exit = false;
        message = None;
        changed = true;
        match scancode {
            0x48 => document.move_vertical(-1),
            0x50 => document.move_vertical(1),
            0x4b => document.move_left(),
            0x4d => document.move_right(),
            0x47 => document.move_home(),
            0x4f => document.move_end(),
            0x49 => document.move_vertical(-(document.screen.text_rows() as isize)),
            0x51 => document.move_vertical(document.screen.text_rows() as isize),
            0x53 => document.delete(),
            0x0e => document.backspace(),
            0x1c => {
                if !document.insert_newline() {
                    message = Some("Buffer full");
                }
            }
            0x0f => {
                if !document.insert_tab() {
                    message = Some("Buffer full");
                }
            }
            _ => {
                if let Some(character) = sys_translate(scancode, shift) {
                    if !document.insert_character(character) {
                        message = Some("Buffer full");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inserts_and_removes_utf8_characters() {
        let mut bytes = [0u8; 32];
        let mut document = Document::new(&mut bytes);
        assert!(document.insert_character('a'));
        assert!(document.insert_character('ä'));
        assert_eq!(&document.buffer[..document.length], "aä".as_bytes());
        document.backspace();
        assert_eq!(&document.buffer[..document.length], b"a");
        document.cursor = 0;
        document.delete();
        assert_eq!(document.length, 0);
        assert!(document.dirty);
    }

    #[test]
    fn vertical_movement_keeps_the_preferred_column() {
        let mut bytes = [0u8; 32];
        let mut document = Document::new(&mut bytes);
        assert!(document.insert_bytes(b"abcd\nxy\n12345"));
        document.cursor = 3;
        document.move_vertical(1);
        assert_eq!(document.cursor, 7);
        document.move_vertical(1);
        assert_eq!(document.cursor, 11);
        document.move_vertical(-1);
        assert_eq!(document.cursor, 7);
    }

    #[test]
    fn normalizes_crlf_for_editing() {
        let mut bytes = [0u8; 32];
        bytes[..5].copy_from_slice(b"a\r\nb\n");
        let mut document = Document::new(&mut bytes);
        let (length, crlf_len) = normalize_crlf(document.buffer, 5, &mut document.crlf);
        document.length = length;
        document.crlf_len = crlf_len;
        assert_eq!(document.crlf_len, 2);
        assert_eq!(&document.buffer[..length], b"a\nb\n");

        let mut output = [0u8; 16];
        let output_length = encode_document(&document, &mut output).unwrap();
        assert_eq!(&output[..output_length], b"a\r\nb\n");
    }

    #[test]
    fn inserting_and_joining_lines_updates_line_ending_styles() {
        let mut bytes = [0u8; 32];
        let mut document = Document::new(&mut bytes);
        document.buffer[..4].copy_from_slice(b"a\nb\n");
        document.length = 4;
        document.crlf[0] = 1;
        document.crlf_len = 2;
        document.cursor = 2;
        document.backspace();
        assert_eq!(&document.buffer[..document.length], b"ab\n");
        assert_eq!(document.crlf_len, 1);
        assert_eq!(document.crlf[0], 0);

        let mut output = [0u8; 16];
        let output_length = encode_document(&document, &mut output).unwrap();
        assert_eq!(&output[..output_length], b"ab\n");
    }

    #[test]
    fn movement_ignores_stale_bytes_after_a_truncate() {
        let mut bytes = [0u8; 32];
        let mut document = Document::new(&mut bytes);
        assert!(document.insert_bytes("aäb".as_bytes()));
        document.cursor = 1;
        document.delete();
        document.move_right();
        assert_eq!(document.length, 2);
        assert_eq!(document.cursor, 2);
    }

    #[test]
    fn newline_and_backspace_join_lines() {
        let mut bytes = [0u8; 32];
        let mut document = Document::new(&mut bytes);
        assert!(document.insert_bytes(b"ab\ncd"));
        document.cursor = 3;
        document.backspace();
        assert_eq!(&document.buffer[..document.length], b"abcd");
        assert_eq!(document.cursor, 2);
    }

    #[test]
    fn scrolling_follows_the_console_size() {
        let mut storage = [0u8; 256];
        let mut document = Document::new(&mut storage);
        for _ in 0..20 {
            assert!(document.insert_newline());
        }
        assert!(document.insert_bytes(&[b'x'; 50]));
        assert_eq!((document.top_line, document.horizontal), (0, 0));
        document.screen = Screen::new((40, 12));
        document.ensure_visible();
        assert_eq!((document.top_line, document.horizontal), (11, 11));
        document.screen = Screen::new((0, 0));
        assert_eq!(document.screen.text_rows(), 2);
    }
}
