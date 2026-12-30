use core::fmt::Write;

use mantos_gui::{
    Button, Canvas, Color, Input, Key, KeyDecoder, KeyEvent, Rect, TextBuffer, Theme,
};
use mantos_sdk as sdk;

use crate::model::{is_protected, Selection, Snapshot, Termination};

pub const DEFAULT_WIDTH: i32 = 640;
pub const DEFAULT_HEIGHT: i32 = 466;
pub const MAX_CANVAS_COMMANDS: usize = 1024;
const MARGIN: i32 = 12;
const ROW_HEIGHT: i32 = 28;
const LIST_Y: i32 = 108;
const FOOTER_HEIGHT: i32 = 64;
const REFRESH_WIDTH: i32 = 96;
const TERMINATE_WIDTH: i32 = 140;
const BUTTON_HEIGHT: i32 = 36;
const TEXT_CAPACITY: usize = 128;
/// Sixteen worst-case rows fit the canvas and large frame without overflow.
const MAX_VISIBLE_ROWS: usize = 16;

const THEME: Theme = Theme::NIGHTFALL;
const ERROR: Color = [0xff, 0x9d, 0x8a];

struct Label {
    bytes: [u8; TEXT_CAPACITY],
    len: usize,
}

impl Label {
    fn new(arguments: core::fmt::Arguments) -> Self {
        let mut label = Self {
            bytes: [0; TEXT_CAPACITY],
            len: 0,
        };
        let _ = label.write_fmt(arguments);
        label
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl Write for Label {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.len.checked_add(text.len()).ok_or(core::fmt::Error)?;
        let output = self.bytes.get_mut(self.len..end).ok_or(core::fmt::Error)?;
        output.copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Control {
    Refresh,
    Row(usize),
    Terminate,
    Cancel,
    Confirm,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Refresh,
    Terminate(Termination),
}

pub struct App {
    pub snapshot: Snapshot,
    selection: Selection,
    pub(crate) self_pid: u32,
    pub(crate) desktop_pid: u32,
    width: i32,
    height: i32,
    mouse_x: i16,
    mouse_y: i16,
    left: bool,
    keys: KeyDecoder,
    pressed: Option<Control>,
    confirmation: Option<Termination>,
    message: TextBuffer<TEXT_CAPACITY>,
    pub dirty: bool,
}

impl App {
    pub fn new(self_pid: u32, desktop_pid: u32) -> Self {
        let mut app = Self {
            snapshot: Snapshot::empty(),
            selection: Selection::new(),
            self_pid,
            desktop_pid,
            width: DEFAULT_WIDTH,
            height: DEFAULT_HEIGHT,
            mouse_x: -1,
            mouse_y: -1,
            left: false,
            keys: KeyDecoder::new(),
            pressed: None,
            confirmation: None,
            message: TextBuffer::with_capacity(),
            dirty: true,
        };
        app.set_message("F5 refresh; Delete asks to terminate");
        app
    }

    #[cfg(test)]
    pub fn confirmation(&self) -> Option<Termination> {
        self.confirmation
    }

    pub fn selected(&self) -> Option<&crate::model::ProcessRow> {
        let index = self.selection.selected_index(self.snapshot.rows())?;
        self.snapshot.rows().get(index)
    }

    pub fn visible_rows(&self) -> usize {
        let available = self.height - LIST_Y - FOOTER_HEIGHT;
        if available <= 0 {
            0
        } else {
            (available / ROW_HEIGHT).min(MAX_VISIBLE_ROWS as i32) as usize
        }
    }

    fn list_area(&self) -> Rect {
        Rect::new(
            MARGIN,
            LIST_Y,
            (self.width - 2 * MARGIN).max(0),
            (self.height - LIST_Y - FOOTER_HEIGHT).max(0),
        )
    }

    fn refresh_rect(&self) -> Rect {
        Rect::new(self.width - MARGIN - REFRESH_WIDTH, 8, REFRESH_WIDTH, 28)
    }

    fn terminate_rect(&self) -> Rect {
        Rect::new(
            MARGIN,
            self.height - FOOTER_HEIGHT + 12,
            TERMINATE_WIDTH,
            BUTTON_HEIGHT,
        )
    }

    fn row_rect(&self, slot: usize) -> Rect {
        Rect::new(
            MARGIN,
            LIST_Y + slot as i32 * ROW_HEIGHT,
            (self.width - 2 * MARGIN).max(0),
            ROW_HEIGHT - 2,
        )
    }

    fn dialog_rect(&self) -> Rect {
        let width = (self.width - 2 * MARGIN).min(520);
        Rect::new(
            (self.width - width) / 2,
            (self.height - 160) / 2,
            width,
            160,
        )
    }

    fn dialog_button(&self, index: usize) -> Rect {
        let dialog = self.dialog_rect();
        let width = (dialog.width - 3 * MARGIN) / 2;
        Rect::new(
            dialog.x + MARGIN + index as i32 * (width + MARGIN),
            dialog.bottom() - MARGIN - BUTTON_HEIGHT,
            width,
            BUTTON_HEIGHT,
        )
    }

    fn control_at(&self, x: i16, y: i16) -> Option<Control> {
        let point = (i32::from(x), i32::from(y));
        if self.confirmation.is_some() {
            if self.dialog_button(0).contains(point.0, point.1) {
                return Some(Control::Cancel);
            }
            if self.dialog_button(1).contains(point.0, point.1) {
                return Some(Control::Confirm);
            }
            return None;
        }
        if self.refresh_rect().contains(point.0, point.1) {
            return Some(Control::Refresh);
        }
        if self.terminate_rect().contains(point.0, point.1) {
            return Some(Control::Terminate);
        }
        for slot in 0..self.visible_rows() {
            if self.row_rect(slot).contains(point.0, point.1) {
                let index = self.selection.offset() + slot;
                if index < self.snapshot.rows().len() {
                    return Some(Control::Row(index));
                }
            }
        }
        None
    }

    fn request_termination(&mut self) {
        let Some(row) = self.selected().copied() else {
            self.set_message("Select a process first");
            self.dirty = true;
            return;
        };
        let Some(target) = row.termination() else {
            self.set_message("Process name or PID is unavailable");
            self.dirty = true;
            return;
        };
        if !row.can_terminate(self.self_pid, self.desktop_pid) {
            self.set_message("Task Manager and desktop are protected");
            self.dirty = true;
            return;
        }
        self.confirmation = Some(target);
        self.set_message("Confirm termination");
        self.dirty = true;
    }

    fn confirm_termination(&mut self) -> Option<Action> {
        let target = self.confirmation.take()?;
        let current = self.selected().copied();
        let valid = current.is_some_and(|row| {
            row.info.id == target.pid
                && row.name() == target.name()
                && row.can_terminate(self.self_pid, self.desktop_pid)
        });
        if valid {
            Some(Action::Terminate(target))
        } else {
            self.set_message("Process changed; confirmation cancelled");
            self.dirty = true;
            None
        }
    }

    fn activate(&mut self, control: Control) -> Option<Action> {
        match control {
            Control::Refresh => Some(Action::Refresh),
            Control::Row(index) => {
                self.selection.select(index, self.snapshot.rows());
                self.dirty = true;
                None
            }
            Control::Terminate => {
                self.request_termination();
                None
            }
            Control::Cancel => {
                self.confirmation = None;
                self.set_message("Termination cancelled");
                self.dirty = true;
                None
            }
            Control::Confirm => self.confirm_termination(),
        }
    }

    fn key_event(&mut self, event: KeyEvent) -> Option<Action> {
        if !event.pressed || event.control || event.alt {
            return None;
        }
        if self.confirmation.is_some() {
            return match event.key {
                Key::Escape => self.activate(Control::Cancel),
                Key::Enter => self.activate(Control::Confirm),
                _ => None,
            };
        }
        let rows = self.snapshot.rows();
        let visible = self.visible_rows();
        match event.key {
            Key::Up => self.selection.move_selection(-1, rows, visible),
            Key::Down => self.selection.move_selection(1, rows, visible),
            Key::PageUp => self
                .selection
                .move_selection(-(visible as i32).max(1), rows, visible),
            Key::PageDown => self
                .selection
                .move_selection((visible as i32).max(1), rows, visible),
            Key::Home => {
                self.selection.select(0, rows);
                self.selection.ensure_visible(rows, visible);
            }
            Key::End if !rows.is_empty() => {
                self.selection.select(rows.len() - 1, rows);
                self.selection.ensure_visible(rows, visible);
            }
            Key::Delete | Key::Enter => {
                self.request_termination();
                return None;
            }
            Key::F(5) => return Some(Action::Refresh),
            _ => return None,
        }
        self.dirty = true;
        None
    }

    pub fn handle(&mut self, input: Input) -> Option<Action> {
        match input {
            Input::Mouse { x, y, buttons } => {
                let left = buttons & 1 != 0;
                let released = !left && self.left;
                let mut action = None;
                if left && !self.left {
                    self.pressed = self.control_at(x, y);
                } else if released {
                    if let Some(control) = self.pressed.take() {
                        if self.control_at(x, y) == Some(control) {
                            action = self.activate(control);
                        }
                    }
                }
                self.mouse_x = if released { -1 } else { x };
                self.mouse_y = y;
                self.left = left;
                action
            }
            Input::Key(scancode) => self
                .keys
                .push(scancode)
                .and_then(|event| self.key_event(event)),
            Input::Resize { width, height } => {
                self.width = i32::from(width).max(1);
                self.height = i32::from(height).max(1);
                self.selection
                    .ensure_visible(self.snapshot.rows(), self.visible_rows());
                self.dirty = true;
                None
            }
            Input::Focus(_) => {
                self.dirty = true;
                None
            }
            Input::Wheel(steps) if self.confirmation.is_none() => {
                self.selection
                    .scroll(-i32::from(steps), self.snapshot.rows(), self.visible_rows());
                self.dirty = true;
                None
            }
            Input::Wheel(_) => None,
        }
    }

    #[cfg(test)]
    pub fn key(&mut self, event: KeyEvent) -> Option<Action> {
        self.key_event(event)
    }

    pub fn after_refresh(&mut self) {
        self.selection
            .ensure_visible(self.snapshot.rows(), self.visible_rows());
        if let Some(target) = self.confirmation {
            let valid = self
                .snapshot
                .rows()
                .iter()
                .any(|row| row.info.id == target.pid && row.name() == target.name());
            if !valid {
                self.confirmation = None;
                self.set_message("Process changed; confirmation cancelled");
            }
        }
        self.dirty = true;
    }

    pub fn set_message(&mut self, text: &str) {
        self.message.clear();
        let _ = self.message.insert(text);
    }

    pub fn message(&self) -> &[u8] {
        self.message.as_bytes()
    }

    fn text_fit<'a>(&self, text: &'a [u8], columns: usize) -> &'a [u8] {
        &text[..text.len().min(columns)]
    }

    fn text_right(
        &self,
        canvas: &mut Canvas<MAX_CANVAS_COMMANDS>,
        right: i32,
        y: i32,
        text: &[u8],
        color: Color,
        columns: usize,
    ) {
        let columns = columns.max(1);
        let fitted = if text.len() > columns && columns > 2 {
            let start = text.len() - (columns - 2);
            canvas.text(right - columns as i32 * 8, y, b"..", color);
            &text[start..]
        } else {
            self.text_fit(text, columns)
        };
        let x = right - fitted.len() as i32 * 8;
        canvas.text(x, y, fitted, color);
    }

    fn columns(&self) -> (usize, usize, usize, usize, usize) {
        let total = ((self.width - 2 * MARGIN) / 8).max(23) as usize;
        let memory = total.saturating_sub(7);
        let cpu = memory.saturating_sub(8);
        let state = cpu.saturating_sub(8);
        let name_width = state.saturating_sub(12).max(1);
        (total, name_width, state, cpu, memory)
    }

    fn draw_header(&self, canvas: &mut Canvas<MAX_CANVAS_COMMANDS>) {
        let (total, _, state, cpu, memory) = self.columns();
        let x = |column: usize| MARGIN + column as i32 * 8;
        canvas.text(x(0), 84, b"PID", THEME.muted);
        canvas.text(x(11), 84, b"Name", THEME.muted);
        canvas.text(x(state), 84, b"State", THEME.muted);
        self.text_right(canvas, x(cpu + 7), 84, b"CPU s", THEME.muted, 7);
        self.text_right(canvas, x(memory + 7), 84, b"Mem KiB", THEME.muted, 7);
        let _ = total;
        canvas.rect(MARGIN, 104, self.width - 2 * MARGIN, 1, THEME.border);
    }

    fn draw_processes(&self, canvas: &mut Canvas<MAX_CANVAS_COMMANDS>) {
        let (_, name_width, state, cpu, memory) = self.columns();
        let x = |column: usize| MARGIN + column as i32 * 8;
        for slot in 0..self.visible_rows() {
            let index = self.selection.offset() + slot;
            let Some(row) = self.snapshot.rows().get(index) else {
                break;
            };
            let area = self.row_rect(slot);
            let selected = Some(index) == self.selection.selected_index(self.snapshot.rows());
            if selected {
                canvas.rect(area.x, area.y, area.width, area.height, THEME.selection);
            }
            let y = area.y + 6;
            let color = if selected { THEME.accent } else { THEME.text };
            let pid = Label::new(format_args!("{}", row.info.id));
            self.text_right(canvas, x(10), y, pid.as_bytes(), color, 10);
            canvas.text(x(11), y, self.text_fit(row.name(), name_width), color);
            let state_name = match row.info.state {
                sdk::PROCESS_READY => &b"ready"[..],
                sdk::PROCESS_RUNNING => &b"running"[..],
                sdk::PROCESS_BLOCKED => &b"blocked"[..],
                _ => &b"unknown"[..],
            };
            canvas.text(x(state), y, state_name, THEME.muted);
            let time = Label::new(format_args!("{}s", row.info.cpu_ticks / 100));
            self.text_right(canvas, x(cpu + 7), y, time.as_bytes(), THEME.text, 7);
            let memory_text = Label::new(format_args!("{}", row.info.memory_bytes / 1024));
            self.text_right(
                canvas,
                x(memory + 7),
                y,
                memory_text.as_bytes(),
                THEME.text,
                7,
            );
        }
        if self.snapshot.rows().is_empty() {
            canvas.text(MARGIN + 8, LIST_Y + 8, b"No active processes", THEME.muted);
        }
        let visible = self.visible_rows();
        if self.snapshot.rows().len() > visible && visible > 0 {
            let track = Rect::new(
                self.width - MARGIN - 4,
                LIST_Y,
                4,
                visible as i32 * ROW_HEIGHT,
            );
            canvas.rect(track.x, track.y, track.width, track.height, THEME.surface);
            let thumb = (track.height * visible as i32 / self.snapshot.rows().len() as i32).max(16);
            let maximum = self.snapshot.rows().len() - visible;
            let y = if maximum == 0 {
                track.y
            } else {
                track.y + (track.height - thumb) * self.selection.offset() as i32 / maximum as i32
            };
            canvas.rect(track.x, y, track.width, thumb, THEME.accent);
        }
    }

    fn draw_footer(&self, canvas: &mut Canvas<MAX_CANVAS_COMMANDS>) {
        let enabled = self
            .selected()
            .is_some_and(|row| row.can_terminate(self.self_pid, self.desktop_pid))
            && self.confirmation.is_none();
        let area = self.terminate_rect();
        let active = self.pressed == Some(Control::Terminate)
            || area.contains(i32::from(self.mouse_x), i32::from(self.mouse_y));
        let mut button = Button::new(area, "Terminate");
        button.enabled = enabled;
        let _ = button.draw(canvas, &THEME, active);
        let message_x = area.right() + MARGIN;
        let columns = ((self.width - message_x - MARGIN) / 8).max(0) as usize;
        canvas.text(
            message_x,
            self.height - 44,
            self.text_fit(self.message(), columns),
            THEME.muted,
        );
        let help: &[u8] = if self.confirmation.is_some() {
            b"Enter confirms; Esc cancels"
        } else {
            b"Arrows select; wheel scrolls"
        };
        canvas.text(
            message_x,
            self.height - 24,
            self.text_fit(help, columns),
            THEME.muted,
        );
    }

    fn draw_confirmation(&self, canvas: &mut Canvas<MAX_CANVAS_COMMANDS>) {
        let Some(target) = self.confirmation else {
            return;
        };
        let dialog = self.dialog_rect();
        canvas.rect(
            dialog.x,
            dialog.y,
            dialog.width,
            dialog.height,
            THEME.background,
        );
        canvas.rect(dialog.x, dialog.y, dialog.width, 2, THEME.error);
        let pid = Label::new(format_args!("Terminate PID {}?", target.pid));
        canvas.text(
            dialog.x + MARGIN,
            dialog.y + 16,
            self.text_fit(pid.as_bytes(), (dialog.width / 8 - 3) as usize),
            THEME.error,
        );
        canvas.text(
            dialog.x + MARGIN,
            dialog.y + 40,
            self.text_fit(target.name(), (dialog.width / 8 - 3) as usize),
            THEME.text,
        );
        canvas.text(
            dialog.x + MARGIN,
            dialog.y + 64,
            b"The process will end.",
            THEME.muted,
        );
        for index in 0..2 {
            let area = self.dialog_button(index);
            let active = self.pressed
                == Some(if index == 0 {
                    Control::Cancel
                } else {
                    Control::Confirm
                });
            let label = if index == 0 { "Cancel" } else { "Terminate" };
            let _ = Button::new(area, label).draw(canvas, &THEME, active);
        }
    }

    pub fn draw(&self, canvas: &mut Canvas<MAX_CANVAS_COMMANDS>) -> bool {
        canvas.clear();
        let client = Rect::new(0, 0, self.width, self.height);
        canvas.rect(0, 0, self.width, self.height, THEME.background);
        canvas.text(MARGIN, 14, b"Task Manager", THEME.text);
        let refresh = self.refresh_rect();
        let refresh_active = self.pressed == Some(Control::Refresh)
            || refresh.contains(i32::from(self.mouse_x), i32::from(self.mouse_y));
        let _ = Button::new(refresh, "Refresh").draw(canvas, &THEME, refresh_active);
        let processes = Label::new(format_args!(
            "Processes  {}",
            self.snapshot.system.process_count
        ));
        let process_text: &[u8] = if self.snapshot.system.process_count == 0 {
            b"Processes unavailable"
        } else {
            processes.as_bytes()
        };
        canvas.text(
            MARGIN,
            48,
            self.text_fit(process_text, (self.width / 8 - 3) as usize),
            THEME.text,
        );
        let system = self.snapshot.system;
        let memory = Label::new(format_args!(
            "Memory  {} / {} MiB",
            system.memory_used_bytes >> 20,
            system.memory_total_bytes >> 20,
        ));
        let memory_text: &[u8] = if system.memory_total_bytes == 0 {
            b"Memory total unavailable"
        } else {
            memory.as_bytes()
        };
        let memory_color = if system.memory_total_bytes == 0 {
            ERROR
        } else {
            THEME.muted
        };
        canvas.text(
            MARGIN,
            66,
            self.text_fit(memory_text, (self.width / 8 - 3) as usize),
            memory_color,
        );
        self.draw_header(canvas);
        canvas.clip(self.list_area());
        self.draw_processes(canvas);
        canvas.clip(client);
        if self.snapshot.allocation_failed {
            canvas.text(
                MARGIN,
                self.height - FOOTER_HEIGHT + 2,
                b"Snapshot allocation failed; list incomplete",
                ERROR,
            );
        }
        self.draw_footer(canvas);
        self.draw_confirmation(canvas);
        !canvas.overflow()
    }
}

/// Rechecks the exact PID and immutable program name immediately before kill.
pub fn termination_allowed(
    target: &Termination,
    current_name: &[u8],
    self_pid: u32,
    desktop_pid: u32,
) -> bool {
    target.name() == current_name && !is_protected(target.pid, self_pid, desktop_pid, current_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::PROCESS_PAGE;
    use mantos_gui::decode_command;
    use mantos_sdk::DrawCommand;

    fn process(id: u64, name: &[u8]) -> crate::model::ProcessRow {
        crate::model::ProcessRow::new(
            sdk::ProcessInfo {
                id,
                state: sdk::PROCESS_RUNNING,
                memory_bytes: 4096 * id,
                cpu_ticks: id * 250,
            },
            name,
        )
    }

    fn app(count: usize) -> App {
        let mut app = App::new(7, 8);
        app.snapshot.system = sdk::SystemInfo {
            process_count: count as u64,
            memory_used_bytes: 40 << 20,
            memory_total_bytes: 481 << 20,
            ..sdk::SystemInfo::EMPTY
        };
        for id in 1..=count {
            let name: &[u8] = if id == 7 {
                b"taskmanager"
            } else if id == 8 {
                b"desktop"
            } else {
                b"program"
            };
            assert!(app.snapshot.push(process(id as u64, name).info, name));
        }
        app.after_refresh();
        app
    }

    fn event(key: Key) -> KeyEvent {
        KeyEvent {
            key,
            pressed: true,
            shift: false,
            control: false,
            alt: false,
        }
    }

    fn click(app: &mut App, area: Rect) -> Option<Action> {
        let x = (area.x + area.width / 2) as i16;
        let y = (area.y + area.height / 2) as i16;
        app.handle(Input::Mouse { x, y, buttons: 1 });
        app.handle(Input::Mouse { x, y, buttons: 0 })
    }

    #[test]
    fn termination_requires_confirmation_and_can_be_cancelled() {
        let mut app = app(10);
        app.selection.select(2, app.snapshot.rows());
        assert_eq!(app.key(event(Key::Delete)), None);
        assert!(app.confirmation().is_some());
        assert_eq!(app.key(event(Key::Escape)), None);
        assert_eq!(app.confirmation(), None);
        app.key(event(Key::Delete));
        let target = app.confirmation().unwrap();
        assert_eq!(app.key(event(Key::Enter)), Some(Action::Terminate(target)));
    }

    #[test]
    fn self_and_desktop_cannot_open_confirmation() {
        for (pid, name) in [(7, b"taskmanager".as_slice()), (8, b"desktop".as_slice())] {
            let mut app = app(10);
            let index = app
                .snapshot
                .rows()
                .iter()
                .position(|row| row.info.id == pid)
                .unwrap();
            app.selection.select(index, app.snapshot.rows());
            assert_eq!(app.key(event(Key::Delete)), None);
            assert_eq!(app.confirmation(), None);
            assert!(app.message().starts_with(b"Task Manager"));
            let _ = name;
        }
    }

    #[test]
    fn mouse_touch_and_keyboard_use_the_same_confirmation() {
        let mut app = app(10);
        let row = app.row_rect(2);
        assert_eq!(click(&mut app, row), None);
        assert_eq!(app.selection.selected_pid(), 3);
        let terminate = app.terminate_rect();
        let terminate_point = (
            (terminate.x + terminate.width / 2) as i16,
            (terminate.y + terminate.height / 2) as i16,
        );
        assert_eq!(
            app.control_at(terminate_point.0, terminate_point.1),
            Some(Control::Terminate)
        );
        assert!(app.selected().unwrap().can_terminate(7, 8));
        assert_eq!(click(&mut app, terminate), None);
        assert!(
            app.confirmation().is_some(),
            "{}",
            core::str::from_utf8(app.message()).unwrap_or("")
        );
        let cancel = app.dialog_button(0);
        assert_eq!(click(&mut app, cancel), None);
        assert_eq!(app.confirmation(), None);
        click(&mut app, terminate);
        let confirm = app.dialog_button(1);
        let action = click(&mut app, confirm);
        assert!(matches!(action, Some(Action::Terminate(_))));
        assert_eq!(app.confirmation(), None);
    }

    #[test]
    fn desktop_key_packets_drive_selection_and_confirmation() {
        let mut app = app(10);
        app.handle(Input::Key(0xe0));
        assert_eq!(app.handle(Input::Key(0x50)), None);
        assert_eq!(app.selection.selected_pid(), 2);
        app.handle(Input::Key(0xe0));
        assert_eq!(app.handle(Input::Key(0x53)), None);
        assert!(app.confirmation().is_some());
        let target = app.confirmation().unwrap();
        assert_eq!(
            app.handle(Input::Key(0x1c)),
            Some(Action::Terminate(target))
        );
    }

    #[test]
    fn wheel_and_navigation_scroll_real_rows() {
        let mut app = app(20);
        app.handle(Input::Resize {
            width: 384,
            height: 300,
        });
        let visible = app.visible_rows();
        assert!(visible > 0 && visible < 20);
        app.handle(Input::Wheel(-3));
        assert!(app.selection.offset() > 0);
        app.key(event(Key::End));
        assert_eq!(app.selection.selected_pid(), 20);
        assert!(app.selection.offset() + visible >= 20);
        app.key(event(Key::Home));
        assert_eq!(app.selection.selected_pid(), 1);
        assert_eq!(app.selection.offset(), 0);
    }

    #[test]
    fn refresh_preserves_selection_and_cancels_stale_confirmation() {
        let mut app = app(10);
        app.selection.select(4, app.snapshot.rows());
        assert_eq!(app.selection.selected_pid(), 5);
        app.key(event(Key::Delete));
        app.snapshot.clear_rows();
        assert!(app.snapshot.push(process(6, b"program").info, b"program"));
        app.after_refresh();
        assert_eq!(app.confirmation(), None);
        assert_eq!(app.selection.selected_pid(), 6);
        assert_eq!(PROCESS_PAGE, 32);
    }

    #[test]
    fn final_check_rejects_name_changes_and_protected_pids() {
        let mut app = app(10);
        app.selection.select(2, app.snapshot.rows());
        app.request_termination();
        let target = app.confirmation().unwrap();
        assert!(termination_allowed(&target, b"program", 7, 8));
        assert!(!termination_allowed(&target, b"other", 7, 8));
        assert!(!termination_allowed(&target, b"desktop", 7, 8));
        assert!(!termination_allowed(&target, b"program", 3, 8));
    }

    #[test]
    fn app_selects_beyond_row_64_and_preserves_protection() {
        let mut app = App::new(70, 8);
        for id in 1..=70u64 {
            let name: &[u8] = match id {
                68 => b"desktop",
                70 => b"taskmanager",
                _ => b"program",
            };
            let info = sdk::ProcessInfo {
                id,
                state: sdk::PROCESS_READY,
                memory_bytes: 4096,
                cpu_ticks: id * 100,
            };
            assert!(app.snapshot.push(info, name));
        }
        app.after_refresh();
        app.handle(Input::Resize {
            width: 384,
            height: 284,
        });
        assert_eq!(app.visible_rows(), 4);
        app.key(event(Key::End));
        assert_eq!(app.selection.selected_pid(), 70);
        assert!(app.selection.offset() >= 64);
        assert!(!app.selected().unwrap().can_terminate(70, 8));
        app.key(event(Key::Delete));
        assert_eq!(app.confirmation(), None);
        app.key(event(Key::Up));
        app.key(event(Key::Up));
        assert_eq!(app.selection.selected_pid(), 68);
        assert!(!app.selected().unwrap().can_terminate(70, 8));
        app.key(event(Key::Delete));
        assert_eq!(app.confirmation(), None);
    }

    #[test]
    fn worst_case_values_fit_sixteen_rows() {
        let mut app = App::new(7, 8);
        app.snapshot.system = sdk::SystemInfo {
            process_count: u64::MAX,
            memory_used_bytes: u64::MAX,
            memory_total_bytes: u64::MAX,
            total_ticks: u64::MAX,
            idle_ticks: u64::MAX,
        };
        for id in 1..=16u64 {
            let info = sdk::ProcessInfo {
                id: u64::from(u32::MAX) - id + 1,
                state: sdk::PROCESS_RUNNING,
                memory_bytes: u64::MAX,
                cpu_ticks: u64::MAX,
            };
            assert!(app.snapshot.push(info, b"very-long-program"));
        }
        app.handle(Input::Resize {
            width: 368,
            height: 620,
        });
        let mut canvas = Canvas::<MAX_CANVAS_COMMANDS>::with_capacity();
        assert!(app.draw(&mut canvas));
        let client = Rect::new(0, 0, 368, 620);
        for command in canvas.commands() {
            if command.kind == sdk::DrawCommand::CLIP {
                continue;
            }
            let area = match command.kind {
                sdk::DrawCommand::RECT => {
                    Rect::new(command.x, command.y, command.width, command.height)
                }
                sdk::DrawCommand::GLYPH => Rect::new(command.x, command.y, 8, 16),
                _ => panic!("unexpected command"),
            };
            assert!(client.encloses(area), "{area:?}");
        }
        let mut frame = [0; mantos_gui::LARGE_FRAME_SIZE];
        let mut writer = mantos_gui::FrameWriter::new(&mut frame);
        assert!(writer.canvas(&canvas));
        assert!(writer.finish().is_some());
    }

    #[test]
    fn frames_fit_small_default_and_large_windows() {
        for (width, height) in [(368, 300), (640, 466), (1264, 690)] {
            let mut app = app(20);
            app.handle(Input::Resize {
                width: width as u16,
                height: height as u16,
            });
            let mut canvas = Canvas::<MAX_CANVAS_COMMANDS>::with_capacity();
            assert!(app.draw(&mut canvas), "{width}x{height}");
            let client = Rect::new(0, 0, width, height);
            for command in canvas.commands() {
                if command.kind == DrawCommand::CLIP {
                    continue;
                }
                let area = match command.kind {
                    DrawCommand::RECT => {
                        Rect::new(command.x, command.y, command.width, command.height)
                    }
                    DrawCommand::GLYPH => Rect::new(command.x, command.y, 8, 16),
                    _ => panic!("unexpected command"),
                };
                assert!(client.encloses(area), "{width}x{height}: {area:?}");
            }
            let mut frame = [0; mantos_gui::LARGE_FRAME_SIZE];
            let mut writer = mantos_gui::FrameWriter::new(&mut frame);
            assert!(writer.canvas(&canvas));
            assert!(writer.finish().is_some());
            let _ = decode_command(&frame[mantos_gui::FRAME_HEADER_SIZE..]);
        }
    }
}
