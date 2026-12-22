use core::marker::PhantomData;

use mantos_gui::canvas::{glyph_code, CHARACTER_WIDTH, LINE_HEIGHT, MAX_COMMANDS};
use mantos_gui::{Canvas, Rect, Theme};

const MAX_WORD_COLUMNS: usize = 64;
const MAX_INLINE_DEPTH: usize = 8;
const CODE_INDENT: usize = 1;
const QUOTE_INDENT: usize = 2;

/// A read-only Markdown renderer which draws into a fixed-capacity canvas.
///
/// `N` is the command capacity of the canvas passed to [`Renderer::render`].
/// The default is the shared canvas's 128-command capacity.
pub struct Renderer<const N: usize = MAX_COMMANDS> {
    theme: Theme,
    capacity: PhantomData<[(); N]>,
}

impl<const N: usize> Renderer<N> {
    pub const fn new(theme: Theme) -> Self {
        Self {
            theme,
            capacity: PhantomData,
        }
    }

    /// Renders `source`, skipping `scroll_row` logical rows before drawing.
    ///
    /// The canvas is not cleared. Returns false if the canvas was already in
    /// overflow or if drawing exhausts its command capacity. Rows and glyphs are clipped
    /// to `area`; partial character cells at its edges are left undrawn.
    pub fn render(
        &mut self,
        canvas: &mut Canvas<N>,
        source: &str,
        area: Rect,
        scroll_row: usize,
    ) -> bool {
        if canvas.overflow() {
            return false;
        }
        if area.is_empty() {
            return true;
        }

        let columns = (area.width / CHARACTER_WIDTH).max(0) as usize;
        let visible_rows = (area.height / LINE_HEIGHT).max(0) as usize;
        if columns == 0 || visible_rows == 0 {
            return true;
        }

        let mut document =
            Document::new(canvas, area, self.theme, scroll_row, columns, visible_rows);
        document.run(source);
        document.output.finish()
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Style {
    bold: bool,
    italic: bool,
    code: bool,
    link: bool,
    heading: u8,
    muted: bool,
}

impl Style {
    const NORMAL: Self = Self {
        bold: false,
        italic: false,
        code: false,
        link: false,
        heading: 0,
        muted: false,
    };

    const fn heading(level: u8) -> Self {
        Self {
            bold: false,
            italic: false,
            code: false,
            link: false,
            heading: level,
            muted: false,
        }
    }

    const fn code() -> Self {
        Self {
            bold: false,
            italic: false,
            code: true,
            link: false,
            heading: 0,
            muted: false,
        }
    }

    const fn quote() -> Self {
        Self {
            bold: false,
            italic: false,
            code: false,
            link: false,
            heading: 0,
            muted: true,
        }
    }

    fn with_bold(mut self) -> Self {
        self.bold = true;
        self
    }

    fn with_italic(mut self) -> Self {
        self.italic = true;
        self
    }

    fn with_link(mut self) -> Self {
        self.link = true;
        self
    }

    fn color(self, theme: &Theme) -> [u8; 3] {
        if self.heading != 0 {
            return match self.heading {
                1 | 2 => theme.accent,
                3 => theme.text,
                _ => theme.muted,
            };
        }
        if self.link || self.code || self.bold {
            theme.accent
        } else if self.italic || self.muted {
            theme.muted
        } else {
            theme.text
        }
    }
}

#[derive(Clone, Copy)]
struct Cell {
    character: u8,
    style: Style,
}

impl Cell {
    const EMPTY: Self = Self {
        character: b' ',
        style: Style::NORMAL,
    };

    const fn new(character: u8, style: Style) -> Self {
        Self { character, style }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Prefix {
    None,
    Bullet,
    Ordered(usize),
    Quote,
}

impl Prefix {
    fn columns(self) -> usize {
        match self {
            Prefix::None => 0,
            Prefix::Bullet | Prefix::Quote => 2,
            Prefix::Ordered(number) => decimal_len(number) + 2,
        }
    }
}

fn decimal_len(mut number: usize) -> usize {
    let mut length = 1;
    while number >= 10 {
        number /= 10;
        length += 1;
    }
    length
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum RowKind {
    Text,
    Code,
    Rule,
    Blank,
}

#[derive(Clone, Copy)]
struct RowDraw {
    visible: bool,
    last_visible: bool,
    y: i64,
}

impl RowDraw {
    fn hidden() -> Self {
        Self {
            visible: false,
            last_visible: false,
            y: 0,
        }
    }
}

/// Scalar metadata for the row currently being streamed to the canvas.
struct Row {
    len: usize,
    indent: usize,
    prefix_indent: usize,
    prefix: Prefix,
    kind: RowKind,
}

impl Row {
    fn new(kind: RowKind) -> Self {
        Self {
            len: 0,
            indent: 0,
            prefix_indent: 0,
            prefix: Prefix::None,
            kind,
        }
    }
}

/// Only words need buffering. Rows are streamed directly to the canvas so the
/// renderer does not need a row-sized temporary array on the user stack.
struct WordBuffer {
    cells: [Cell; MAX_WORD_COLUMNS],
    len: usize,
}

impl WordBuffer {
    fn new() -> Self {
        Self {
            cells: [Cell::EMPTY; MAX_WORD_COLUMNS],
            len: 0,
        }
    }
}

struct Layout {
    row: Row,
    word: WordBuffer,
    draw: RowDraw,
    row_started: bool,
    columns: usize,
    base_indent: usize,
    continuation_indent: usize,
    prefix: Prefix,
    pending_space: bool,
    row_touched: bool,
    just_emitted: bool,
}

impl Layout {
    fn new(
        columns: usize,
        base_indent: usize,
        continuation_indent: usize,
        prefix: Prefix,
        kind: RowKind,
    ) -> Self {
        let mut layout = Self {
            row: Row::new(kind),
            word: WordBuffer::new(),
            draw: RowDraw::hidden(),
            row_started: false,
            columns,
            base_indent,
            continuation_indent,
            prefix,
            pending_space: false,
            row_touched: false,
            just_emitted: false,
        };
        layout.start_first_row();
        layout
    }

    fn paragraph(columns: usize) -> Self {
        Self::new(columns, 0, 0, Prefix::None, RowKind::Text)
    }

    fn clamp_indent(&self, indent: usize) -> usize {
        indent.min(self.columns.saturating_sub(1))
    }

    fn start_first_row(&mut self) {
        self.row.len = 0;
        self.row.prefix_indent = self.clamp_indent(self.base_indent);
        self.row.indent = self.clamp_indent(self.base_indent.saturating_add(self.prefix.columns()));
        self.row.prefix = self.prefix;
        self.row_started = false;
        self.draw = RowDraw::hidden();
        self.row_touched = false;
        self.just_emitted = false;
        self.pending_space = false;
    }

    fn start_continuation_row(&mut self) {
        self.row.len = 0;
        self.row.prefix = Prefix::None;
        self.row.prefix_indent = self.clamp_indent(self.continuation_indent);
        self.row.indent = self.clamp_indent(self.continuation_indent);
        self.row_started = false;
        self.draw = RowDraw::hidden();
        self.row_touched = false;
    }

    fn capacity(&self) -> usize {
        self.columns.saturating_sub(self.row.indent).max(1)
    }

    fn ensure_row_started<const N: usize>(&mut self, output: &mut Output<N>) {
        if !self.row_started {
            self.draw = output.begin_row(&self.row);
            self.row_started = true;
        }
    }

    fn emit_current<const N: usize>(&mut self, output: &mut Output<N>) {
        self.ensure_row_started(output);
        output.end_row(self.draw);
        self.start_continuation_row();
        self.just_emitted = true;
    }

    fn push_cell<const N: usize>(&mut self, output: &mut Output<N>, cell: Cell) {
        if self.row.len >= self.capacity() {
            self.emit_current(output);
        }
        self.ensure_row_started(output);
        let column = self.row.indent.saturating_add(self.row.len);
        output.draw_cell(self.draw, column, cell);
        self.row.len += 1;
        self.row_touched = true;
        self.just_emitted = false;
    }

    fn write_cells<const N: usize>(&mut self, output: &mut Output<N>, cells: &[Cell]) {
        for &cell in cells {
            self.push_cell(output, cell);
        }
    }

    fn write_word<const N: usize>(
        &mut self,
        output: &mut Output<N>,
        cells: &[Cell],
        space_before: bool,
    ) {
        if cells.is_empty() {
            return;
        }
        if space_before && self.row.len > 0 {
            let needed = cells.len().saturating_add(1);
            if self.row.len + needed <= self.capacity() {
                self.push_cell(output, Cell::new(b' ', Style::NORMAL));
                self.write_cells(output, cells);
                return;
            }
            self.emit_current(output);
        }
        self.write_cells(output, cells);
    }

    fn flush_word<const N: usize>(&mut self, output: &mut Output<N>, space_before: bool) {
        if self.word.len == 0 {
            return;
        }
        let mut word = WordBuffer::new();
        core::mem::swap(&mut word, &mut self.word);
        let length = word.len;
        self.write_word(output, &word.cells[..length], space_before);
    }

    fn end_word<const N: usize>(&mut self, output: &mut Output<N>) {
        if self.word.len == 0 {
            return;
        }
        let space_before = self.pending_space;
        self.flush_word(output, space_before);
        self.pending_space = true;
    }

    fn push_normal<const N: usize>(
        &mut self,
        output: &mut Output<N>,
        character: char,
        style: Style,
    ) {
        if is_markdown_whitespace(character) {
            self.end_word(output);
            self.pending_space = true;
            return;
        }
        if self.word.len == MAX_WORD_COLUMNS {
            let space_before = self.pending_space;
            self.flush_word(output, space_before);
            self.pending_space = false;
        }
        self.word.cells[self.word.len] = Cell::new(glyph_code(character), style);
        self.word.len += 1;
    }

    fn space<const N: usize>(&mut self, output: &mut Output<N>) {
        self.end_word(output);
        self.pending_space = true;
    }

    fn push_literal<const N: usize>(&mut self, output: &mut Output<N>, text: &str, style: Style) {
        for character in text.chars() {
            if character == '\t' {
                let count = 8 - self.row.len % 8;
                for _ in 0..count {
                    self.push_cell(output, Cell::new(b' ', style));
                }
            } else {
                self.push_cell(output, Cell::new(glyph_code(character), style));
            }
        }
    }

    fn finish<const N: usize>(&mut self, output: &mut Output<N>, emit_empty: bool) {
        if self.word.len > 0 {
            let space_before = self.pending_space;
            self.flush_word(output, space_before);
        }
        self.pending_space = false;
        if self.row.len > 0 || self.row_touched || (emit_empty && !self.just_emitted) {
            self.emit_current(output);
        }
    }
}

struct Output<'a, const N: usize> {
    canvas: &'a mut Canvas<N>,
    area: Rect,
    theme: Theme,
    scroll_row: usize,
    next_row: usize,
    visible_rows: usize,
    columns: usize,
    done: bool,
    ok: bool,
}

impl<'a, const N: usize> Output<'a, N> {
    fn new(
        canvas: &'a mut Canvas<N>,
        area: Rect,
        theme: Theme,
        scroll_row: usize,
        columns: usize,
        visible_rows: usize,
    ) -> Self {
        Self {
            canvas,
            area,
            theme,
            scroll_row,
            next_row: 0,
            visible_rows,
            columns,
            done: false,
            ok: true,
        }
    }

    fn columns(&self) -> usize {
        self.columns
    }

    fn finish(self) -> bool {
        self.ok && !self.canvas.overflow()
    }

    fn emit_simple(&mut self, kind: RowKind) {
        let row = Row::new(kind);
        let draw = self.begin_row(&row);
        self.end_row(draw);
    }

    fn begin_row(&mut self, row: &Row) -> RowDraw {
        if self.done || !self.ok {
            return RowDraw::hidden();
        }
        let logical_row = self.next_row;
        match self.next_row.checked_add(1) {
            Some(next) => self.next_row = next,
            None => {
                self.done = true;
                return RowDraw::hidden();
            }
        }
        if logical_row < self.scroll_row {
            return RowDraw::hidden();
        }
        let visible_row = logical_row - self.scroll_row;
        if visible_row >= self.visible_rows {
            self.done = true;
            return RowDraw::hidden();
        }
        let y = self.area.y as i64 + visible_row as i64 * LINE_HEIGHT as i64;
        match row.kind {
            RowKind::Blank => {}
            RowKind::Rule => self.draw_rule(y),
            RowKind::Text | RowKind::Code => self.draw_prefix(row, y),
        }
        RowDraw {
            visible: true,
            last_visible: visible_row + 1 >= self.visible_rows,
            y,
        }
    }

    fn end_row(&mut self, draw: RowDraw) {
        if draw.visible && (draw.last_visible || !self.ok) {
            self.done = true;
        }
    }

    fn draw_cell(&mut self, draw: RowDraw, column: usize, cell: Cell) {
        if !draw.visible || !self.ok {
            return;
        }
        let Some(y) = coordinate(draw.y) else {
            return;
        };
        let Some(x) = self.content_x(column) else {
            return;
        };
        self.draw_glyph(x, y, cell.character, cell.style.color(&self.theme));
    }

    fn draw_rule(&mut self, y: i64) {
        if !self.ok {
            return;
        }
        let line_y = y + LINE_HEIGHT as i64 / 2;
        let Some(line_y) = coordinate(line_y) else {
            return;
        };
        if (line_y as i64) < self.area.y as i64
            || (line_y as i64) + 1 > self.area.y as i64 + self.area.height as i64
            || line_y == i32::MAX
            || self.area.x as i64 + self.area.width as i64 > i32::MAX as i64
        {
            return;
        }
        self.ok &= self
            .canvas
            .rect(self.area.x, line_y, self.area.width, 1, self.theme.border);
    }

    fn draw_prefix(&mut self, row: &Row, y: i64) {
        let Some(y) = coordinate(y) else {
            return;
        };
        match row.prefix {
            Prefix::None => {}
            Prefix::Bullet => {
                if let Some(x) = self.content_x(row.prefix_indent) {
                    self.draw_glyph(x, y, b'-', self.theme.muted);
                }
            }
            Prefix::Quote => {
                if let Some(x) = self.content_x(row.prefix_indent) {
                    self.draw_glyph(x, y, b'|', self.theme.border);
                }
            }
            Prefix::Ordered(number) => {
                let mut digits = [b'0'; 32];
                let mut length = 0;
                let mut value = number;
                loop {
                    digits[31 - length] = b'0' + (value % 10) as u8;
                    length += 1;
                    value /= 10;
                    if value == 0 {
                        break;
                    }
                }
                for index in 0..length {
                    let column = row.prefix_indent.saturating_add(index);
                    if let Some(x) = self.content_x(column) {
                        self.draw_glyph(x, y, digits[32 - length + index], self.theme.muted);
                    }
                }
                let dot_column = row.prefix_indent.saturating_add(length);
                if let Some(x) = self.content_x(dot_column) {
                    self.draw_glyph(x, y, b'.', self.theme.muted);
                }
            }
        }
    }

    fn content_x(&self, column: usize) -> Option<i32> {
        let x = self.area.x as i64 + column as i64 * CHARACTER_WIDTH as i64;
        coordinate(x)
    }

    fn draw_glyph(&mut self, x: i32, y: i32, character: u8, color: [u8; 3]) {
        if !self.ok || !self.glyph_fits(x, y) {
            return;
        }
        self.ok &= self.canvas.glyph(x, y, character, color);
    }

    fn glyph_fits(&self, x: i32, y: i32) -> bool {
        let x = x as i64;
        let y = y as i64;
        let area_x = self.area.x as i64;
        let area_y = self.area.y as i64;
        let area_right = area_x + self.area.width as i64;
        let area_bottom = area_y + self.area.height as i64;
        x >= area_x
            && y >= area_y
            && x + CHARACTER_WIDTH as i64 <= area_right
            && y + LINE_HEIGHT as i64 <= area_bottom
            && x + CHARACTER_WIDTH as i64 <= i32::MAX as i64
            && y + LINE_HEIGHT as i64 <= i32::MAX as i64
    }
}

fn coordinate(value: i64) -> Option<i32> {
    if value >= i32::MIN as i64 && value <= i32::MAX as i64 {
        Some(value as i32)
    } else {
        None
    }
}

struct Document<'a, const N: usize> {
    output: Output<'a, N>,
    paragraph: Layout,
    paragraph_active: bool,
}

impl<'a, const N: usize> Document<'a, N> {
    fn new(
        canvas: &'a mut Canvas<N>,
        area: Rect,
        theme: Theme,
        scroll_row: usize,
        columns: usize,
        visible_rows: usize,
    ) -> Self {
        let output = Output::new(canvas, area, theme, scroll_row, columns, visible_rows);
        let paragraph = Layout::paragraph(output.columns());
        Self {
            output,
            paragraph,
            paragraph_active: false,
        }
    }

    fn run(&mut self, source: &str) {
        let mut fence: Option<Fence> = None;
        let mut previous_ordered = false;
        let mut ordered_next = 1usize;

        for raw_line in source.lines() {
            if self.output.done || !self.output.ok {
                return;
            }
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
            if let Some(opening) = fence {
                if is_fence_close(line, opening) {
                    fence = None;
                    previous_ordered = false;
                    ordered_next = 1;
                    continue;
                }
                self.render_code_line(line);
                continue;
            }

            if is_blank_line(line) {
                self.finish_paragraph();
                self.output.emit_simple(RowKind::Blank);
                previous_ordered = false;
                ordered_next = 1;
                continue;
            }
            if let Some(opening) = fence_open(line) {
                self.finish_paragraph();
                fence = Some(opening);
                previous_ordered = false;
                ordered_next = 1;
                continue;
            }
            if is_horizontal_rule(line) {
                self.finish_paragraph();
                self.output.emit_simple(RowKind::Rule);
                previous_ordered = false;
                ordered_next = 1;
                continue;
            }
            if let Some(heading) = parse_heading(line) {
                self.finish_paragraph();
                self.render_heading(heading);
                previous_ordered = false;
                ordered_next = 1;
                continue;
            }
            if let Some(quote) = parse_quote(line) {
                self.finish_paragraph();
                self.render_quote(quote);
                previous_ordered = false;
                ordered_next = 1;
                continue;
            }
            if let Some(marker) = parse_list_marker(line) {
                self.finish_paragraph();
                let number = if previous_ordered && marker.ordered && marker.number == 1 {
                    ordered_next
                } else {
                    marker.number
                };
                self.render_list(marker, number);
                previous_ordered = marker.ordered;
                ordered_next = number.saturating_add(1);
                continue;
            }

            previous_ordered = false;
            ordered_next = 1;
            self.add_paragraph_line(line);
        }
        self.finish_paragraph();
    }

    fn finish_paragraph(&mut self) {
        if self.paragraph_active {
            self.paragraph.finish(&mut self.output, true);
            self.paragraph_active = false;
        }
    }

    fn add_paragraph_line(&mut self, line: &str) {
        if !self.paragraph_active {
            self.paragraph = Layout::paragraph(self.output.columns());
            self.paragraph_active = true;
        } else {
            self.paragraph.space(&mut self.output);
        }
        parse_inline(
            line,
            &mut self.paragraph,
            &mut self.output,
            Style::NORMAL,
            0,
        );
    }

    fn render_heading(&mut self, heading: Heading) {
        let indent = heading.indent;
        let mut layout = Layout::new(
            self.output.columns(),
            indent,
            indent,
            Prefix::None,
            RowKind::Text,
        );
        parse_inline(
            heading.content,
            &mut layout,
            &mut self.output,
            Style::heading(heading.level),
            0,
        );
        layout.finish(&mut self.output, true);
    }

    fn render_quote(&mut self, quote: Quote) {
        let indent = quote.indent;
        let mut layout = Layout::new(
            self.output.columns(),
            indent,
            indent.saturating_add(QUOTE_INDENT),
            Prefix::Quote,
            RowKind::Text,
        );
        parse_inline(
            quote.content,
            &mut layout,
            &mut self.output,
            Style::quote(),
            0,
        );
        layout.finish(&mut self.output, true);
    }

    fn render_list(&mut self, marker: ListMarker, number: usize) {
        let prefix = if marker.ordered {
            Prefix::Ordered(number)
        } else {
            Prefix::Bullet
        };
        let continuation = marker.indent.saturating_add(prefix.columns());
        let mut layout = Layout::new(
            self.output.columns(),
            marker.indent,
            continuation,
            prefix,
            RowKind::Text,
        );
        parse_inline(
            marker.content,
            &mut layout,
            &mut self.output,
            Style::NORMAL,
            0,
        );
        layout.finish(&mut self.output, true);
    }

    fn render_code_line(&mut self, line: &str) {
        let mut layout = Layout::new(
            self.output.columns(),
            CODE_INDENT,
            CODE_INDENT,
            Prefix::None,
            RowKind::Code,
        );
        layout.push_literal(&mut self.output, line, Style::code());
        layout.finish(&mut self.output, true);
    }
}

#[derive(Clone, Copy)]
struct Fence {
    marker: u8,
    length: usize,
}

fn fence_open(line: &str) -> Option<Fence> {
    let (_, start) = leading_whitespace(line);
    let rest = &line[start..];
    let bytes = rest.as_bytes();
    if bytes.is_empty() || !matches!(bytes[0], b'`' | b'~') {
        return None;
    }
    let marker = bytes[0];
    let mut length = 0;
    while length < bytes.len() && bytes[length] == marker {
        length += 1;
    }
    if length < 3 {
        return None;
    }
    // Up to three leading spaces are the usual fence syntax. More indentation
    // is treated as a paragraph or code content instead.
    if leading_whitespace(line).0 > 3 {
        return None;
    }
    Some(Fence { marker, length })
}

fn is_fence_close(line: &str, opening: Fence) -> bool {
    let (indent, start) = leading_whitespace(line);
    if indent > 3 {
        return false;
    }
    let bytes = line.as_bytes();
    let mut length = 0;
    while start + length < bytes.len() && bytes[start + length] == opening.marker {
        length += 1;
    }
    length >= opening.length
        && bytes[start + length..]
            .iter()
            .all(|byte| matches!(byte, b' ' | b'\t'))
}

fn is_horizontal_rule(line: &str) -> bool {
    let (indent, start) = leading_whitespace(line);
    if indent > 3 {
        return false;
    }
    let bytes = line.as_bytes();
    if start >= bytes.len() || !matches!(bytes[start], b'*' | b'-' | b'_') {
        return false;
    }
    let marker = bytes[start];
    let mut count = 0;
    for &byte in &bytes[start..] {
        if byte == marker {
            count += 1;
        } else if !matches!(byte, b' ' | b'\t') {
            return false;
        }
    }
    count >= 3
}

struct Heading<'a> {
    level: u8,
    indent: usize,
    content: &'a str,
}

fn parse_heading(line: &str) -> Option<Heading<'_>> {
    let (leading, start) = leading_whitespace(line);
    if leading > 3 {
        return None;
    }
    let rest = &line[start..];
    let bytes = rest.as_bytes();
    let mut level = 0;
    while level < bytes.len() && bytes[level] == b'#' {
        level += 1;
    }
    if level == 0 || level > 6 {
        return None;
    }
    if level < bytes.len() && !matches!(bytes[level], b' ' | b'\t') {
        return None;
    }
    let mut content_start = level;
    while content_start < bytes.len() && matches!(bytes[content_start], b' ' | b'\t') {
        content_start += 1;
    }
    let content = strip_closing_hashes(&rest[content_start..]);
    Some(Heading {
        level: level as u8,
        indent: leading + level - 1,
        content,
    })
}

fn strip_closing_hashes(content: &str) -> &str {
    let bytes = content.as_bytes();
    let mut end = bytes.len();
    while end > 0 && matches!(bytes[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    let mut hashes = end;
    while hashes > 0 && bytes[hashes - 1] == b'#' {
        hashes -= 1;
    }
    if hashes < end && hashes > 0 && matches!(bytes[hashes - 1], b' ' | b'\t') {
        let mut new_end = hashes;
        while new_end > 0 && matches!(bytes[new_end - 1], b' ' | b'\t') {
            new_end -= 1;
        }
        &content[..new_end]
    } else {
        content
    }
}

struct Quote<'a> {
    indent: usize,
    content: &'a str,
}

fn parse_quote(line: &str) -> Option<Quote<'_>> {
    let (leading, mut start) = leading_whitespace(line);
    let bytes = line.as_bytes();
    let mut depth = 0;
    while start < bytes.len() && bytes[start] == b'>' {
        depth += 1;
        start += 1;
        if start < bytes.len() && matches!(bytes[start], b' ' | b'\t') {
            start += 1;
        }
    }
    if depth == 0 {
        return None;
    }
    Some(Quote {
        indent: leading + (depth - 1) * QUOTE_INDENT,
        content: &line[start..],
    })
}

#[derive(Clone, Copy)]
struct ListMarker<'a> {
    ordered: bool,
    number: usize,
    indent: usize,
    content: &'a str,
}

fn parse_list_marker(line: &str) -> Option<ListMarker<'_>> {
    let (indent, start) = leading_whitespace(line);
    let bytes = line.as_bytes();
    if start >= bytes.len() {
        return None;
    }
    if matches!(bytes[start], b'-' | b'+' | b'*')
        && (start + 1 == bytes.len() || matches!(bytes[start + 1], b' ' | b'\t'))
    {
        let content_start = skip_horizontal_whitespace(bytes, start + 1);
        return Some(ListMarker {
            ordered: false,
            number: 0,
            indent,
            content: &line[content_start..],
        });
    }

    let mut cursor = start;
    let mut number = 0usize;
    while cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
        number = number
            .saturating_mul(10)
            .saturating_add((bytes[cursor] - b'0') as usize);
        cursor += 1;
    }
    if cursor == start
        || cursor >= bytes.len()
        || !matches!(bytes[cursor], b'.' | b')')
        || (cursor + 1 < bytes.len() && !matches!(bytes[cursor + 1], b' ' | b'\t'))
    {
        return None;
    }
    let content_start = skip_horizontal_whitespace(bytes, cursor + 1);
    Some(ListMarker {
        ordered: true,
        number,
        indent,
        content: &line[content_start..],
    })
}

fn skip_horizontal_whitespace(bytes: &[u8], mut start: usize) -> usize {
    while start < bytes.len() && matches!(bytes[start], b' ' | b'\t') {
        start += 1;
    }
    start
}

fn is_blank_line(line: &str) -> bool {
    line.bytes()
        .all(|byte| matches!(byte, b' ' | b'\t' | b'\r'))
}

fn is_markdown_whitespace(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\r' | '\n')
}

fn leading_whitespace(line: &str) -> (usize, usize) {
    let mut columns = 0;
    let mut start = 0;
    for character in line.chars() {
        match character {
            ' ' => {
                columns += 1;
                start += 1;
            }
            '\t' => {
                columns += 4;
                start += 1;
            }
            _ => break,
        }
    }
    (columns, start)
}

fn parse_inline<const N: usize>(
    text: &str,
    layout: &mut Layout,
    output: &mut Output<N>,
    style: Style,
    depth: usize,
) {
    let mut parser = InlineParser { text, position: 0 };
    parser.parse(layout, output, style, depth);
}

struct InlineParser<'a> {
    text: &'a str,
    position: usize,
}

impl<'a> InlineParser<'a> {
    fn parse<const N: usize>(
        &mut self,
        layout: &mut Layout,
        output: &mut Output<N>,
        style: Style,
        depth: usize,
    ) {
        while self.position < self.text.len() {
            let rest = &self.text[self.position..];
            let character = rest.chars().next().unwrap();
            let width = character.len_utf8();
            match character {
                '\\' => self.parse_escape(layout, output, style),
                '`' => self.parse_code_span(layout, output, style),
                '*' | '_' => self.parse_emphasis(layout, output, style, character, depth),
                '[' => self.parse_link(layout, output, style, depth),
                _ => {
                    layout.push_normal(output, character, style);
                    self.position += width;
                }
            }
        }
    }

    fn parse_escape<const N: usize>(
        &mut self,
        layout: &mut Layout,
        output: &mut Output<N>,
        style: Style,
    ) {
        let slash = self.position;
        self.position += 1;
        if self.position >= self.text.len() {
            layout.push_normal(output, '\\', style);
            return;
        }
        let character = self.text[self.position..].chars().next().unwrap();
        if character.is_ascii_punctuation() {
            layout.push_normal(output, character, style);
            self.position += character.len_utf8();
        } else {
            layout.push_normal(output, '\\', style);
            self.position = slash + 1;
        }
    }

    fn parse_code_span<const N: usize>(
        &mut self,
        layout: &mut Layout,
        output: &mut Output<N>,
        style: Style,
    ) {
        let start = self.position;
        let bytes = self.text.as_bytes();
        let mut ticks = 0;
        while start + ticks < bytes.len() && bytes[start + ticks] == b'`' {
            ticks += 1;
        }
        if let Some(close) = find_backtick_run(self.text, start + ticks, ticks) {
            let content_start = start + ticks;
            let mut code_style = style;
            code_style.code = true;
            for character in self.text[content_start..close].chars() {
                layout.push_normal(output, character, code_style);
            }
            self.position = close + ticks;
        } else {
            for _ in 0..ticks {
                layout.push_normal(output, '`', style);
            }
            self.position = start + ticks;
        }
    }

    fn parse_emphasis<const N: usize>(
        &mut self,
        layout: &mut Layout,
        output: &mut Output<N>,
        style: Style,
        marker: char,
        depth: usize,
    ) {
        let start = self.position;
        let bytes = self.text.as_bytes();
        let marker_byte = marker as u8;
        let mut run = 0;
        while start + run < bytes.len() && bytes[start + run] == marker_byte {
            run += 1;
        }
        let delimiter = if run >= 3 { 3 } else { run.min(2) };
        if delimiter == 0 {
            return;
        }
        if let Some(close) = find_delimiter(self.text, start + delimiter, marker_byte, delimiter) {
            let content_start = start + delimiter;
            let mut inner_style = style;
            if delimiter >= 2 {
                inner_style = inner_style.with_bold();
            }
            if delimiter == 1 || delimiter >= 3 {
                inner_style = inner_style.with_italic();
            }
            if depth < MAX_INLINE_DEPTH {
                parse_inline(
                    &self.text[content_start..close],
                    layout,
                    output,
                    inner_style,
                    depth + 1,
                );
            } else {
                for character in self.text[content_start..close].chars() {
                    layout.push_normal(output, character, inner_style);
                }
            }
            self.position = close + delimiter;
        } else {
            for _ in 0..run {
                layout.push_normal(output, marker, style);
            }
            self.position = start + run;
        }
    }

    fn parse_link<const N: usize>(
        &mut self,
        layout: &mut Layout,
        output: &mut Output<N>,
        style: Style,
        depth: usize,
    ) {
        let start = self.position;
        let Some(label_end) = find_label_end(self.text, start) else {
            layout.push_normal(output, '[', style);
            self.position = start + 1;
            return;
        };
        let bytes = self.text.as_bytes();
        if label_end + 1 >= bytes.len() || bytes[label_end + 1] != b'(' {
            layout.push_normal(output, '[', style);
            self.position = start + 1;
            return;
        }
        let Some(destination_end) = find_destination_end(self.text, label_end + 2) else {
            layout.push_normal(output, '[', style);
            self.position = start + 1;
            return;
        };
        let link_style = style.with_link();
        if depth < MAX_INLINE_DEPTH {
            parse_inline(
                &self.text[start + 1..label_end],
                layout,
                output,
                link_style,
                depth + 1,
            );
        } else {
            for character in self.text[start + 1..label_end].chars() {
                layout.push_normal(output, character, link_style);
            }
        }
        self.position = destination_end + 1;
    }
}

fn find_backtick_run(text: &str, start: usize, ticks: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut position = start;
    while position + ticks <= bytes.len() {
        if bytes[position..position + ticks]
            .iter()
            .all(|byte| *byte == b'`')
        {
            let before_ok = position == start || bytes[position - 1] != b'`';
            let after_ok = position + ticks == bytes.len() || bytes[position + ticks] != b'`';
            if before_ok && after_ok {
                return Some(position);
            }
        }
        position += 1;
    }
    None
}

fn find_delimiter(text: &str, start: usize, marker: u8, delimiter: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut position = start;
    while position + delimiter <= bytes.len() {
        if bytes[position] == b'\\' {
            position += 2;
            continue;
        }
        if bytes[position] == marker
            && bytes[position..position + delimiter]
                .iter()
                .all(|byte| *byte == marker)
        {
            let before_ok = position == start || bytes[position - 1] != marker;
            let after_ok =
                position + delimiter == bytes.len() || bytes[position + delimiter] != marker;
            if before_ok && after_ok {
                return Some(position);
            }
        }
        position += 1;
    }
    None
}

fn find_label_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut position = start + 1;
    let mut nested = 0;
    while position < bytes.len() {
        match bytes[position] {
            b'\\' => position += 2,
            b'[' => {
                nested += 1;
                position += 1;
            }
            b']' if nested == 0 => return Some(position),
            b']' => {
                nested -= 1;
                position += 1;
            }
            _ => position += 1,
        }
    }
    None
}

fn find_destination_end(text: &str, start: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut position = start;
    let mut nested = 0;
    while position < bytes.len() {
        match bytes[position] {
            b'\\' => position += 2,
            b'(' => {
                nested += 1;
                position += 1;
            }
            b')' if nested == 0 => return Some(position),
            b')' => {
                nested -= 1;
                position += 1;
            }
            _ => position += 1,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const GLYPH: u32 = 2;
    const RECT: u32 = 0;

    fn glyph_text(canvas: &Canvas, buffer: &mut [u8]) -> usize {
        let mut length = 0;
        for command in canvas.commands() {
            if command.kind == GLYPH && length < buffer.len() {
                buffer[length] = command.width as u8;
                length += 1;
            }
        }
        length
    }

    fn row_text(canvas: &Canvas, y: i32, buffer: &mut [u8]) -> usize {
        let mut length = 0;
        for command in canvas.commands() {
            if command.kind == GLYPH && command.y == y && length < buffer.len() {
                buffer[length] = command.width as u8;
                length += 1;
            }
        }
        length
    }

    #[test]
    fn wraps_paragraphs_and_joins_source_lines() {
        let theme = Theme::NIGHTFALL;
        let mut renderer = Renderer::<MAX_COMMANDS>::new(theme);
        let mut canvas = Canvas::new();
        let area = Rect::new(0, 0, 8 * CHARACTER_WIDTH, 2 * LINE_HEIGHT);
        assert!(renderer.render(&mut canvas, "one\ntwo three", area, 0));
        let mut text = [0; 32];
        let length = row_text(&canvas, 0, &mut text);
        assert_eq!(&text[..length], b"one two");
        let length = row_text(&canvas, LINE_HEIGHT, &mut text);
        assert_eq!(&text[..length], b"three");
    }

    #[test]
    fn removes_inline_markers_and_displays_link_labels() {
        let theme = Theme::NIGHTFALL;
        let mut renderer = Renderer::<MAX_COMMANDS>::new(theme);
        let mut canvas = Canvas::new();
        let area = Rect::new(0, 0, 80 * CHARACTER_WIDTH, LINE_HEIGHT);
        assert!(renderer.render(
            &mut canvas,
            "**Bold** *italic* `code` [link](https://example.com)",
            area,
            0,
        ));
        let mut text = [0; 64];
        let length = glyph_text(&canvas, &mut text);
        assert_eq!(&text[..length], b"Bold italic code link");
    }

    #[test]
    fn renders_headings_lists_quotes_code_rules_and_blanks() {
        let theme = Theme::NIGHTFALL;
        let mut renderer = Renderer::<MAX_COMMANDS>::new(theme);
        let mut canvas = Canvas::new();
        let source = "# Head\n- item\n1. first\n> quote\n```\n**code**\n```\n---\n\nend";
        let area = Rect::new(0, 0, 40 * CHARACTER_WIDTH, 9 * LINE_HEIGHT);
        assert!(renderer.render(&mut canvas, source, area, 0));
        let mut text = [0; 128];
        let length = glyph_text(&canvas, &mut text);
        assert!(length > 0);
        assert!(canvas.commands().iter().any(|command| command.kind == RECT));
        assert!(canvas
            .commands()
            .iter()
            .any(|command| { command.kind == GLYPH && command.width == b'|' as i32 }));
        assert!(canvas
            .commands()
            .iter()
            .any(|command| { command.kind == GLYPH && command.width == b'*' as i32 }));
    }

    #[test]
    fn scrolling_counts_blank_logical_rows() {
        let theme = Theme::NIGHTFALL;
        let mut renderer = Renderer::<MAX_COMMANDS>::new(theme);
        let area = Rect::new(0, 0, 20 * CHARACTER_WIDTH, LINE_HEIGHT);
        let mut blank_canvas = Canvas::new();
        assert!(renderer.render(&mut blank_canvas, "# Head\n\nend", area, 1));
        assert!(blank_canvas.commands().is_empty());

        let mut text_canvas = Canvas::new();
        assert!(renderer.render(&mut text_canvas, "# Head\n\nend", area, 2));
        let mut text = [0; 8];
        let length = glyph_text(&text_canvas, &mut text);
        assert_eq!(&text[..length], b"end");
    }

    #[test]
    fn converts_non_latin1_characters_and_clips_to_area() {
        let theme = Theme::NIGHTFALL;
        let mut renderer = Renderer::<MAX_COMMANDS>::new(theme);
        let mut canvas = Canvas::new();
        let area = Rect::new(10, 20, 3 * CHARACTER_WIDTH, LINE_HEIGHT);
        assert!(renderer.render(&mut canvas, "A€BCD", area, 0));
        let mut text = [0; 8];
        let length = glyph_text(&canvas, &mut text);
        assert_eq!(&text[..length], b"A?B");
        assert!(canvas.commands().iter().all(|command| {
            command.x >= area.x
                && command.y >= area.y
                && command.x + CHARACTER_WIDTH <= area.right()
                && command.y + LINE_HEIGHT <= area.bottom()
        }));
    }

    #[test]
    fn reports_canvas_overflow() {
        let theme = Theme::NIGHTFALL;
        let mut renderer = Renderer::<MAX_COMMANDS>::new(theme);
        let mut canvas = Canvas::new();
        while canvas.rect(0, 0, 1, 1, [0, 0, 0]) {}
        assert!(!renderer.render(&mut canvas, "text", Rect::new(0, 0, 80, LINE_HEIGHT), 0,));
    }
}
