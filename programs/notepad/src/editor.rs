/// Returns the byte offset at the start of the cursor's line.
pub fn line_start(text: &str, cursor: usize) -> usize {
    let cursor = cursor.min(text.len());
    text[..cursor]
        .rfind('\n')
        .map_or(0, |index| index + 1)
}

/// Returns the byte offset at the end of the cursor's line, excluding `\n`.
pub fn line_end(text: &str, cursor: usize) -> usize {
    let cursor = cursor.min(text.len());
    text[cursor..]
        .find('\n')
        .map_or(text.len(), |index| cursor + index)
}

pub fn line_row(text: &str, cursor: usize) -> usize {
    text[..line_start(text, cursor)]
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count()
}

pub fn line_column(text: &str, cursor: usize) -> usize {
    let start = line_start(text, cursor);
    text[start..cursor].chars().count()
}

/// Moves to a character column on a zero-based line. Columns past the end of
/// a short line select that line's end.
pub fn cursor_at(text: &str, row: usize, column: usize) -> usize {
    let mut line = 0usize;
    let mut start = 0usize;
    for (index, byte) in text.bytes().enumerate() {
        if byte == b'\n' {
            if line == row {
                return char_column_offset(&text[start..index], column) + start;
            }
            line += 1;
            start = index + 1;
        }
    }
    if line == row {
        char_column_offset(&text[start..], column) + start
    } else {
        text.len()
    }
}

fn char_column_offset(text: &str, column: usize) -> usize {
    if column == 0 {
        return 0;
    }
    let mut count = 0usize;
    for (index, _) in text.char_indices() {
        if count == column {
            return index;
        }
        count += 1;
    }
    text.len()
}

/// Returns a visible slice of one line, skipping whole UTF-8 characters.
pub fn visible_line(text: &str, row: usize, first_column: usize, columns: usize) -> &str {
    let start = cursor_at(text, row, first_column);
    let end = cursor_at(text, row, first_column.saturating_add(columns));
    let line_end = line_end(text, start);
    let end = end.min(line_end);
    let text = &text[start..end];
    text.strip_suffix('\r').unwrap_or(text)
}

pub fn line_count(text: &str) -> usize {
    text.split('\n').count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_navigation_uses_character_columns() {
        let text = "one\ntwo€three\nfour";
        let cursor = cursor_at(text, 1, 5);
        assert_eq!(&text[line_start(text, cursor)..line_end(text, cursor)], "two€three");
        assert_eq!(line_row(text, cursor), 1);
        assert_eq!(line_column(text, cursor), 5);
        assert_eq!(cursor_at(text, 1, 100), line_end(text, cursor));
    }

    #[test]
    fn visible_lines_skip_utf8_and_crlf() {
        let text = "a€bc\r\nnext";
        assert_eq!(visible_line(text, 0, 1, 2), "€b");
        assert_eq!(visible_line(text, 1, 0, 4), "next");
        assert_eq!(line_count(text), 2);
    }
}
