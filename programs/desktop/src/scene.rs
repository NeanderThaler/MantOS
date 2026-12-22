//! Everything visible on the desktop: what it looks like, where it can be
//! clicked, and which part has to be painted again after a change.

use core::fmt::Write;

use mantos_sdk as sdk;

use crate::canvas::{
    Canvas, Color, Surface, CHARACTER_WIDTH, CORNER_5, CORNER_6, CORNER_7, INK, LIME, LINE_HEIGHT,
    PAPER, QUIET,
};
use crate::geometry::Rect;
use crate::session_manager::{
    Layout, Window, WindowManager, LAYOUTS, MAX_WINDOWS, SHADOW, TEXT_X, TEXT_Y, TITLE_HEIGHT,
};
use crate::terminal_screen::{TerminalScreen, Text};
use crate::wallpaper;

const BAR_HEIGHT: i32 = 56;
const PANEL_WIDTH: i32 = 460;
const PANEL_HEIGHT: i32 = 366;
const PANEL_MARGIN: i32 = 20;
const PANEL_ROW: i32 = 26;
const MENU_WIDTH: i32 = 320;
const MENU_ROW: i32 = 44;
const TICKS_PER_SECOND: u64 = 100;
const PROMPT: &[u8] = b"msh> ";

const EDGE: Color = [0x4b, 0x7f, 0x56];
const EDGE_IDLE: Color = [0x1f, 0x40, 0x34];
const HEAD: Color = [0x17, 0x45, 0x34];
const HEAD_IDLE: Color = [0x0d, 0x25, 0x1e];
const BODY: Color = [0x07, 0x11, 0x0f];
const SHADE: Color = [0x04, 0x0a, 0x09];
const BAR: Color = [0x07, 0x13, 0x0f];
const RULE: Color = [0x24, 0x49, 0x3a];
const NOTE: Color = [0x7f, 0xae, 0x8f];
const NOTE_IDLE: Color = [0x4f, 0x75, 0x64];
const PROMPT_IDLE: Color = [0x6b, 0x9a, 0x58];
const KEY_ON_LIME: Color = [0x4d, 0x7a, 0x2c];
const DISABLED: Color = [0x6f, 0x90, 0x80];
const HIDDEN: Color = [0x5f, 0x85, 0x73];
const HIDDEN_EDGE: Color = [0x1b, 0x3a, 0x2f];
const LAYOUT_PART: Color = [0x5f, 0x9a, 0x78];
const SELECTED: Color = [0x2b, 0x63, 0x49];

static MARK: &[u8] = include_bytes!("../assets/mark.dat");

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Command {
    NewShell,
    /// Opens a shell that starts with this command.
    Program(&'static str),
    NextWindow,
    Zoom,
    Close,
    NextLayout,
    Arrange(Layout),
    System,
    Menu,
    Leave,
}

const MENU: [(&str, &str, Command); 6] = [
    ("New shell", "F2", Command::NewShell),
    ("Text editor", "", Command::Program("edit")),
    ("Process list", "", Command::Program("top")),
    ("Change layout", "F6", Command::NextLayout),
    ("System", "F1", Command::System),
    ("Leave desktop", "F10", Command::Leave),
];

/// What lies under a point of the screen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    Command(Command),
    /// The taskbar button of a shell.
    Shell(u64),
    /// Part of the desktop's own surfaces that does nothing.
    Nothing,
    /// A window or the wallpaper.
    Windows,
}

pub struct Scene {
    screen: Rect,
    desktop_pid: u32,
    pub windows: WindowManager,
    pub terminals: [TerminalScreen; MAX_WINDOWS],
    pub menu: bool,
    pub panel: bool,
    pub processes: sdk::ProcessSnapshot,
}

/// The state that decides how the scene looks, except for terminal text.
#[derive(Clone, Copy)]
pub struct Summary {
    windows: [Option<Window>; MAX_WINDOWS],
    focused: u64,
    preview: Option<Rect>,
    menu: bool,
    panel: bool,
    processes: u64,
    second: u64,
}

struct Label {
    bytes: [u8; 32],
    len: usize,
}

impl Label {
    fn new(arguments: core::fmt::Arguments) -> Self {
        let mut label = Self { bytes: [0; 32], len: 0 };
        let _ = label.write_fmt(arguments);
        label
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
    }
}

impl Write for Label {
    fn write_str(&mut self, text: &str) -> core::fmt::Result {
        let end = self.len + text.len();
        self.bytes
            .get_mut(self.len..end)
            .ok_or(core::fmt::Error)?
            .copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

impl Scene {
    pub fn new(screen: Rect, desktop_pid: u32, texts: [&'static mut Text; MAX_WINDOWS]) -> Self {
        let area = Rect::new(0, 0, screen.width, screen.height - BAR_HEIGHT);
        Self {
            screen,
            desktop_pid,
            windows: WindowManager::new(area),
            terminals: texts.map(TerminalScreen::new),
            menu: false,
            panel: false,
            processes: sdk::ProcessSnapshot::EMPTY,
        }
    }

    fn area(&self) -> Rect {
        Rect::new(0, 0, self.screen.width, self.screen.height - BAR_HEIGHT)
    }

    fn bar(&self) -> Rect {
        Rect::new(0, self.area().bottom(), self.screen.width, BAR_HEIGHT)
    }

    fn start_button(&self) -> Rect {
        Rect::new(0, self.bar().y, 172, BAR_HEIGHT)
    }

    fn new_button(&self) -> Rect {
        Rect::new(188, self.bar().y + 11, 148, 36)
    }

    fn shell_button(&self, place: usize) -> Rect {
        Rect::new(360 + place as i32 * 184, self.bar().y + 11, 172, 36)
    }

    fn layout_button(&self, place: usize) -> Rect {
        Rect::new(self.screen.width - 450 + place as i32 * 52, self.bar().y, 48, BAR_HEIGHT)
    }

    fn status_button(&self) -> Rect {
        Rect::new(self.screen.width - 250, self.bar().y, 250, BAR_HEIGHT)
    }

    fn welcome_button(&self) -> Rect {
        Rect::new(wallpaper::LOGO_X, 576, 246, 56)
    }

    fn menu_rect(&self) -> Rect {
        let height = MENU.len() as i32 * MENU_ROW + 12;
        Rect::new(0, self.bar().y - height, MENU_WIDTH, height)
    }

    fn menu_item(&self, index: usize) -> Rect {
        let menu = self.menu_rect();
        Rect::new(menu.x, menu.y + 6 + index as i32 * MENU_ROW, menu.width, MENU_ROW)
    }

    fn panel_rect(&self) -> Rect {
        Rect::new(
            self.screen.width - PANEL_WIDTH - PANEL_MARGIN,
            self.bar().y - PANEL_HEIGHT - PANEL_MARGIN,
            PANEL_WIDTH,
            PANEL_HEIGHT,
        )
    }

    fn shells(&self) -> impl Iterator<Item = &Window> {
        (1..=MAX_WINDOWS as u64).filter_map(|id| self.windows.window(id))
    }

    pub fn can_open(&self) -> bool {
        self.windows.windows().len() < MAX_WINDOWS
    }

    pub fn target(&self, x: i32, y: i32) -> Target {
        if self.menu && self.menu_rect().contains(x, y) {
            return (0..MENU.len())
                .find(|index| self.menu_item(*index).contains(x, y))
                .map_or(Target::Nothing, |index| Target::Command(MENU[index].2));
        }
        if self.bar().contains(x, y) {
            if self.start_button().contains(x, y) {
                return Target::Command(Command::Menu);
            }
            if self.new_button().contains(x, y) && self.can_open() {
                return Target::Command(Command::NewShell);
            }
            if self.status_button().contains(x, y) {
                return Target::Command(Command::System);
            }
            for (place, layout) in LAYOUTS.iter().enumerate() {
                if self.layout_button(place).contains(x, y) {
                    return Target::Command(Command::Arrange(*layout));
                }
            }
            return self
                .shells()
                .enumerate()
                .find(|(place, _)| self.shell_button(*place).contains(x, y))
                .map_or(Target::Nothing, |(_, window)| Target::Shell(window.id));
        }
        let panel = self.panel_rect();
        if self.panel && panel.contains(x, y) {
            let close = y < panel.y + TITLE_HEIGHT && x >= panel.right() - 44;
            return if close { Target::Command(Command::System) } else { Target::Nothing };
        }
        if self.windows.windows().is_empty() && self.welcome_button().contains(x, y) {
            return Target::Command(Command::NewShell);
        }
        Target::Windows
    }

    /// Gives every terminal the number of columns and rows its window shows.
    pub fn fit_terminals(&mut self) {
        for window in self.windows.windows() {
            self.terminals[window.id as usize - 1].resize(window.columns(), window.rows());
        }
    }

    /// Returns the part of the screen covering all text changed since last time.
    pub fn take_text_damage(&mut self) -> Rect {
        let mut damage = Rect::EMPTY;
        for window in self.windows.windows() {
            let rows = self.terminals[window.id as usize - 1].take_damage();
            if let (Some((first, last)), false) = (rows, window.hidden) {
                // Reaches up to the border, to include the scroll bar.
                damage = damage.union(Rect::new(
                    window.rect.x + TEXT_X,
                    window.rect.y + TEXT_Y + first as i32 * LINE_HEIGHT,
                    window.rect.width - TEXT_X - 1,
                    (last - first + 1) as i32 * LINE_HEIGHT,
                ));
            }
        }
        damage
    }

    pub fn summary(&self) -> Summary {
        let mut windows = [None; MAX_WINDOWS];
        for (target, window) in windows.iter_mut().zip(self.windows.windows()) {
            *target = Some(*window);
        }
        Summary {
            windows,
            focused: self.windows.focused().map_or(0, |window| window.id),
            preview: self.windows.preview(),
            menu: self.menu,
            panel: self.panel,
            processes: self.processes.system.process_count,
            second: self.processes.system.total_ticks / TICKS_PER_SECOND,
        }
    }

    /// Returns the part of the screen that differs between two states.
    pub fn damage(&self, old: Option<&Summary>, new: &Summary) -> Rect {
        let Some(old) = old else {
            return self.screen;
        };
        // The welcome screen is only visible without windows.
        if old.windows[0].is_none() != new.windows[0].is_none() {
            return self.screen;
        }
        let mut damage = Rect::EMPTY;
        let mut bar = (old.menu, old.panel, old.processes) != (new.menu, new.panel, new.processes);
        for id in 1..=MAX_WINDOWS as u64 {
            let (before, after) = (old.appearance(id), new.appearance(id));
            if before == after {
                continue;
            }
            for (window, _, _) in [before, after].into_iter().flatten() {
                if !window.hidden {
                    damage = damage.union(window.outer());
                }
            }
            let button = |state: Option<(Window, usize, bool)>| {
                state.map(|(window, _, focused)| (window.hidden, focused))
            };
            bar |= button(before) != button(after);
        }
        if old.preview != new.preview {
            for preview in [old.preview, new.preview].into_iter().flatten() {
                damage = damage.union(preview);
            }
        }
        if old.panel != new.panel || new.panel && old.second != new.second {
            damage = damage.union(self.panel_rect());
        }
        if old.menu != new.menu {
            damage = damage.union(self.menu_rect());
        }
        if bar {
            damage = damage.union(self.bar());
        }
        damage.intersect(self.screen)
    }

    pub fn paint<S: Surface>(&self, canvas: &mut Canvas<S>) {
        let region = canvas.region();
        if !self.bar().encloses(region) {
            let windows = self.windows.windows();
            // Nothing below a window that covers the whole region is visible.
            let first = windows
                .iter()
                .rposition(|window| !window.hidden && solid_part(window.rect).encloses(region));
            if first.is_none() {
                wallpaper::paint(canvas, self.area());
                if windows.is_empty() {
                    self.paint_welcome(canvas);
                }
            }
            let focused = self.windows.focused().map_or(0, |window| window.id);
            for window in &windows[first.unwrap_or(0)..] {
                if !window.hidden && window.outer().intersects(region) {
                    self.paint_window(canvas, window, window.id == focused);
                }
            }
            if let Some(Rect { x, y, width, height }) = self.windows.preview() {
                canvas.outline(Rect::new(x + 8, y + 8, width - 16, height - 16), 2, LIME);
            }
            if self.panel && self.panel_rect().intersects(region) {
                self.paint_panel(canvas);
            }
        }
        if self.bar().intersects(region) {
            self.paint_bar(canvas);
        }
        if self.menu && self.menu_rect().intersects(region) {
            self.paint_menu(canvas);
        }
    }

    fn paint_welcome<S: Surface>(&self, canvas: &mut Canvas<S>) {
        wallpaper::logo(canvas);
        let button = self.welcome_button();
        canvas.rounded(button, &CORNER_7, true, LIME);
        canvas.centered_label(Rect::new(button.x, button.y, 190, button.height), "New shell", PAPER);
        canvas.label(button.x + 198, button.y, button.height, "F2", KEY_ON_LIME);
    }

    fn paint_window<S: Surface>(&self, canvas: &mut Canvas<S>, window: &Window, focused: bool) {
        let Rect { x, y, width, height } = window.rect;
        if window.restore.is_none() {
            canvas.rect(x + width, y + 10, SHADOW, height - 2, SHADE);
            canvas.rect(x + 10, y + height, width - 2, SHADOW, SHADE);
        }
        paint_frame(canvas, window.rect, focused);
        let icon = if focused { INK } else { QUIET };
        let note = if focused { NOTE } else { NOTE_IDLE };
        let head = y + 2;
        let name = Label::new(format_args!("Shell {}", window.id));
        canvas.label(x + 16, head, 36, name.as_str(), icon);
        let pid = Label::new(format_args!("pid {}", window.pid));
        canvas.label(x + 80, head, 36, pid.as_str(), note);
        canvas.rect(x + width - 112, y + 25, 13, 1, icon);
        canvas.outline(Rect::new(x + width - 71, y + 14, 13, 12), 1, icon);
        paint_cross(canvas, x + width - 29, y + 14, icon);

        self.paint_text(canvas, window, focused);

        let grip = if focused { LIME } else { NOTE_IDLE };
        for size in [4, 8, 12] {
            for step in 0..size {
                canvas.rect(x + width - 6 - step, y + height - 5 - size + step, 1, 1, grip);
            }
        }
    }

    fn paint_text<S: Surface>(&self, canvas: &mut Canvas<S>, window: &Window, focused: bool) {
        let terminal = &self.terminals[window.id as usize - 1];
        let (text, prompt) = if focused { (INK, LIME) } else { (QUIET, PROMPT_IDLE) };
        let left = window.rect.x + TEXT_X;
        let top = window.rect.y + TEXT_Y;
        let region = canvas.region();
        for row in 0..terminal.visible_rows() {
            let y = top + row as i32 * LINE_HEIGHT;
            if y >= region.bottom() || y + LINE_HEIGHT <= region.y {
                continue;
            }
            let line = terminal.row(row);
            if let Some((from, to)) = terminal.selected(row) {
                let (x, width) = (from as i32 * CHARACTER_WIDTH, (to - from) as i32 * CHARACTER_WIDTH);
                canvas.rect(left + x, y, width, LINE_HEIGHT, SELECTED);
            }
            let split = if line.starts_with(PROMPT) { PROMPT.len() } else { 0 };
            canvas.text(left, y, &line[..split], prompt);
            canvas.text(left + split as i32 * CHARACTER_WIDTH, y, &line[split..], text);
        }
        if let Some((first, total)) = terminal.scroll_position() {
            let height = terminal.visible_rows() as i32 * LINE_HEIGHT;
            let thumb = (height * terminal.visible_rows() as i32 / total as i32).max(16);
            let hidden = (total - terminal.visible_rows()) as i32;
            let y = top + (height - thumb) * first as i32 / hidden;
            canvas.rect(window.rect.right() - 9, y, 4, thumb, prompt);
        }
        let Some((row, column)) = terminal.cursor() else {
            return;
        };
        let x = left + column as i32 * CHARACTER_WIDTH;
        let y = top + row as i32 * LINE_HEIGHT;
        if focused {
            canvas.rect(x, y, CHARACTER_WIDTH, 14, LIME);
            canvas.character(x, y, terminal.row(row)[column], PAPER);
        } else {
            canvas.outline(Rect::new(x, y, CHARACTER_WIDTH, 14), 1, NOTE_IDLE);
        }
    }

    fn paint_bar<S: Surface>(&self, canvas: &mut Canvas<S>) {
        let bar = self.bar();
        canvas.rect(bar.x, bar.y, bar.width, bar.height, BAR);
        canvas.rect(bar.x, bar.y, bar.width, 1, RULE);
        if self.menu {
            let start = self.start_button();
            canvas.rect(start.x, start.y + 1, start.width, start.height - 1, HEAD);
        }
        wallpaper::shape(canvas, 16, bar.y + 11, MARK, LIME);
        canvas.label(68, bar.y + 2, BAR_HEIGHT - 2, "MantOS", INK);

        let button = self.new_button();
        let (fill, text) = if self.can_open() { (LIME, PAPER) } else { (RULE, DISABLED) };
        canvas.rounded(button, &CORNER_7, true, fill);
        canvas.centered_label(button, "New shell", text);

        let focused = self.windows.focused().map_or(0, |window| window.id);
        for (place, window) in self.shells().enumerate() {
            let button = self.shell_button(place);
            let active = window.id == focused;
            let text = if window.hidden {
                canvas.rounded(button, &CORNER_5, true, HIDDEN_EDGE);
                let Rect { x, y, width, height } = button;
                canvas.rounded(Rect::new(x + 1, y + 1, width - 2, height - 2), &CORNER_5, true, BAR);
                HIDDEN
            } else if active {
                canvas.rounded(button, &CORNER_5, true, HEAD);
                canvas.rect(button.x + 5, button.y, button.width - 10, 2, LIME);
                INK
            } else {
                canvas.rounded(button, &CORNER_5, true, HEAD_IDLE);
                QUIET
            };
            let name = Label::new(format_args!("Shell {}", window.id));
            canvas.label(button.x + 16, button.y, button.height, name.as_str(), text);
        }

        for (place, layout) in LAYOUTS.iter().enumerate() {
            let button = self.layout_button(place);
            self.paint_layout_icon(canvas, button.x + 10, button.y + 18, *layout);
        }

        let count = self.processes.system.process_count;
        let status = Label::new(format_args!("{count} of {} processes", sdk::MAX_PROCESSES));
        let color = if self.panel { LIME } else { QUIET };
        canvas.right_label(bar.right() - 24, bar.y + 2, BAR_HEIGHT - 2, status.as_str(), color);
    }

    fn paint_layout_icon<S: Surface>(&self, canvas: &mut Canvas<S>, x: i32, y: i32, layout: Layout) {
        let parts: &[(i32, i32, i32, i32)] = match layout {
            Layout::Cascade => &[(0, 0, 18, 12), (5, 5, 18, 12), (10, 10, 18, 12)],
            Layout::Grid => &[(0, 0, 13, 10), (15, 0, 13, 10), (0, 12, 13, 10), (15, 12, 13, 10)],
            Layout::Main => &[(0, 0, 17, 22), (19, 0, 9, 6), (19, 8, 9, 6), (19, 16, 9, 6)],
        };
        let enabled = !self.windows.windows().is_empty();
        for (index, &(dx, dy, width, height)) in parts.iter().enumerate() {
            if layout == Layout::Cascade && index > 0 {
                canvas.rect(x + dx - 2, y + dy - 2, width + 2, height + 2, BAR);
            }
            let color = match (enabled, index) {
                (false, _) => RULE,
                (true, 0) => LIME,
                (true, _) => LAYOUT_PART,
            };
            canvas.rect(x + dx, y + dy, width, height, color);
        }
    }

    fn paint_menu<S: Surface>(&self, canvas: &mut Canvas<S>) {
        let Rect { x, y, width, height } = self.menu_rect();
        canvas.rect(x, y, width, height, EDGE);
        canvas.rect(x, y + 1, width - 1, height - 1, HEAD_IDLE);
        for (index, (name, key, command)) in MENU.iter().enumerate() {
            let item = self.menu_item(index);
            let opens = matches!(command, Command::NewShell | Command::Program(_));
            let color = if opens && !self.can_open() { DISABLED } else { INK };
            canvas.label(item.x + 20, item.y, item.height, name, color);
            canvas.right_label(item.right() - 20, item.y, item.height, key, NOTE);
        }
    }

    fn paint_panel<S: Surface>(&self, canvas: &mut Canvas<S>) {
        let panel = self.panel_rect();
        let Rect { x, y, width, .. } = panel;
        paint_frame(canvas, panel, true);
        canvas.label(x + 16, y + 2, 36, "System", INK);
        paint_cross(canvas, x + width - 29, y + 14, INK);

        let count = self.processes.system.process_count;
        canvas.label(x + 20, y + 56, 14, "Slots", INK);
        for slot in 0..sdk::MAX_PROCESSES as i32 {
            let color = if (slot as u64) < count { LIME } else { HEAD };
            canvas.rect(x + 104 + slot * 28, y + 56, 22, 14, color);
        }
        let slots = Label::new(format_args!("{count} of {}", sdk::MAX_PROCESSES));
        canvas.right_label(x + width - 20, y + 56, 14, slots.as_str(), QUIET);

        const COLUMNS: [i32; 4] = [20, 92, 224, 344];
        for (column, title) in COLUMNS.iter().zip(["PID", "Name", "State", "CPU time"]) {
            canvas.label(x + column, y + 90, 14, title, QUIET);
        }
        canvas.rect(x + 20, y + 114, width - 40, 1, RULE);

        let mut previous = 0;
        for row in 0..sdk::MAX_PROCESSES as i32 {
            // Slots are reused, so list the processes by PID instead.
            let next = self
                .processes
                .processes
                .iter()
                .filter(|process| state_name(process.state).is_some() && process.id > previous)
                .min_by_key(|process| process.id);
            let Some(process) = next else { break };
            previous = process.id;
            let top = y + 126 + row * PANEL_ROW;
            let pid = Label::new(format_args!("{}", process.id));
            let name = if process.id == u64::from(self.desktop_pid) {
                Label::new(format_args!("desktop"))
            } else {
                match self.shells().find(|window| u64::from(window.pid) == process.id) {
                    Some(window) => Label::new(format_args!("shell {}", window.id)),
                    None => Label::new(format_args!("-")),
                }
            };
            let time = Label::new(format_args!("{} s", process.cpu_ticks / TICKS_PER_SECOND));
            let state = state_name(process.state).unwrap_or("");
            canvas.label(x + COLUMNS[0], top, 14, pid.as_str(), LIME);
            for (column, text) in COLUMNS[1..].iter().zip([name.as_str(), state, time.as_str()]) {
                canvas.label(x + column, top, 14, text, INK);
            }
        }
    }
}

impl Summary {
    /// Returns a window, its place in the order, and whether it is active.
    fn appearance(&self, id: u64) -> Option<(Window, usize, bool)> {
        self.windows
            .iter()
            .flatten()
            .enumerate()
            .find(|(_, window)| window.id == id)
            .map(|(place, window)| (*window, place, self.focused == id))
    }
}

fn state_name(state: u64) -> Option<&'static str> {
    match state {
        sdk::PROCESS_READY => Some("ready"),
        sdk::PROCESS_RUNNING => Some("running"),
        sdk::PROCESS_BLOCKED => Some("blocked"),
        _ => None,
    }
}

/// The part of a window without its rounded corners.
fn solid_part(rect: Rect) -> Rect {
    let corner = CORNER_7.len() as i32;
    Rect::new(rect.x, rect.y + corner, rect.width, rect.height - 2 * corner)
}

fn paint_frame<S: Surface>(canvas: &mut Canvas<S>, rect: Rect, focused: bool) {
    let Rect { x, y, width, height } = rect;
    let (edge, head) = if focused { (EDGE, HEAD) } else { (EDGE_IDLE, HEAD_IDLE) };
    canvas.rounded(rect, &CORNER_7, true, edge);
    canvas.rounded(Rect::new(x + 1, y + 1, width - 2, height - 2), &CORNER_6, true, BODY);
    canvas.rounded(Rect::new(x + 1, y + 1, width - 2, TITLE_HEIGHT - 1), &CORNER_6, false, head);
    if focused {
        canvas.rect(x + 5, y, width - 10, 2, LIME);
    }
}

fn paint_cross<S: Surface>(canvas: &mut Canvas<S>, x: i32, y: i32, color: Color) {
    for step in 0..11 {
        canvas.rect(x + step, y + step, 2, 1, color);
        canvas.rect(x + 10 - step, y + step, 2, 1, color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;
    use std::vec::Vec;

    const SCREEN: Rect = Rect::new(0, 0, 1920, 1080);
    static FONT: &[u8] = include_bytes!("../../../kernel64/assets/spleen-8x16.dat");

    /// Draws like the kernel does, into memory.
    pub struct Picture {
        pub pixels: Vec<u32>,
    }

    impl Picture {
        fn fill(&mut self, area: Rect, color: u32) {
            for y in area.y..area.bottom() {
                let row = (y * SCREEN.width) as usize;
                self.pixels[row + area.x as usize..row + area.right() as usize].fill(color);
            }
        }
    }

    impl Surface for &mut Picture {
        fn submit(&mut self, commands: &[sdk::DrawCommand]) -> bool {
            assert!(commands.len() <= 256);
            let mut clip = SCREEN;
            for command in commands {
                let area = Rect::new(command.x, command.y, command.width, command.height);
                match command.kind {
                    sdk::DrawCommand::RECT => self.fill(area.intersect(clip), command.color),
                    sdk::DrawCommand::CLIP => clip = area.intersect(SCREEN),
                    sdk::DrawCommand::GLYPH => {
                        let code = command.width as usize;
                        let index = if code < 0xa0 { code - 0x20 } else { code - 0xa0 + 96 } * 16;
                        for (y, bits) in FONT[index..index + 16].iter().enumerate() {
                            for x in (0..8).filter(|x| bits & (0x80 >> x) != 0) {
                                let dot = Rect::new(command.x + x, command.y + y as i32, 1, 1);
                                self.fill(dot.intersect(clip), command.color);
                            }
                        }
                    }
                    _ => return false,
                }
            }
            true
        }
    }

    fn scene() -> std::boxed::Box<Scene> {
        let texts = core::array::from_fn(|_| crate::terminal_screen::tests::text());
        std::boxed::Box::new(Scene::new(SCREEN, 3, texts))
    }

    pub fn picture() -> Picture {
        Picture { pixels: vec![0; (SCREEN.width * SCREEN.height) as usize] }
    }

    pub fn paint(scene: &Scene, picture: &mut Picture, region: Rect) {
        let info = sdk::GraphicsInfo {
            width: SCREEN.width as u32,
            height: SCREEN.height as u32,
            red_mask: 0xff0000,
            red_shift: 16,
            green_mask: 0xff00,
            green_shift: 8,
            blue_mask: 0xff,
            ..sdk::GraphicsInfo::EMPTY
        };
        let mut canvas = Canvas::new(info, picture);
        canvas.begin(region);
        scene.paint(&mut canvas);
        assert!(canvas.finish());
    }

    /// Paints only what changed and checks that nothing was missed.
    fn check(scene: &mut Scene, picture: &mut Picture, old: &mut Option<Summary>, step: &str) -> Rect {
        scene.fit_terminals();
        let summary = scene.summary();
        let damage = scene.damage(old.as_ref(), &summary).union(scene.take_text_damage());
        *old = Some(summary);
        if !damage.is_empty() {
            paint(scene, picture, damage);
        }
        let mut complete = self::picture();
        paint(scene, &mut complete, SCREEN);
        let wrong = picture.pixels.iter().zip(&complete.pixels).position(|(a, b)| a != b);
        let wrong = wrong.map(|index| (index as i32 % SCREEN.width, index as i32 / SCREEN.width));
        assert_eq!(wrong, None, "after {step}, painted {damage:?}");
        damage
    }

    #[test]
    fn painting_only_the_damage_equals_painting_everything() {
        let mut scene = scene();
        let mut picture = picture();
        let mut old = None;
        assert_eq!(check(&mut scene, &mut picture, &mut old, "start"), SCREEN);
        assert_eq!(check(&mut scene, &mut picture, &mut old, "no change"), Rect::EMPTY);

        for id in 1..=4 {
            assert!(scene.windows.open(id, 3 + id as u32));
            scene.terminals[id as usize - 1].write(b"msh> ls\nbin/\nmsh> ");
            check(&mut scene, &mut picture, &mut old, "open");
        }
        // Text in a covered window must not draw over the windows above it.
        scene.terminals[0].write(&[b'W'; 1500]);
        check(&mut scene, &mut picture, &mut old, "text below");
        scene.terminals[3].write(b"help");
        let damage = check(&mut scene, &mut picture, &mut old, "text on top");
        assert_eq!(damage.height, LINE_HEIGHT);

        scene.terminals[3].write(&[b'\n'; 90]);
        check(&mut scene, &mut picture, &mut old, "scroll");
        for lines in [1, 60, -30, isize::MIN] {
            scene.terminals[3].scroll(lines);
            check(&mut scene, &mut picture, &mut old, "scroll back");
            scene.terminals[3].write(b"x\ny");
            check(&mut scene, &mut picture, &mut old, "text while scrolled back");
        }

        scene.terminals[3].scroll(5);
        for (row, column) in [(3, 7), (3, 12), (9, 2), (5, 80), (0, 0), (3, 7)] {
            if column == 7 {
                scene.terminals[3].select(row, column);
            } else {
                scene.terminals[3].extend_selection(row, column);
            }
            check(&mut scene, &mut picture, &mut old, "select");
        }
        scene.terminals[3].extend_selection(6, 0);
        scene.terminals[3].scroll_to_end();
        check(&mut scene, &mut picture, &mut old, "scroll a selection");
        scene.terminals[3].deselect();
        check(&mut scene, &mut picture, &mut old, "deselect");
        scene.terminals[0].select(0, 3);
        scene.terminals[0].extend_selection(20, 9);
        check(&mut scene, &mut picture, &mut old, "select below");

        let first = scene.windows.window(1).unwrap().rect;
        scene.windows.press(first.x + 50, first.y + 10);
        check(&mut scene, &mut picture, &mut old, "raise");
        for (x, y) in [(400, 300), (403, 305), (1000, 700), (1919, 500), (900, 20), (900, 0)] {
            scene.windows.drag_to(x, y);
            check(&mut scene, &mut picture, &mut old, "drag");
        }
        scene.windows.release();
        check(&mut scene, &mut picture, &mut old, "snap");
        scene.windows.zoom(1);
        check(&mut scene, &mut picture, &mut old, "restore");
        for layout in LAYOUTS {
            scene.windows.arrange(layout);
            check(&mut scene, &mut picture, &mut old, "arrange");
        }
        scene.windows.hide(2);
        check(&mut scene, &mut picture, &mut old, "hide");
        scene.terminals[1].write(b"hidden");
        assert_eq!(check(&mut scene, &mut picture, &mut old, "hidden text"), Rect::EMPTY);
        scene.windows.focus(2);
        check(&mut scene, &mut picture, &mut old, "show");
        scene.menu = true;
        check(&mut scene, &mut picture, &mut old, "menu");
        scene.panel = true;
        scene.menu = false;
        check(&mut scene, &mut picture, &mut old, "panel");
        scene.processes.system.process_count = 5;
        scene.processes.system.total_ticks = 500;
        scene.processes.processes[2] =
            sdk::ProcessInfo { id: 3, state: sdk::PROCESS_RUNNING, memory_bytes: 0, cpu_ticks: 450 };
        check(&mut scene, &mut picture, &mut old, "processes");
        for id in 1..=4 {
            scene.windows.close(id);
            check(&mut scene, &mut picture, &mut old, "close");
        }
    }

    #[test]
    fn clicks_find_what_is_visible() {
        let mut scene = scene();
        let new_shell = Target::Command(Command::NewShell);
        assert_eq!(scene.target(200, 600), new_shell);
        assert_eq!(scene.target(260, 1050), new_shell);
        assert_eq!(scene.target(1000, 500), Target::Windows);
        assert_eq!(scene.target(1530, 1050), Target::Command(Command::Arrange(Layout::Grid)));
        for id in [4, 2] {
            scene.windows.open(id, 9);
        }
        assert_eq!(scene.target(200, 600), Target::Windows);
        assert_eq!(scene.target(370, 1050), Target::Shell(2));
        assert_eq!(scene.target(560, 1050), Target::Shell(4));
        assert_eq!(scene.target(740, 1050), Target::Nothing);

        assert_eq!(scene.target(50, 1000), Target::Windows);
        scene.menu = true;
        assert_eq!(scene.target(50, 1000), Target::Command(Command::Leave));
        assert_eq!(scene.target(50, 760), new_shell);
        assert_eq!(scene.target(50, 850), Target::Command(Command::Program("top")));
        assert_eq!(scene.target(1870, 660), Target::Windows);
        scene.panel = true;
        assert_eq!(scene.target(1870, 660), Target::Command(Command::System));
        assert_eq!(scene.target(1800, 800), Target::Nothing);
    }
}
